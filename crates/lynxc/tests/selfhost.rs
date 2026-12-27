//! T24.1 and T24.2: the front end written in Lynx (`compiler/`) against the Rust one. The
//! Rust `lynxc` builds `compiler/src/main.lynx` once; then
//! - for every Lynx file in the repository, `lynxc dump-syntax` and the Lynx front end's
//!   `dump-syntax` must print the same tokens, syntax tree, and syntax errors
//!   (crates/lynx_syntax/src/dump.rs describes the form);
//! - for every entry program of the tests and examples, `lynxc dump-check` and the Lynx
//!   front end's `dump-check` must print the same diagnostics and expression types;
//! - for every entry program that compiles, `lynxc dump-ir` and the Lynx front end's
//!   `dump-ir` must print the same optimized IR, and generate the same C, in Debug and in
//!   Release mode.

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

/// Whether a file of the program in `dir` uses annotation processors, which the compiler
/// written in Lynx does not run (docs/AnnotationProcessors.md §6.5).
fn has_processors(dir: &Path) -> bool {
    lynx_files_in(dir).iter().any(|file| uses_processors(file))
}

fn uses_processors(file: &Path) -> bool {
    let has = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    let text = has(file);
    // An example has the processor in a file beside it.
    text.contains("\"lynx:compiler\"")
        || text
            .split("from \"./")
            .skip(1)
            .filter_map(|rest| rest.split_once('"'))
            .any(|(name, _)| has(&file.with_file_name(name)).contains("\"lynx:compiler\""))
}

