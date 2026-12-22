//! `cargo xtask bench`: the benchmark suite in tests/bench (T18.5, T23.1).
//!
//! Each benchmark is a directory with the same program in Lynx (`main.lynx`) and, for
//! comparison, in C, Rust, Go, and Java. Every version must print the same line. By
//! default only the Lynx program runs, built with the C and the LLVM backend in release
//! mode, and the LLVM build may not be more than `TOLERANCE` times slower. `--compare`
//! also builds and runs the other languages whose toolchains are installed, `--json PATH`
//! writes the timings, and `--runs N` changes how many runs each program gets.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{has_command, repo_root, run};

/// How much slower than the C backend the LLVM backend may be on any benchmark.
const TOLERANCE: f64 = 1.25;

/// One way to build and run a benchmark.
struct Variant {
    name: &'static str,
    /// The command that runs the built program.
    command: Vec<String>,
}

pub fn bench(args: &[String]) -> Result<(), String> {
    let mut compare = false;
    let mut json: Option<PathBuf> = None;
    let mut runs = 7usize;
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

    let mut columns: Vec<&str> = vec!["Lynx (LLVM)", "Lynx (C)"];
    columns.extend(&languages);
    let mut table = format!("{:<14}", "benchmark");
    for column in &columns {
        write!(table, " {column:>12}").unwrap();
    }
    println!("{table}");
    let mut report = Vec::new();
    let mut slow = Vec::new();
    for name in &names {
        let dir = suite.join(name);
        let build = out.join(name);
        std::fs::create_dir_all(&build).map_err(|e| e.to_string())?;
        let mut variants = Vec::new();
        for (column, backend) in [("Lynx (LLVM)", "llvm"), ("Lynx (C)", "c")] {
            let program = build.join(format!("lynx-{backend}")).with_extension(exe);
            run(Command::new(&lynxc)
                .args(["build", "--release", "--backend", backend, "-o"])
                .arg(&program)
                .arg(dir.join("main.lynx")))?;
            variants.push(Variant {
                name: column,
                command: vec![program.display().to_string()],
            });
        }
        for &language in &languages {
            if let Some(variant) = build_other(language, &dir, &build, c_compiler)? {
                variants.push(variant);
            }
        }
        // The variants take turns, so a slow moment on a shared machine hits all of them.
        let mut best = vec![f64::MAX; variants.len()];
        let mut outputs = vec![String::new(); variants.len()];
        for _ in 0..runs {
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
        report.push((
            name.clone(),
            variants
                .iter()
                .map(|v| v.name)
                .zip(best)
                .collect::<Vec<_>>(),
        ));
    }
    let _ = std::fs::remove_dir_all(&out);
    if let Some(path) = json {
        std::fs::write(&path, to_json(&report)).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
    }
    if slow.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the LLVM backend is more than {TOLERANCE}x slower than C on: {}",
            slow.join(", ")
        ))
    }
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

/// The timings as JSON: `{"commit": ..., "benchmarks": {name: {variant: ms}}}`.
fn to_json(report: &[(String, Vec<(&str, f64)>)]) -> String {
    let commit = std::env::var("GITHUB_SHA").ok().or_else(|| {
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    });
    let mut out = String::from("{\n");
    writeln!(out, "  \"commit\": {:?},", commit.unwrap_or_default()).unwrap();
    out.push_str("  \"unit\": \"ms\",\n  \"benchmarks\": {\n");
    for (index, (name, times)) in report.iter().enumerate() {
        let entries: Vec<String> = times
            .iter()
            .map(|(v, ms)| format!("{v:?}: {ms:.1}"))
            .collect();
        let comma = if index + 1 < report.len() { "," } else { "" };
        writeln!(out, "    {name:?}: {{ {} }}{comma}", entries.join(", ")).unwrap();
    }
    out.push_str("  }\n}\n");
    out
}
