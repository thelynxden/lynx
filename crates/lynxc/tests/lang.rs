//! Runs the language tests in `tests/` against this `lynxc` (docs/TASKS.md, "Testing strategy").
//!
//! Error tests run once. Run and example tests run under every backend, in debug and release
//! builds, which must all produce the expected output (differential testing, T18.7):
//! `run::name@interp`, `run::name@c`, and `run::name@llvm`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use lynx_testkit::{
    Compiler, Mode, Reported, RunOutput, TestKind, discover, parse_json_diagnostics, trials,
};

struct Lynxc {
    backend: &'static str,
}

impl Lynxc {
    fn command() -> Command {
        Command::new(env!("CARGO_BIN_EXE_lynxc"))
    }

    /// The source, or its directory's build plan, and a stand-in standard library.
    fn input(command: &mut Command, source: &Path) {
        let dir = source.parent().unwrap_or(Path::new("."));
        // Programs that create files create them next to themselves: for examples, in a
        // scratch copy.
        command.current_dir(dir);
        let plan = dir.join("build-plan.json");
        if plan.is_file() {
            command.arg("--plan").arg(plan);
        } else {
            command.arg(source);
        }
        let stdlib = dir.join("stdlib");
        if stdlib.is_dir() {
            command.env("LYNX_STDLIB", stdlib);
        }
    }
}

impl Compiler for Lynxc {
    fn run(&self, source: &Path, mode: Mode) -> Result<RunOutput, String> {
        let mut command = Self::command();
        command.args(["run", "--backend", self.backend]);
        if mode == Mode::Release {
            command.arg("--release");
        }
        Self::input(&mut command, source);
        let output = command
            .output()
            .map_err(|error| format!("cannot start lynxc: {error}"))?;
        // Exit code 2 means lynxc itself failed, not the program.
        if output.status.code() == Some(2) {
            return Err(format!(
                "lynxc internal error:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(RunOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    fn check(&self, source: &Path) -> Result<Vec<Reported>, String> {
        let mut command = Self::command();
        command.args(["check", "--message-format", "json"]);
        Self::input(&mut command, source);
        let output = command
            .output()
            .map_err(|error| format!("cannot start lynxc: {error}"))?;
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
    let (errors, programs): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .partition(|case| case.kind == TestKind::Error);

    let mut all = trials(errors, Arc::new(Lynxc { backend: "c" }), "");
    let backends: &[&'static str] = if cfg!(feature = "llvm") {
        &["interp", "c", "llvm"]
    } else {
        &["interp", "c"]
    };
    for &backend in backends {
        all.extend(trials(
            programs.clone(),
            Arc::new(Lynxc { backend }),
            backend,
        ));
    }
    libtest_mimic::run(&args, all).exit();
}