/// The entry programs of the tests and examples, as crates/lynx_testkit finds them, and the
/// test directories left out because they need a Den build plan or annotation processors.
fn entry_programs(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    for dir in ["tests/run", "tests/errors", "docs/examples"] {
        entries.extend(
            lynx_files_in(&root.join(dir))
                .into_iter()
                .filter(|file| !uses_processors(file)),
        );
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
            if test.join("build-plan.json").is_file() || has_processors(&test) {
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
        "compared {} entry programs; skipped {} that need a Den build plan or processors ({}) and {} that are not UTF-8",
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
    // Each side lowers a program once, printing its IR and writing its C to a file.
    let c_files = Path::new(env!("CARGO_TARGET_TMPDIR")).join("selfhost-c");
    std::fs::create_dir_all(&c_files).expect("a directory for the generated C");
    let compare = |(file, release): &(PathBuf, bool)| -> Option<String> {
        let mode = if *release { "release" } else { "debug" };
        let key = relative_name(&root, file).replace(['/', '.'], "_");
        let command = |program: &Path, side: &str| {
            let c_file = c_files.join(format!("{key}-{mode}-{side}.c"));
            let _ = std::fs::remove_file(&c_file);
            let mut command = Command::new(program);
            command
                .arg("dump-ir")
                .arg(file)
                .arg("--c-to")
                .arg(&c_file)
                .env("LYNX_STDLIB", &stdlib);
            if *release {
                command.arg("--release");
            }
            (command, c_file)
        };
        let (mut rust, rust_c) = command(Path::new(env!("CARGO_BIN_EXE_lynxc")), "rust");
        let expected = rust.output().expect("cannot start lynxc");
        let (mut lynx, lynx_c) = command(front_end, "lynx");
        let actual = lynx.output().expect("cannot start the front end");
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
        if expected != text {
            return Some(format!(
                "{name}: {}",
                first_difference_of(&expected, &text, "dump-ir")
            ));
        }
        let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
        let (expected_c, actual_c) = (read(&rust_c), read(&lynx_c));
        let result = (expected_c != actual_c).then(|| {
            format!(
                "{name}: {}",
                first_difference_of(&expected_c, &actual_c, "dump-ir --c")
            )
        });
        // Matching C is not kept: the compiler's own is several megabytes.
        if result.is_none() {
            let _ = std::fs::remove_file(&rust_c);
            let _ = std::fs::remove_file(&lynx_c);
        }
        result
    };
    let mut failures = in_parallel(&runs, compare);
    failures.sort();
    let compiled = compiled.into_inner();
    eprintln!(
        "compared the IR and the C of {} programs in both modes ({} lowerings); skipped {} that do not compile and {} that need a Den build plan or processors ({})",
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

/// The compiler written in Lynx as the language tests' compiler: `main run`, with the C
/// compiler `lynxc` would use.
struct LynxCompiler {
    front_end: PathBuf,
    root: PathBuf,
    cc: lynx_driver::CCompiler,
    cache: PathBuf,
}

impl lynx_testkit::Compiler for LynxCompiler {
    fn run(
        &self,
        source: &Path,
        mode: lynx_testkit::Mode,
    ) -> Result<lynx_testkit::RunOutput, String> {
        let dir = source.parent().unwrap_or(Path::new("."));
        let mut command = Command::new(&self.front_end);
        command.arg("run").arg(source);
        if mode == lynx_testkit::Mode::Release {
            command.arg("--release");
        }
        // As in lang.rs: programs run in their own directory, and a test's `stdlib/`
        // stands in for the standard library.
        command.current_dir(dir);
        let stdlib = dir.join("stdlib");
        let stdlib = if stdlib.is_dir() {
            stdlib
        } else {
            self.root.join("stdlib")
        };
        command
            .env("LYNX_STDLIB", stdlib)
            .env("LYNX_RUNTIME", self.root.join("runtime"))
            .env("LYNX_CACHE_DIR", &self.cache)
            .env("LYNX_CC", &self.cc.program)
            .env(
                "LYNX_CC_FLAVOR",
                match self.cc.flavor {
                    lynx_driver::Flavor::Gnu => "gnu",
                    lynx_driver::Flavor::Msvc => "msvc",
                },
            )
            .envs(self.cc.envs.iter().map(|(k, v)| (k, v)));
        let output = command
            .output()
            .map_err(|error| format!("cannot start the Lynx compiler: {error}"))?;
        // Exit code 2 means the compiler failed, not the program.
        if output.status.code() == Some(2) {
            return Err(format!(
                "the Lynx compiler failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(lynx_testkit::RunOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    fn check(&self, _: &Path) -> Result<Vec<lynx_testkit::Reported>, String> {
        Err("error tests are compared through dump-check".to_string())
    }
}

/// T24.2: the language suite passes with the compiler written in Lynx. Every run test and
/// example is built by `main run` with the C backend and checked as crates/lynxc/tests/
/// lang.rs checks it (headers, expected output, exit codes).
#[test]
fn lynx_compiler_passes_the_language_suite() {
    let root = repo_root();
    let cc = lynx_driver::find_c_compiler().expect("a C compiler");
    assert!(
        cc.args.is_empty(),
        "the host C compiler needs no extra arguments"
    );
    let compiler = LynxCompiler {
        front_end: front_end().to_path_buf(),
        root: root.clone(),
        cc,
        cache: Path::new(env!("CARGO_TARGET_TMPDIR")).join("selfhost-cache"),
    };
    let cases = lynx_testkit::discover(&root).expect("the language tests");
    let mut skipped: Vec<String> = Vec::new();
    let mut programs = Vec::new();
    for case in cases {
        let name = relative_name(&root, &case.source);
        if case.kind == lynx_testkit::TestKind::Error {
            continue;
        }
        let dirs = [&case.dir, &case.fixture];
        if uses_processors(&case.source) || dirs.into_iter().flatten().any(|d| has_processors(d)) {
            skipped.push(format!("{name} (uses annotation processors)"));
            continue;
        }
        // A test directory, or the modules an example imports, may come with a plan.
        if [&case.dir, &case.fixture]
            .into_iter()
            .flatten()
            .any(|dir| dir.join("build-plan.json").is_file())
        {
            skipped.push(format!("{name} (needs a Den build plan)"));
            continue;
        }
        let headers = std::fs::read_to_string(case.headers_file.as_ref().unwrap_or(&case.source))
            .ok()
            .and_then(|text| lynx_testkit::parse_headers(&text).ok());
        if let Some(reason) = headers.and_then(|h| h.ignore) {
            skipped.push(format!("{name} (ignored: {reason})"));
            continue;
        }
        programs.push(case);
    }
    let check = |case: &lynx_testkit::TestCase| -> Option<String> {
        lynx_testkit::run_case(case, &compiler)
            .err()
            .map(|problem| format!("{}: {problem}", relative_name(&root, &case.source)))
    };
    // The first build compiles the runtime into the cache; the others then share it.
    let started = std::time::Instant::now();
    let mut failures: Vec<String> = programs.first().and_then(check).into_iter().collect();
    failures.extend(in_parallel(programs.get(1..).unwrap_or_default(), check));
    failures.sort();
    eprintln!(
        "ran {} programs built by the Lynx compiler in {:.1?}; skipped {}: {}",
        programs.len(),
        started.elapsed(),
        skipped.len(),
        skipped.join(", ")
    );
    assert!(
        programs.len() > 60,
        "found only {} programs",
        programs.len()
    );
    assert!(
        failures.is_empty(),
        "{} of {} programs fail:\n\n{}",
        failures.len(),
        programs.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
