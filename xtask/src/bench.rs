//! `cargo xtask bench`: the benchmark suite in tests/bench (T18.5, T23.1).
//!
//! Each benchmark is a directory with the same program in Lynx (`main.lynx`) and, for
//! comparison, in C, Rust, Go, and Java. Every version must print the same line. By
//! default only the Lynx program runs, built with the C and the LLVM backend in release
//! mode, and the LLVM build may not be more than `TOLERANCE` times slower. `--compare`
//! also builds and runs the other languages whose toolchains are installed, `--json PATH`
//! writes the timings, and `--runs N` changes how many runs each program gets. `--profile`
//! (T26.1) splits each Lynx run into the collector's parts and reports every program's peak
//! memory. `--base REV` and `--history DIR` check that nothing got slower (T26.11,
//! `bench_check`). Other arguments name the benchmarks to run, instead of all of them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use crate::bench_check::{self, Baseline, Ratios};
use crate::{has_command, repo_root, run};

/// How much slower than the C backend the LLVM backend may be on any benchmark.
const TOLERANCE: f64 = 1.25;

/// How far a profiled run's parts may be from the time of a run without a profile, both the
/// fastest of the runs: this share, and a few milliseconds, which is what starting a
/// process varies by.
const PROFILE_TOLERANCE: f64 = 0.05;
const PROFILE_SLACK_MS: f64 = 3.0;

/// Runs a program and prints its peak memory, for which Rust's library has no function.
const PEAK_C: &str = include_str!("peak.c");

/// The parts of a Lynx run, in milliseconds, in the order of `Profile::parts`.
const PARTS: [&str; 5] = ["process", "allocation", "marking", "sweeping", "program"];

