//! Repository automation, run with `cargo xtask <command>`.

mod dist;

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
Usage: cargo xtask <command>

Commands:
  test-all   Run all Rust tests, then all Den (Go) tests
  bench      Compare the LLVM and C backends on the programs in benches/ (T18.5)
  dist       Build a release of the toolchain for this machine, staged and archived
             in dist/ (--out DIR to choose), and check it (T21.1)
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("test-all") => test_all(),
        Some("bench") => bench(),
        Some("dist") => dist::dist(&args[1..]),
        Some("help" | "--help" | "-h") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

fn repo_root() -> PathBuf {
    // xtask/Cargo.toml lives one level below the repository root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask has a parent directory")
        .to_path_buf()
}

fn test_all() -> Result<(), String> {
    let root = repo_root();

    if has_command("cargo-nextest") {
        run(Command::new("cargo")
            .args(["nextest", "run", "--workspace"])
            .current_dir(&root))?;
        // nextest does not run doctests.
        run(Command::new("cargo")
            .args(["test", "--workspace", "--doc"])
            .current_dir(&root))?;
    } else {
        run(Command::new("cargo")
            .args(["test", "--workspace"])
            .current_dir(&root))?;
    }

    run(Command::new("go")
        .args(["test", "./..."])
        .current_dir(root.join("den")))?;
    Ok(())
}

/// How much slower than the C backend the LLVM backend may be on any benchmark.
const BENCH_TOLERANCE: f64 = 1.25;
/// Runs per build, alternating between the backends; the fastest counts.
const BENCH_RUNS: usize = 7;

/// Builds each program in benches/ with both backends in release mode, checks that they
/// print the same, and fails when LLVM is more than `BENCH_TOLERANCE` times slower.
fn bench() -> Result<(), String> {
    let root = repo_root();
    run(Command::new("cargo")
        .args(["build", "--release", "-p", "lynxc"])
        .current_dir(&root))?;
    let lynxc = root
        .join("target/release/lynxc")
        .with_extension(env::consts::EXE_EXTENSION);
    let out = env::temp_dir().join(format!("lynx-bench-{}", std::process::id()));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut programs: Vec<PathBuf> = std::fs::read_dir(root.join("benches"))
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "lynx"))
        .collect();
    programs.sort();
    let mut slow = Vec::new();
    println!(
        "{:<16} {:>10} {:>10} {:>7}",
        "program", "C (ms)", "LLVM (ms)", "ratio"
    );
    for program in &programs {
        let name = program.file_stem().unwrap().to_string_lossy().into_owned();
        let mut exes = Vec::new();
        for backend in ["c", "llvm"] {
            let exe = out
                .join(format!("{name}-{backend}"))
                .with_extension(env::consts::EXE_EXTENSION);
            run(Command::new(&lynxc)
                .args(["build", "--release", "--backend", backend, "-o"])
                .arg(&exe)
                .arg(program))?;
            exes.push((backend, exe));
        }
        // The backends take turns, so a slow moment on a shared machine hits both.
        let mut results = vec![(f64::MAX, Vec::new()); exes.len()];
        for _ in 0..BENCH_RUNS {
            for ((backend, exe), (best, output)) in exes.iter().zip(results.iter_mut()) {
                let start = std::time::Instant::now();
                let result = Command::new(exe)
                    .output()
                    .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
                *best = best.min(start.elapsed().as_secs_f64() * 1000.0);
                if !result.status.success() {
                    return Err(format!("{name} ({backend}) failed: {result:?}"));
                }
                *output = result.stdout;
            }
        }
        if results[0].1 != results[1].1 {
            return Err(format!(
                "{name}: the C and LLVM builds print different output"
            ));
        }
        let ratio = results[1].0 / results[0].0;
        println!(
            "{name:<16} {:>10.1} {:>10.1} {ratio:>7.2}",
            results[0].0, results[1].0
        );
        if ratio > BENCH_TOLERANCE {
            slow.push(name);
        }
    }
    let _ = std::fs::remove_dir_all(&out);
    if slow.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the LLVM backend is more than {BENCH_TOLERANCE}x slower than C on: {}",
            slow.join(", ")
        ))
    }
}

fn run(command: &mut Command) -> Result<(), String> {
    let description = format!("{command:?}");
    let status = command
        .status()
        .map_err(|error| format!("could not start {description}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{description} failed with {status}"))
    }
}

fn has_command(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}
