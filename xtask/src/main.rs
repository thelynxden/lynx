//! Repository automation, run with `cargo xtask <command>`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
Usage: cargo xtask <command>

Commands:
  test-all   Run all Rust tests, then all Den (Go) tests
  dist       Build and stage a release (not implemented until T21.1)
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("test-all") => test_all(),
        Some("dist") => Err("`cargo xtask dist` is planned for task T21.1".to_string()),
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