/// What a benchmark's `--profile` run found.
struct Profile {
    parts: [f64; 5],
    /// Peak memory in MiB, by variant.
    peaks: Vec<(&'static str, f64)>,
}

/// A benchmark's results: its name, each variant's best time in ms, and its profile.
type Row = (String, Vec<(&'static str, f64)>, Option<Profile>);

/// One way to build and run a benchmark.
struct Variant {
    name: &'static str,
    /// The command that runs the built program.
    command: Vec<String>,
}

pub fn bench(args: &[String]) -> Result<(), String> {
    let mut compare = false;
    let mut profile = false;
    let mut only: Vec<String> = Vec::new();
    let mut json: Option<PathBuf> = None;
    let mut runs = 7usize;
    let mut base: Option<String> = None;
    let mut history: Option<PathBuf> = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--compare" => compare = true,
            "--json" => json = Some(PathBuf::from(args.next().ok_or("--json needs a path")?)),
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--runs needs a number")?
            }
            "--profile" => profile = true,
            "--base" => base = Some(args.next().ok_or("--base needs a commit")?.clone()),
            "--history" => {
                history = Some(PathBuf::from(args.next().ok_or("--history needs a path")?))
            }
            name if !name.starts_with('-') => only.push(name.to_string()),
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    let root = repo_root();
    run(Command::new("cargo")
        .args(["build", "--release", "-p", "lynxc"])
        .current_dir(&root))?;
    let exe = std::env::consts::EXE_EXTENSION;
    let lynxc = root.join("target/release/lynxc").with_extension(exe);
    let out = std::env::temp_dir().join(format!("lynx-bench-{}", std::process::id()));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let suite = root.join("tests/bench");
    let mut names: Vec<String> = std::fs::read_dir(&suite)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("main.lynx").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    if let Some(unknown) = only.iter().find(|name| !names.contains(name)) {
        return Err(format!("there is no benchmark `{unknown}`"));
    }
    names.retain(|name| only.is_empty() || only.contains(name));

    let c_compiler = ["clang", "gcc", "cc"].into_iter().find(|c| has_command(c));
    let languages = if compare {
        let mut found = Vec::new();
        for (language, present) in [
            ("C", c_compiler.is_some()),
            ("Rust", has_command("rustc")),
            (
                "Go",
                has_command("go") || Command::new("go").arg("version").output().is_ok(),
            ),
            (
                "Java",
                Command::new("javac").arg("-version").output().is_ok(),
            ),
        ] {
            if present {
                found.push(language);
            } else {
                println!("{language} is not installed: its versions are skipped");
            }
        }
        found
    } else {
        Vec::new()
    };

    let peak = out.join("peak").with_extension(exe);
    if profile {
        let source = out.join("peak.c");
        std::fs::write(&source, PEAK_C).map_err(|e| e.to_string())?;
        run(
            Command::new(c_compiler.ok_or("--profile needs a C compiler")?)
                .arg("-o")
                .arg(&peak)
                .arg(&source),
        )?;
    }
    let built = build_all(&names, &suite, &out, &lynxc, &languages, c_compiler)?;

    let mut columns: Vec<&str> = vec!["Lynx (LLVM)", "Lynx (C)"];
    columns.extend(&languages);
    let mut table = format!("{:<14}", "benchmark");
    for column in &columns {
        write!(table, " {column:>12}").unwrap();
    }
    println!("{table}");
    let mut report: Vec<Row> = Vec::new();
    let mut slow = Vec::new();
    for (name, variants) in names.iter().zip(built) {
        // The variants take turns, so a slow moment on a shared machine hits all of them.
        let mut best = vec![f64::MAX; variants.len()];
        let mut outputs = vec![String::new(); variants.len()];
        let mut split = None;
        for round in 0..runs {
            // Before the Lynx program or after it, in turn: what ran before a program, such as
            // a JVM, leaves the caches cold for it.
            if profile && round % 2 == 0 {
                fastest_profile(&variants[0], &mut split)?;
            }
            for (index, variant) in variants.iter().enumerate() {
                let start = std::time::Instant::now();
                let result = Command::new(&variant.command[0])
                    .args(&variant.command[1..])
                    .output()
                    .map_err(|e| format!("cannot run {} for {name}: {e}", variant.name))?;
                best[index] = best[index].min(start.elapsed().as_secs_f64() * 1000.0);
                if !result.status.success() {
                    return Err(format!("{name} ({}) failed: {result:?}", variant.name));
                }
                outputs[index] = String::from_utf8_lossy(&result.stdout).trim().to_string();
                if profile && index == 0 && round % 2 == 1 {
                    fastest_profile(variant, &mut split)?;
                }
            }
        }
        for (variant, output) in variants.iter().zip(&outputs) {
            if *output != outputs[0] {
                return Err(format!(
                    "{name}: {} prints {output:?}, but Lynx prints {:?}",
                    variant.name, outputs[0]
                ));
            }
        }
        let mut line = format!("{name:<14}");
        for column in &columns {
            match variants.iter().position(|v| v.name == *column) {
                Some(index) => write!(line, " {:>12.1}", best[index]).unwrap(),
                None => write!(line, " {:>12}", "-").unwrap(),
            }
        }
        println!("{line}");
        if best[0] / best[1] > TOLERANCE {
            slow.push(name.clone());
        }
        let profile = match split {
            Some((_, parts)) => Some(Profile {
                parts,
                peaks: peaks(&variants, &peak)?,
            }),
            None => None,
        };
        let times = variants.iter().map(|v| v.name).zip(best).collect();
        report.push((name.clone(), times, profile));
    }
    let unexplained = print_profiles(&report, &columns);
    if let Some(path) = json {
        std::fs::write(&path, to_json(&report)).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
    }
    if !unexplained.is_empty() {
        println!(
            "note: the parts do not add up to the unprofiled time within {:.0}% on {}: \
             run them again, on a quieter machine or with more --runs",
            PROFILE_TOLERANCE * 100.0,
            unexplained.join(", ")
        );
    }
    let checked = check_speed(&report, &suite, &out, &lynxc, runs, base, history);
    let _ = std::fs::remove_dir_all(&out);
    checked?;
    if slow.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the LLVM backend is more than {TOLERANCE}x slower than C on: {}",
            slow.join(", ")
        ))
    }
}

