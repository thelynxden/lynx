//! Runs the language tests in `tests/` (run, error, and example tests) against this `lynxc`.
//! See docs/TASKS.md, "Testing strategy".

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use lynx_testkit::{Compiler, Mode, Reported, RunOutput, discover, parse_json_diagnostics, trials};

struct Lynxc;

impl Lynxc {
    fn command() -> Command {
        Command::new(env!("CARGO_BIN_EXE_lynxc"))
    }
}

impl Compiler for Lynxc {
    fn run(&self, source: &Path, mode: Mode) -> Result<RunOutput, String> {
        let mut command = Self::command();
        command.arg("run");
        if mode == Mode::Release {
            command.arg("--release");
        }
        let output = command
            .arg(source)
            .output()
            .map_err(|error| format!("cannot start lynxc: {error}"))?;
        Ok(RunOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    fn check(&self, source: &Path) -> Result<Vec<Reported>, String> {
        let output = Self::command()
            .args(["check", "--message-format", "json"])
            .arg(source)
            .output()
            .map_err(|error| format!("cannot start lynxc: {error}"))?;
        // Exit code 2 means the compiler itself failed, not the program being checked.
        if output.status.code() == Some(2) {
            return Err(format!(
                "lynxc internal error:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        parse_json_diagnostics(&String::from_utf8_lossy(&output.stdout))
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/lynxc is two levels below the repository root")
        .to_path_buf()
}

fn main() {
    let args = libtest_mimic::Arguments::from_args();
    let cases =
        discover(&repo_root()).unwrap_or_else(|error| panic!("test discovery failed: {error}"));
    libtest_mimic::run(&args, trials(cases, Arc::new(Lynxc))).exit();
}
