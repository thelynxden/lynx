//! Pipeline tests: IR snapshots (T4.5), warning-free generated C (T5.1), the JSON formats
//! Den relies on (T5.6), and C-compatible struct layout (T7.5).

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

/// T8.5: object layout and runtime type information in the generated C: each class's
/// header and fields, vtable, and type record.
#[test]
fn c_snapshot_of_classes() {
    let c = lynx_codegen_c::emit(&program(
        &repo().join("tests/run/classes.lynx"),
        Mode::Debug,
    ));
    // Only the declarations: function bodies are covered by the IR snapshots.
    let declarations: String = c
        .lines()
        .take_while(|line| !(line.starts_with("static ") && line.ends_with(") {")))
        .filter(|line| !line.is_empty())
        .map(|line| format!("{line}\n"))
        .collect();
    insta::assert_snapshot!(declarations);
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
        // The runtime includes the garbage collector's header.
        for include in [include.to_path_buf(), dir.join("bdwgc/include")] {
            command
                .arg(if self.msvc { "/I" } else { "-I" })
                .arg(include);
        }
        command.arg(source);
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
    lynx_driver::write_runtime_sources(dir.path()).unwrap();
    let include = dir.path().join("include");
    let runtime = dir.path().join("lynx_runtime.c");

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

/// T7.5: a struct has the same size and field offsets as the equivalent C struct
/// (Specification §13.3). Checked at compile time with `_Static_assert` under every C
/// compiler available here.
#[test]
fn struct_layout_matches_c() {
    let checkers = available_compilers();
    assert!(!checkers.is_empty(), "no C compiler available");
    let dir = lynx_driver::TempDir::new("layout").unwrap();
    let include = dir.path().join("include");
    std::fs::create_dir_all(&include).unwrap();
    std::fs::write(include.join("lynx.h"), lynx_runtime_build::LYNX_H).unwrap();

    let lynx = dir.path().join("layout.lynx");
    std::fs::write(
        &lynx,
        "struct Inner { byte tag; double value; }\n\
         struct Mixed { byte a; double b; integer c; ubyte d; long e; character f; boolean g; \
         Inner h; float i; short j; ushort k; uinteger l; ulong m; isize n; usize o; }\n\
         void main() { println(Mixed {}); }\n",
    )
    .unwrap();
    let fields = [
        ("int8_t", "a"),
        ("double", "b"),
        ("int32_t", "c"),
        ("uint8_t", "d"),
        ("int64_t", "e"),
        ("uint32_t", "f"),
        ("bool", "g"),
        ("struct RefInner", "h"),
        ("float", "i"),
        ("int16_t", "j"),
        ("uint16_t", "k"),
        ("uint32_t", "l"),
        ("uint64_t", "m"),
        ("int64_t", "n"),
        ("uint64_t", "o"),
    ];
    let mut c = lynx_codegen_c::emit(&program(&lynx, Mode::Debug));
    c.push_str(
        "\n#include <stddef.h>\nstruct RefInner { int8_t tag; double value; };\nstruct RefMixed {",
    );
    for (ty, name) in fields {
        c.push_str(&format!(" {ty} {name};"));
    }
    c.push_str(" };\n");
    c.push_str("_Static_assert(sizeof(lx_struct0) == sizeof(struct RefInner), \"Inner size\");\n");
    c.push_str("_Static_assert(offsetof(lx_struct0, f1) == offsetof(struct RefInner, value), \"Inner.value\");\n");
    c.push_str("_Static_assert(sizeof(lx_struct1) == sizeof(struct RefMixed), \"Mixed size\");\n");
    for (index, (_, name)) in fields.iter().enumerate() {
        c.push_str(&format!(
            "_Static_assert(offsetof(lx_struct1, f{index}) == offsetof(struct RefMixed, {name}), \"Mixed.{name}\");\n"
        ));
    }
    let source = dir.path().join("layout.c");
    std::fs::write(&source, c).unwrap();
    for checker in &checkers {
        let output = checker.check(dir.path(), &include, &source);
        assert!(
            output.status.success(),
            "{}: layout differs from C:\n{}{}",
            checker.name,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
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

    assert_eq!(plan.packages.1, lynx_driver::ProcessorLimits::default());
    let limited = serde_json::json!({"version": 1, "entry": "a.lynx", "output": "a", "mode": "debug", "processors": {"steps": 5}});
    assert_valid(&validator, &limited);
    std::fs::write(&path, limited.to_string()).unwrap();
    let limits = lynx_driver::BuildPlan::load(&path).unwrap().packages.1;
    assert_eq!(limits.steps, 5);
    assert_eq!(
        limits.memory,
        lynx_driver::ProcessorLimits::default().memory
    );

    let bad_documents = [
        serde_json::json!({"version": 1, "entry": "a.lynx", "output": "a", "mode": "debug", "processors": {"time": 5}}),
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