/// The checks of `bench_check` that were asked for.
fn check_speed(
    report: &[Row],
    suite: &Path,
    out: &Path,
    lynxc: &Path,
    runs: usize,
    base: Option<String>,
    history: Option<PathBuf>,
) -> Result<(), String> {
    if base.is_none() && history.is_none() {
        return Ok(());
    }
    let baseline = Baseline::read(suite)?;
    let mut now = Ratios::new();
    for (name, times, _) in report {
        if let Some((_, c)) = times.iter().find(|(variant, _)| *variant == "C") {
            now.insert(name.clone(), times[0].1 / c);
        }
    }
    if let Some(dir) = history {
        bench_check::check_history(&baseline, &now, &dir)?;
    }
    let Some(base) = base else { return Ok(()) };
    // Without C's times there is no ratio to compare first: every benchmark is timed.
    let names: Vec<String> = if now.is_empty() {
        report.iter().map(|(name, ..)| name.clone()).collect()
    } else {
        baseline.suspects(&now)
    };
    if names.is_empty() {
        println!("no benchmark looks slower than tests/bench/baseline.json");
        return Ok(());
    }
    println!(
        "\ncomparing with the compiler of {base}: {}",
        names.join(", ")
    );
    let old = bench_check::build_base(&repo_root(), &base)?;
    let mut ratios = BTreeMap::new();
    println!(
        "{:<14} {:>12} {:>12} {:>12}",
        "benchmark", "base", "now", "now / base"
    );
    for name in names {
        let source = suite.join(&name).join("main.lynx");
        let mut built = Vec::new();
        for (compiler, which) in [(old.as_path(), "base"), (lynxc, "now")] {
            let program = out
                .join(&name)
                .join(which)
                .with_extension(std::env::consts::EXE_EXTENSION);
            run(Command::new(compiler)
                .args(["build", "--release", "--backend", "llvm", "-o"])
                .arg(&program)
                .arg(&source))?;
            built.push(program);
        }
        let mut times = Vec::new();
        for _ in 0..bench_check::RUNS {
            let mut best = [f64::MAX; 2];
            for turn in 0..runs * 2 {
                // Base, now, now, base: neither always comes after the other.
                let which = usize::from(turn % 4 == 1 || turn % 4 == 2);
                let start = std::time::Instant::now();
                let result = Command::new(&built[which])
                    .output()
                    .map_err(|e| e.to_string())?;
                best[which] = best[which].min(start.elapsed().as_secs_f64() * 1000.0);
                if !result.status.success() {
                    return Err(format!("{name} failed: {result:?}"));
                }
            }
            times.push(best);
        }
        let middle = |of: fn(&[f64; 2]) -> f64| bench_check::median(times.iter().map(of).collect());
        println!(
            "{name:<14} {:>12.1} {:>12.1} {:>12.2}",
            middle(|t| t[0]),
            middle(|t| t[1]),
            middle(|t| t[1] / t[0])
        );
        ratios.insert(name, times.iter().map(|t| t[1] / t[0]).collect());
    }
    bench_check::check_base(&ratios)
}

/// Every variant of every benchmark, in the order of `names`. Benchmarks build at the same
/// time: nothing is timed yet.
fn build_all(
    names: &[String],
    suite: &Path,
    out: &Path,
    lynxc: &Path,
    languages: &[&str],
    c_compiler: Option<&str>,
) -> Result<Vec<Vec<Variant>>, String> {
    let exe = std::env::consts::EXE_EXTENSION;
    let build_one = |name: &String| -> Result<Vec<Variant>, String> {
        let dir = suite.join(name);
        let build = out.join(name);
        std::fs::create_dir_all(&build).map_err(|e| e.to_string())?;
        let mut variants = Vec::new();
        for (column, backend) in [("Lynx (LLVM)", "llvm"), ("Lynx (C)", "c")] {
            let program = build.join(format!("lynx-{backend}")).with_extension(exe);
            run(Command::new(lynxc)
                .args(["build", "--release", "--backend", backend, "-o"])
                .arg(&program)
                .arg(dir.join("main.lynx")))?;
            variants.push(Variant {
                name: column,
                command: vec![program.display().to_string()],
            });
        }
        for &language in languages {
            if let Some(variant) = build_other(language, &dir, &build, c_compiler)? {
                variants.push(variant);
            }
        }
        Ok(variants)
    };
    let waiting = Mutex::new(names.iter().enumerate());
    let done = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get() / 2)
        .clamp(1, 4);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let Some((index, name)) = waiting.lock().unwrap().next() else {
                        break;
                    };
                    let built = build_one(name);
                    done.lock().unwrap().push((index, built));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, built)| built).collect()
}

