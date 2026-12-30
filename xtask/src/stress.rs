//! `cargo xtask stress`: runs programs that work the garbage collector hard, over and over,
//! on every processor. Errors that depend on timing show up once in hundreds or thousands
//! of runs, which a test that runs once per commit does not reach.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::{repo_root, run};

/// Programs of `tests/run`, each with its expected output.
const PROGRAMS: [&str; 8] = [
    "gc",
    "gc_concurrent",
    "gc_old_to_young",
    "iterator_objects",
    "json",
    "list_storage",
    "threading",
    "classes",
];

/// `LYNX_GC_STRESS`, `LYNX_GC_VERIFY`, and `LYNX_GC_THREADS` (runtime/src/lynx_gc.c). Without
/// the check, the timing is closer to a program's own.
const SETTINGS: [[&str; 3]; 8] = [
    ["100", "1", "4"],
    ["300", "1", "1"],
    ["1000", "1", "4"],
    ["4000", "1", "4"],
    ["100", "0", "4"],
    ["500", "0", "4"],
    ["2000", "0", "1"],
    ["0", "0", "4"],
];

/// Far longer than any of the programs takes on a busy machine.
const TIMEOUT: Duration = Duration::from_secs(60);

pub fn stress(args: &[String]) -> Result<(), String> {
    let minutes: f64 = match args {
        [] => 1.0,
        [flag, value] if flag == "--minutes" => value
            .parse()
            .ok()
            .filter(|minutes| (0.0..=600.0).contains(minutes))
            .ok_or_else(|| format!("`{value}` is not a number of minutes"))?,
        _ => return Err("usage: cargo xtask stress [--minutes N]".into()),
    };
    let root = repo_root();
    run(Command::new("cargo")
        .args(["build", "--release", "-p", "lynxc"])
        .current_dir(&root))?;
    let dir = root.join("target/stress");
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let lynxc = root
        .join("target/release/lynxc")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let mut programs = Vec::new();
    for name in PROGRAMS {
        let source = root.join("tests/run").join(name);
        let program = dir
            .join(name)
            .with_extension(std::env::consts::EXE_EXTENSION);
        run(Command::new(&lynxc)
            .args(["build", "--release", "--backend", "llvm", "-o"])
            .arg(&program)
            .arg(source.with_extension("lynx")))?;
        programs.push((name, program, read(&source.with_extension("out"))?));
    }

    let end = Instant::now() + Duration::from_secs_f64(minutes * 60.0);
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(BTreeMap::<String, (usize, String)>::new());
    std::thread::scope(|scope| {
        for worker in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            let (programs, next, failures, dir) = (&programs, &next, &failures, &dir);
            scope.spawn(move || {
                while Instant::now() < end {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let (name, program, expected) = &programs[index % programs.len()];
                    let settings = SETTINGS[index / programs.len() % SETTINGS.len()];
                    let output = dir.join(format!("worker{worker}"));
                    if let Err((kind, details)) = run_once(program, settings, expected, &output) {
                        let [stress, verify, threads] = settings;
                        let key = format!(
                            "{name}: {kind} (LYNX_GC_STRESS={stress} LYNX_GC_VERIFY={verify} LYNX_GC_THREADS={threads})"
                        );
                        eprintln!("{key}");
                        // The details of the first one of each kind.
                        failures.lock().unwrap().entry(key).or_insert((0, details)).0 += 1;
                    }
                }
            });
        }
    });

    let runs = next.into_inner();
    let failures = failures.into_inner().unwrap();
    println!("{runs} runs of {} programs", programs.len());
    if failures.is_empty() {
        return Ok(());
    }
    for (key, (count, details)) in &failures {
        println!("\n{count} x {key}\n{details}");
    }
    let failed: usize = failures.values().map(|(count, _)| count).sum();
    Err(format!("{failed} of {runs} runs failed"))
}

/// Runs a program and compares its output; an error is its kind and its details.
fn run_once(
    program: &Path,
    [stress, verify, threads]: [&str; 3],
    expected: &str,
    output: &Path,
) -> Result<(), (String, String)> {
    let failed = |error: std::io::Error| ("cannot run".to_string(), error.to_string());
    let [stdout, stderr] = ["out", "err"].map(|extension| output.with_extension(extension));
    let mut child = Command::new(program)
        .env("LYNX_GC_STRESS", stress)
        .env("LYNX_GC_VERIFY", verify)
        .env("LYNX_GC_THREADS", threads)
        // Files, not pipes: a full pipe would look like a program that hangs.
        .stdout(File::create(&stdout).map_err(failed)?)
        .stderr(File::create(&stderr).map_err(failed)?)
        .spawn()
        .map_err(failed)?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if start.elapsed() > TIMEOUT {
            let stacks = stacks(child.id());
            child.kill().map_err(failed)?;
            child.wait().map_err(failed)?;
            return Err(("hangs".into(), stacks));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let text = |path: &PathBuf| {
        let bytes = fs::read(path).unwrap_or_default();
        String::from_utf8_lossy(&bytes).replace("\r\n", "\n")
    };
    if !status.success() {
        return Err((status.to_string(), text(&stderr)));
    }
    let written = text(&stdout);
    if written != expected {
        return Err(("wrong output".into(), written));
    }
    Ok(())
}

/// What each thread of a hanging program is doing, where the system has a tool for it.
fn stacks(id: u32) -> String {
    if !cfg!(target_os = "macos") {
        return "(no stacks on this system)".into();
    }
    match Command::new("sample").args([&id.to_string(), "1"]).output() {
        Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
        Err(error) => format!("sample: {error}"),
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|error| format!("{}: {error}", path.display()))
}
