//! Runs the language tests in `tests/` against this `lynxc` (docs/TASKS.md, "Testing strategy").
//!
//! Error tests run once. Run and example tests run under every backend, in debug and release
//! builds, which must all produce the expected output (differential testing, T18.7):
//! `run::name@interp`, `run::name@c`, and `run::name@llvm`. `run::name@llvm-gc` runs the
//! LLVM build again with its collector collecting every 100 allocations and checking each
//! minor collection against a full trace (T23.3).
//!
//! `explain::E0103` checks the ```lynx examples of an error code's explanation (T22.3).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use libtest_mimic::Trial;
use lynx_diagnostics::codes::{self, ErrorCode};
use lynx_testkit::{
    Compiler, Mode, Reported, RunOutput, TestKind, check_errors, discover, parse_expectations,
    parse_json_diagnostics, trials,
};

struct Lynxc {
    backend: &'static str,
    /// LYNX_GC_STRESS and LYNX_GC_VERIFY (runtime/src/lynx_gc.c).
    gc_stress: bool,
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
        if self.gc_stress {
            command
                .env("LYNX_GC_STRESS", "100")
                .env("LYNX_GC_VERIFY", "1");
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

impl Lynxc {
    /// The diagnostics of `lynxc run --backend interp`, which lowers the program to IR.
    fn run_diagnostics(&self, source: &Path) -> Result<Vec<Reported>, String> {
        let output = Self::command()
            .args(["run", "--backend", "interp", "--message-format", "json"])
            .arg(source)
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

    let c = Lynxc {
        backend: "c",
        gc_stress: false,
    };
    let mut all = trials(errors, Arc::new(c), "");
    let variants: &[(&'static str, &'static str, bool)] = if cfg!(feature = "llvm") {
        &[
            ("interp", "interp", false),
            ("c", "c", false),
            ("llvm", "llvm", false),
            ("llvm", "llvm-gc", true),
        ]
    } else {
        &[("interp", "interp", false), ("c", "c", false)]
    };
    for &(backend, name, gc_stress) in variants {
        all.extend(trials(
            programs.clone(),
            Arc::new(Lynxc { backend, gc_stress }),
            name,
        ));
    }
    all.extend(codes::ALL.iter().map(|&code| {
        Trial::test(format!("explain::{}", code.code), move || {
            check_explanation(code).map_err(Into::into)
        })
    }));
    libtest_mimic::run(&args, all).exit();
}

/// Codes whose example cannot be a short program: invalid UTF-8, and code nested hundreds
/// of levels deep.
const NO_EXAMPLE: &[&str] = &["E0001", "E0013"];

/// Codes found while the program is lowered to IR, after `lynxc check` stops: their
/// examples run in the interpreter instead.
const FOUND_IN_LOWERING: &[&str] = &["E0143"];

/// The first ```lynx example must report `code` where its `//~` annotations say; every
/// other example, the corrected code, must compile without errors or warnings.
fn check_explanation(code: ErrorCode) -> Result<(), String> {
    let text = codes::explanation(code);
    if text.contains("TODO") {
        return Err(format!("explanations/{}.md is not written yet", code.code));
    }
    let mut examples = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        match &mut current {
            None if line.trim_end() == "```lynx" => current = Some(String::new()),
            Some(_) if line.trim_end() == "```" => examples.push(current.take().unwrap()),
            Some(example) => {
                example.push_str(line);
                example.push('\n');
            }
            None => {}
        }
    }
    if examples.is_empty() && !NO_EXAMPLE.contains(&code.code) {
        return Err("no ```lynx example".to_string());
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("explain")
        .join(code.code);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let compiler = Lynxc {
        backend: "c",
        gc_stress: false,
    };
    for (index, example) in examples.iter().enumerate() {
        let expected = parse_expectations(example)?;
        let shows_code = expected
            .iter()
            .any(|e| e.code.as_deref() == Some(code.code));
        if index == 0 && !shows_code {
            return Err(format!(
                "the first example must be annotated with `//~ ERROR {}` (or WARNING)",
                code.code
            ));
        }
        let path = dir.join(format!("example{}.lynx", index + 1));
        std::fs::write(&path, example).map_err(|error| error.to_string())?;
        let reported = if FOUND_IN_LOWERING.contains(&code.code) {
            compiler.run_diagnostics(&path)?
        } else {
            compiler.check(&path)?
        };
        check_errors(&expected, &reported)
            .map_err(|problems| format!("example {}:\n{problems}", index + 1))?;
    }
    Ok(())
}