/// Runs a Lynx program with the collector's profile, and keeps its time and parts in
/// `best` if this is its fastest run.
fn fastest_profile(variant: &Variant, best: &mut Option<(f64, [f64; 5])>) -> Result<(), String> {
    let start = std::time::Instant::now();
    let output = Command::new(&variant.command[0])
        .env("LYNX_GC_PROFILE", "1")
        .output()
        .map_err(|e| e.to_string())?;
    let wall = start.elapsed().as_secs_f64() * 1000.0;
    if best.is_some_and(|(time, _)| time <= wall) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("lynx gc profile: "))
        .ok_or("the program printed no profile")?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let value = |name: &str| -> Result<f64, String> {
        words
            .iter()
            .position(|w| *w == name)
            .and_then(|at| words.get(at + 1)?.parse::<f64>().ok())
            .map(|ns| ns / 1e6)
            .ok_or_else(|| format!("the profile has no `{name}`: {line}"))
    };
    let (total, alloc) = (value("total")?, value("alloc")?);
    let (mark, sweep) = (value("mark")?, value("sweep")?);
    let program = total - alloc - mark - sweep;
    *best = Some((wall, [wall - total, alloc, mark, sweep, program]));
    Ok(())
}

/// Each variant's peak memory in MiB.
fn peaks(variants: &[Variant], peak: &Path) -> Result<Vec<(&'static str, f64)>, String> {
    let mut out = Vec::new();
    for variant in variants {
        let output = Command::new(peak)
            .args(&variant.command)
            .output()
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&output.stderr);
        let bytes: f64 = text
            .lines()
            .find_map(|l| l.strip_prefix("peak bytes: ")?.trim().parse().ok())
            .ok_or_else(|| format!("no peak memory for {}: {text}", variant.name))?;
        out.push((variant.name, bytes / (1024.0 * 1024.0)));
    }
    Ok(out)
}

/// Prints the profiles, if any, and returns the benchmarks whose parts do not add up to the
/// time measured without a profile, or of which one is negative.
fn print_profiles(report: &[Row], columns: &[&str]) -> Vec<String> {
    let mut unexplained = Vec::new();
    if report.iter().all(|(_, _, profile)| profile.is_none()) {
        return unexplained;
    }
    let heading = |first: &str, names: &[&str]| {
        let mut line = format!("\n{first:<14}");
        for name in names {
            write!(line, " {name:>12}").unwrap();
        }
        println!("{line}");
    };
    heading("Lynx, ms", &[&PARTS[..], &["sum", "unprofiled"]].concat());
    for (name, times, profile) in report {
        let Some(profile) = profile else { continue };
        let sum: f64 = profile.parts.iter().sum();
        let mut line = format!("{name:<14}");
        for value in profile.parts.iter().chain([&sum, &times[0].1]) {
            write!(line, " {value:>12.1}").unwrap();
        }
        println!("{line}");
        let allowed = times[0].1 * PROFILE_TOLERANCE + PROFILE_SLACK_MS;
        if (sum - times[0].1).abs() > allowed || profile.parts.iter().any(|p| *p < 0.0) {
            unexplained.push(name.clone());
        }
    }
    heading("peak MiB", columns);
    for (name, _, profile) in report {
        let Some(profile) = profile else { continue };
        let mut line = format!("{name:<14}");
        for column in columns {
            match profile.peaks.iter().find(|(n, _)| n == column) {
                Some((_, mib)) => write!(line, " {mib:>12.1}").unwrap(),
                None => write!(line, " {:>12}", "-").unwrap(),
            }
        }
        println!("{line}");
    }
    unexplained
}

