//! T24.1 and T24.2: the front end written in Lynx (`compiler/`) against the Rust one. The
//! Rust `lynxc` builds `compiler/src/main.lynx` once; then
//! - for every Lynx file in the repository, `lynxc dump-syntax` and the Lynx front end's
//!   `dump-syntax` must print the same tokens, syntax tree, and syntax errors
//!   (crates/lynx_syntax/src/dump.rs describes the form);
//! - for every entry program of the tests and examples, `lynxc dump-check` and the Lynx
//!   front end's `dump-check` must print the same diagnostics and expression types;
//! - for every entry program that compiles, `lynxc dump-ir` and the Lynx front end's
//!   `dump-ir` must print the same optimized IR, in Debug and in Release mode.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/lynxc is two levels below the repository root")
        .to_path_buf()
}

/// Every `.lynx` file under `dir`, outside build output and vendored code.
fn lynx_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let skip = ["target", ".git", "node_modules", "bdwgc", "build", "out"];
            if !skip.contains(&name.as_str()) && !name.starts_with('.') {
                lynx_files(&path, out);
            }
        } else if name.ends_with(".lynx") {
            out.push(path);
        }
    }
}

/// The front end built from `compiler/` by this `lynxc`, once for every test.
fn front_end() -> &'static Path {
    static FRONT_END: OnceLock<PathBuf> = OnceLock::new();
    FRONT_END.get_or_init(build_front_end)
}

fn build_front_end() -> PathBuf {
    let output = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lynx-front-end");
    let status = Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .arg("build")
        .arg("--release")
        .arg(repo_root().join("compiler/src/main.lynx"))
        .arg("-o")
        .arg(&output)
        .status()
        .expect("cannot start lynxc");
    assert!(
        status.success(),
        "lynxc cannot build compiler/src/main.lynx"
    );
    let exe = output.with_extension(std::env::consts::EXE_EXTENSION);
    if exe.exists() { exe } else { output }
}

