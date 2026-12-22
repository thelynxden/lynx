//! T24.1: the front end written in Lynx (`compiler/`) against the Rust one. The Rust
//! `lynxc` builds `compiler/src/main.lynx`; then, for every Lynx file in the repository,
//! `lynxc dump-syntax` and the Lynx front end's `dump-syntax` must print the same tokens,
//! syntax tree, and syntax errors (crates/lynx_syntax/src/dump.rs describes the form).

use std::path::{Path, PathBuf};
use std::process::Command;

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

/// The front end built from `compiler/` by this `lynxc`.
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
        "line {}:\n--- lynxc dump-syntax\n{}\n--- compiler/ (Lynx)\n{}",
        at + 1,
        context(&e),
        context(&a)
    )
}

#[test]
fn lynx_front_end_matches_rust() {
    let root = repo_root();
    let front_end = build_front_end();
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
        let actual = dump(Command::new(&front_end).arg("dump-syntax").arg(file));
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