/// Builds one comparison program; `None` when this benchmark has no version in `language`.
fn build_other(
    language: &str,
    dir: &Path,
    build: &Path,
    c_compiler: Option<&str>,
) -> Result<Option<Variant>, String> {
    let exe = std::env::consts::EXE_EXTENSION;
    let program = build.join(language.to_lowercase()).with_extension(exe);
    let shown = program.display().to_string();
    let variant = |name, command| Some(Variant { name, command });
    Ok(match language {
        "C" if dir.join("main.c").is_file() => {
            let mut command = Command::new(c_compiler.expect("found"));
            command
                .args(["-O2", "-o"])
                .arg(&program)
                .arg(dir.join("main.c"));
            if !cfg!(windows) {
                command.arg("-pthread");
            }
            run(&mut command)?;
            variant("C", vec![shown])
        }
        "Rust" if dir.join("main.rs").is_file() => {
            run(Command::new("rustc")
                .args(["--edition", "2021", "-C", "opt-level=3", "-o"])
                .arg(&program)
                .arg(dir.join("main.rs")))?;
            variant("Rust", vec![shown])
        }
        "Go" if dir.join("main.go").is_file() => {
            run(Command::new("go")
                .args(["build", "-o"])
                .arg(&program)
                .arg(dir.join("main.go"))
                .env("GO111MODULE", "off"))?;
            variant("Go", vec![shown])
        }
        "Java" if dir.join("Main.java").is_file() => {
            let classes = build.join("java");
            run(Command::new("javac")
                .arg("-d")
                .arg(&classes)
                .arg(dir.join("Main.java")))?;
            variant(
                "Java",
                vec![
                    "java".to_string(),
                    "-cp".to_string(),
                    classes.display().to_string(),
                    "Main".to_string(),
                ],
            )
        }
        _ => None,
    })
}

/// The timings as JSON: `{"commit": ..., "benchmarks": {name: {variant: ms}}}`, and with
/// `--profile` also `"profile"`, each benchmark's parts in ms, and `"peak_mib"`.
fn to_json(report: &[Row]) -> String {
    let commit = std::env::var("GITHUB_SHA").ok().or_else(|| {
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    });
    let mut out = String::from("{\n");
    writeln!(out, "  \"commit\": {:?},", commit.unwrap_or_default()).unwrap();
    out.push_str("  \"unit\": \"ms\"");
    type Pairs = Vec<(&'static str, f64)>;
    let mut section = |title: &str, rows: Vec<(&String, Pairs)>| {
        if rows.is_empty() {
            return;
        }
        let rows: Vec<String> = rows
            .iter()
            .map(|(name, values)| {
                let entries: Vec<String> = values
                    .iter()
                    .map(|(key, value)| format!("{key:?}: {value:.1}"))
                    .collect();
                format!("    {name:?}: {{ {} }}", entries.join(", "))
            })
            .collect();
        write!(out, ",\n  {title:?}: {{\n{}\n  }}", rows.join(",\n")).unwrap();
    };
    section(
        "benchmarks",
        report
            .iter()
            .map(|(n, times, _)| (n, times.clone()))
            .collect(),
    );
    let profiles = || report.iter().filter_map(|(n, _, p)| Some((n, p.as_ref()?)));
    section(
        "profile",
        profiles()
            .map(|(n, p)| (n, PARTS.into_iter().zip(p.parts).collect()))
            .collect(),
    );
    section(
        "peak_mib",
        profiles().map(|(n, p)| (n, p.peaks.clone())).collect(),
    );
    out.push_str("\n}\n");
    out
}