fn dump(command: &mut Command) -> String {
    let output = command.output().expect("cannot start the dump");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        text.push_str(&format!(
            "exit {:?}\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    text
}

/// The first line where the two dumps differ, with some context.
fn first_difference(expected: &str, actual: &str) -> String {
    first_difference_of(expected, actual, "dump-syntax")
}

fn first_difference_of(expected: &str, actual: &str, command: &str) -> String {
    let (e, a): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    let at = e
        .iter()
        .zip(&a)
        .position(|(x, y)| x != y)
        .unwrap_or(e.len().min(a.len()));
    let from = at.saturating_sub(3);
    let context =
        |lines: &[&str]| lines[from.min(lines.len())..(at + 3).min(lines.len())].join("\n");
    format!(
        "line {}:\n--- lynxc {command}\n{}\n--- compiler/ (Lynx)\n{}",
        at + 1,
        context(&e),
        context(&a)
    )
}

#[test]
fn lynx_front_end_matches_rust() {
    let root = repo_root();
    let front_end = front_end();
    let mut files = Vec::new();
    lynx_files(&root, &mut files);
    files.sort();
    let mut failures = Vec::new();
    let mut compared = 0;
    for file in &files {
        // Files that are not UTF-8 test the reader, not the lexer.
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        if String::from_utf8(bytes).is_err() {
            continue;
        }
        compared += 1;
        let expected = dump(
            Command::new(env!("CARGO_BIN_EXE_lynxc"))
                .arg("dump-syntax")
                .arg(file),
        );
        let actual = dump(Command::new(front_end).arg("dump-syntax").arg(file));
        if expected != actual {
            let relative = file
                .strip_prefix(&root)
                .unwrap_or(file)
                .display()
                .to_string();
            failures.push(format!(
                "{relative}: {}",
                first_difference(&expected, &actual)
            ));
        }
    }
    assert!(compared > 100, "found only {compared} Lynx files");
    assert!(
        failures.is_empty(),
        "{} of {compared} files differ:\n\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// Whether a file is UTF-8; other files test the reader, which compiler/ does not have.
fn is_utf8(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| String::from_utf8(bytes).is_ok())
}

/// The `.lynx` files directly in `dir`, sorted.
fn lynx_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "lynx"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// The entry programs of the tests and examples, as crates/lynx_testkit finds them, and the
/// test directories left out because they need a Den build plan.
fn entry_programs(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    for dir in ["tests/run", "tests/errors", "docs/examples"] {
        entries.extend(lynx_files_in(&root.join(dir)));
    }
    // Directories with a `main.lynx`: tests made of several files.
    for dir in ["tests/run", "tests/examples", "tests/errors", "tests/bench"] {
        let Ok(read) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = read
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("main.lynx").is_file())
            .collect();
        dirs.sort();
        for test in dirs {
            if test.join("build-plan.json").is_file() {
                skipped.push(test);
            } else {
                entries.push(test.join("main.lynx"));
            }
        }
    }
    entries.push(root.join("compiler/src/main.lynx"));
    (entries, skipped)
}

/// Runs `compare` on every item, on several threads, and collects what it returns. The
/// items are independent; each thread takes the next one left, so a slow item does not
/// hold back a whole share of them.
fn in_parallel<T: Sync>(items: &[T], compare: impl Fn(&T) -> Option<String> + Sync) -> Vec<String> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads.min(items.len()).max(1))
            .map(|_| {
                scope.spawn(|| {
                    let mut found = Vec::new();
                    while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                        found.extend(compare(item));
                    }
                    found
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a comparison thread"))
            .collect()
    })
}

/// The relative name of a file, with forward slashes.
fn relative_name(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

#[test]
fn lynx_checker_matches_rust() {
    let root = repo_root();
    let front_end = front_end();
    let stdlib = root.join("stdlib");
    let (entries, plans) = entry_programs(&root);
    let (entries, not_utf8): (Vec<PathBuf>, Vec<PathBuf>) =
        entries.into_iter().partition(|path| is_utf8(path));
    let compare = |file: &PathBuf| -> Option<String> {
        let expected = dump(
            Command::new(env!("CARGO_BIN_EXE_lynxc"))
                .arg("dump-check")
                .arg(file)
                .env("LYNX_STDLIB", &stdlib),
        );
        let actual = dump(
            Command::new(front_end)
                .arg("dump-check")
                .arg(file)
                .env("LYNX_STDLIB", &stdlib),
        );
        (expected != actual).then(|| {
            let relative = file
                .strip_prefix(&root)
                .unwrap_or(file)
                .display()
                .to_string();
            format!(
                "{relative}: {}",
                first_difference_of(&expected, &actual, "dump-check")
            )
        })
    };
    let mut failures = in_parallel(&entries, compare);
    failures.sort();
    eprintln!(
        "compared {} entry programs; skipped {} that need a Den build plan ({}) and {} that are not UTF-8",
        entries.len(),
        plans.len(),
        plans
            .iter()
            .map(|p| relative_name(&root, p))
            .collect::<Vec<_>>()
            .join(", "),
        not_utf8.len()
    );
    assert!(
        entries.len() > 100,
        "found only {} entry programs",
        entries.len()
    );
    assert!(
        failures.is_empty(),
        "{} of {} programs differ:\n\n{}",
        failures.len(),
        entries.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

#[test]
fn lynx_ir_matches_rust() {
    let root = repo_root();
    let front_end = front_end();
    let stdlib = root.join("stdlib");
    let (entries, plans) = entry_programs(&root);
    // Error tests do not compile; the rest do, apart from a few examples that import
    // packages, which both front ends must then refuse.
    let errors = root.join("tests/errors");
    let mut runs: Vec<(PathBuf, bool)> = entries
        .into_iter()
        .filter(|path| !path.starts_with(&errors) && is_utf8(path))
        .flat_map(|path| [(path.clone(), false), (path, true)])
        .collect();
    // The compiler itself is by far the largest: start it first.
    runs.sort_by_key(|(path, _)| !path.ends_with("compiler/src/main.lynx"));
    let compiled = AtomicUsize::new(0);
    let compare = |(file, release): &(PathBuf, bool)| -> Option<String> {
        let command = |program: &Path| {
            let mut command = Command::new(program);
            command.arg("dump-ir").arg(file).env("LYNX_STDLIB", &stdlib);
            if *release {
                command.arg("--release");
            }
            command
        };
        let expected = command(Path::new(env!("CARGO_BIN_EXE_lynxc"))).output();
        let expected = expected.expect("cannot start lynxc");
        let actual = command(front_end)
            .output()
            .expect("cannot start the front end");
        let mode = if *release { "--release" } else { "debug" };
        let name = format!("{} ({mode})", relative_name(&root, file));
        if !expected.status.success() {
            // A program that does not compile: the Lynx front end must refuse it too.
            return actual
                .status
                .success()
                .then(|| format!("{name}: lynxc refuses it, the Lynx front end lowers it"));
        }
        compiled.fetch_add(1, Ordering::Relaxed);
        let expected = String::from_utf8_lossy(&expected.stdout);
        let mut text = String::from_utf8_lossy(&actual.stdout).into_owned();
        if !actual.status.success() {
            text.push_str(&format!(
                "exit {:?}\n{}",
                actual.status.code(),
                String::from_utf8_lossy(&actual.stderr)
            ));
        }
        (expected != text).then(|| {
            format!(
                "{name}: {}",
                first_difference_of(&expected, &text, "dump-ir")
            )
        })
    };
    let mut failures = in_parallel(&runs, compare);
    failures.sort();
    let compiled = compiled.into_inner();
    eprintln!(
        "compared the IR of {} programs in both modes ({} lowerings); skipped {} that do not compile and {} that need a Den build plan ({})",
        compiled / 2,
        compiled,
        (runs.len() - compiled) / 2,
        plans.len(),
        plans
            .iter()
            .map(|p| relative_name(&root, p))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert!(compiled > 100, "lowered only {compiled} programs");
    assert!(
        failures.is_empty(),
        "{} of {} lowerings differ:\n\n{}",
        failures.len(),
        runs.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
