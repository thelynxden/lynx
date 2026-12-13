//! Pipeline tests: IR snapshots (T4.5), warning-free generated C (T5.1), and the JSON
//! formats Den relies on (T5.6).

use std::path::{Path, PathBuf};
use std::process::Command;

use lynx_driver::{Mode, front_end};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_tests() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(repo().join("tests/run"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "lynx"))
        .collect();
    files.sort();
    files
}

fn program(path: &Path, mode: Mode) -> lynx_ir::ir::Program {
    let compiled = front_end(path, mode).unwrap();
    assert!(
        compiled.program.is_some(),
        "{} does not compile: {:?}",
        path.display(),
        compiled.diagnostics
    );
    compiled.program.unwrap()
}

/// T4.5: the IR of every run test, in debug mode.
#[test]
fn ir_snapshots() {
    for path in run_tests() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let ir = lynx_ir::print_program(&program(&path, Mode::Debug));
        insta::assert_snapshot!(name, ir);
    }
}

/// A C compiler to check generated code with, and its strictest warning flags.
struct Checker {
    name: String,
    program: std::ffi::OsString,
    args: Vec<&'static str>,
    envs: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    msvc: bool,
}

impl Checker {
    fn check(&self, dir: &Path, include: &Path, source: &Path) -> std::process::Output {
        let mut command = Command::new(&self.program);
        command.envs(self.envs.iter().map(|(k, v)| (k, v)));
        command.args(&self.args).current_dir(dir);
        command
            .arg(if self.msvc { "/I" } else { "-I" })
            .arg(include)
            .arg(source);
        command.output().unwrap()
    }
}

const GNU_STRICT: [&str; 8] = [
    "-std=c11",
    "-Wall",
    "-Wextra",
    "-Wpedantic",
    "-Wshadow",
    "-Wconversion",
    "-Werror",
    "-fsyntax-only",
];
const MSVC_STRICT: [&str; 5] = ["/nologo", "/std:c11", "/W4", "/WX", "/Zs"];

fn available_compilers() -> Vec<Checker> {
    let mut checkers = Vec::new();
    for name in ["clang", "gcc"] {
        let works = Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if works {
            checkers.push(Checker {
                name: name.to_string(),
                program: name.into(),
                args: GNU_STRICT.to_vec(),
                envs: Vec::new(),
                msvc: false,
            });
        }
    }
    #[cfg(windows)]
    {
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "x86_64"
        };
        if let Some(command) = cc::windows_registry::find(arch, "cl.exe") {
            checkers.push(Checker {
                name: "cl.exe".to_string(),
                program: command.get_program().to_owned(),
                args: MSVC_STRICT.to_vec(),
                envs: command
                    .get_envs()
                    .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
                    .collect(),
                msvc: true,
            });
        }
    }
    let _ = MSVC_STRICT;
    checkers
}

/// T5.1: the generated C for every run test, and the runtime, compile without a single
/// warning under each C compiler available here.
#[test]
fn generated_c_has_no_warnings() {
    let checkers = available_compilers();
    assert!(
        !checkers.is_empty(),
        "no C compiler available to check generated code"
    );

    let dir = lynx_driver::TempDir::new("warnings").unwrap();
    let include = dir.path().join("include");
    std::fs::create_dir_all(&include).unwrap();
    std::fs::write(include.join("lynx.h"), lynx_runtime_build::LYNX_H).unwrap();
    let runtime = dir.path().join("lynx_runtime.c");
    std::fs::write(&runtime, lynx_runtime_build::RUNTIME_C).unwrap();

    let mut sources = vec![runtime];
    for path in run_tests() {
        for mode in [Mode::Debug, Mode::Release] {
            let name = format!("{}_{mode:?}.c", path.file_stem().unwrap().to_string_lossy());
            let file = dir.path().join(name);
            std::fs::write(&file, lynx_codegen_c::emit(&program(&path, mode))).unwrap();
            sources.push(file);
        }
    }

    for checker in &checkers {
        for source in &sources {
            let output = checker.check(dir.path(), &include, source);
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.status.success(),
                "{} rejects {}:\n{text}",
                checker.name,
                source.display()
            );
        }
    }
    eprintln!(
        "checked {} files with: {}",
        sources.len(),
        checkers
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

fn schema(name: &str) -> jsonschema::Validator {
    let text = std::fs::read_to_string(repo().join(format!("schemas/{name}.schema.json"))).unwrap();
    jsonschema::validator_for(&serde_json::from_str(&text).unwrap()).unwrap()
}

fn assert_valid(validator: &jsonschema::Validator, value: &serde_json::Value) {
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{value} does not match the schema: {errors:?}"
    );
}

/// T5.6: diagnostics printed with `--message-format json` match their schema.
#[test]
fn json_diagnostics_match_the_schema() {
    let validator = schema("diagnostic");
    let mut sources = lynx_diagnostics::SourceMap::new();
    let file = sources.add(
        "bad.lynx",
        "void main()\n{\n    integer x = \"text\";\n    println(missing);\n}\n",
    );
    let parsed = lynx_syntax::parse(file, sources.file(file).text());
    let checked =
        lynx_sema::check_module(&parsed.module, lynx_sema::Options { require_main: true });
    assert!(checked.diagnostics.len() >= 2);
    let mut all = checked.diagnostics.clone();
    // One without a location, one without a code.
    all.push(lynx_diagnostics::Diagnostic::error("no `main` function found").with_help("add one"));
    for diagnostic in &all {
        let json: serde_json::Value =
            serde_json::from_str(&lynx_diagnostics::render_json(diagnostic, &sources)).unwrap();
        assert_valid(&validator, &json);
    }
    let invalid = serde_json::json!({"version": 2, "severity": "fatal"});
    assert!(!validator.is_valid(&invalid));
}

/// T5.6: the build plan schema and `BuildPlan` accept and reject the same documents.
#[test]
fn build_plans_match_the_schema() {
    let validator = schema("build-plan");
    let dir = lynx_driver::TempDir::new("plan").unwrap();
    let good = serde_json::json!({"version": 1, "entry": "src/main.lynx", "output": "build/app", "mode": "release"});
    assert_valid(&validator, &good);
    let path = dir.path().join("plan.json");
    std::fs::write(&path, good.to_string()).unwrap();
    let plan = lynx_driver::BuildPlan::load(&path).unwrap();
    assert_eq!(plan.mode, Mode::Release);
    assert_eq!(
        plan.entry,
        dir.path().join("src/main.lynx"),
        "relative to the plan's directory"
    );

    let bad_documents = [
        serde_json::json!({"version": 1, "entry": "a.lynx", "output": "a", "mode": "fast"}),
        serde_json::json!({"version": 1, "entry": "a.lynx", "mode": "debug"}),
        serde_json::json!({"version": 1, "entry": "a.lynx", "output": "a", "mode": "debug", "extra": true}),
        serde_json::json!({"version": 2, "entry": "a.lynx", "output": "a", "mode": "debug"}),
    ];
    for bad in bad_documents {
        assert!(!validator.is_valid(&bad), "schema accepts {bad}");
        std::fs::write(&path, bad.to_string()).unwrap();
        assert!(
            lynx_driver::BuildPlan::load(&path).is_err(),
            "BuildPlan accepts {bad}"
        );
    }
}
