//! Discovers and checks Lynx language tests (docs/TASKS.md, "Testing strategy").
//!
//! - `tests/run/NAME.lynx` with `NAME.out`: compile, run, compare standard output.
//! - `tests/errors/NAME.lynx`: compile only; diagnostics must match the `//~` annotations.
//! - `tests/examples/NAME.out`: run `docs/examples/NAME.lynx` and compare standard output.
//!   An optional `NAME.headers` file holds header lines for the example, and an optional
//!   `NAME/` directory holds the modules it imports: both are copied into a scratch
//!   directory and run there (through the directory's `main.lynx`, when it has one).
//! - `tests/run/NAME/main.lynx` with `NAME/main.out`, and `tests/errors/NAME/main.lynx`: a
//!   program of several modules. Error annotations may be in any of its files. A
//!   `build-plan.json` in the directory supplies packages, and a `stdlib/` directory
//!   stands in for the standard library.
//!
//! Header lines at the top of a test file (`// key: value`):
//! - `exit-code: N` — expected process exit code (default 0)
//! - `mode: debug | release` — build mode (default debug)
//! - `stderr-contains: TEXT` — standard error must contain TEXT (may repeat)
//! - `ignore: REASON` — skip the test
//!
//! Diagnostic annotations, on the line they refer to (or `//~^` for the line above,
//! `//~^^` for two lines above, `//~?` for a diagnostic with no location):
//! `//~ ERROR E0402 optional message fragment`

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libtest_mimic::Trial;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestKind {
    Run,
    Error,
    Example,
}

impl TestKind {
    fn prefix(self) -> &'static str {
        match self {
            TestKind::Run => "run",
            TestKind::Error => "errors",
            TestKind::Example => "examples",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TestCase {
    pub kind: TestKind,
    pub name: String,
    /// The Lynx source file to compile.
    pub source: PathBuf,
    /// Expected standard output, for run and example tests.
    pub expected_stdout: Option<PathBuf>,
    /// Separate header file, for example tests.
    pub headers_file: Option<PathBuf>,
    /// Modules an example imports, copied next to it before it runs.
    pub fixture: Option<PathBuf>,
    /// The directory of a test made of several files.
    pub dir: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Debug,
    Release,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    pub exit_code: i32,
    pub mode: Mode,
    pub stderr_contains: Vec<String>,
    pub ignore: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl Severity {
    fn parse(word: &str) -> Option<Severity> {
        match word {
            "ERROR" | "error" => Some(Severity::Error),
            "WARNING" | "warning" => Some(Severity::Warning),
            "NOTE" | "note" => Some(Severity::Note),
            _ => None,
        }
    }
}

/// One `//~` annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expectation {
    /// The file the annotation is in, relative to the test; `None` matches any file.
    pub file: Option<String>,
    pub line: u32,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: Option<String>,
}

/// One diagnostic reported by the compiler, reduced to what tests compare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reported {
    /// The file of the primary label, as the compiler names it.
    pub file: Option<String>,
    pub line: u32,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct RunOutput {
    pub stdout: String,
    pub stderr: String,
    /// `None` when the process was killed by a signal.
    pub exit_code: Option<i32>,
}

/// What the harness needs from a compiler. The real implementation calls `lynxc`;
/// self-tests use a fake.
pub trait Compiler: Send + Sync {
    /// Compiles and runs a program.
    fn run(&self, source: &Path, mode: Mode) -> Result<RunOutput, String>;
    /// Compiles without running and returns every diagnostic.
    fn check(&self, source: &Path) -> Result<Vec<Reported>, String>;
}

pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Reads `// key: value` lines at the top of a file, stopping at the first other line.
pub fn parse_headers(source: &str) -> Result<Headers, String> {
    let mut headers = Headers::default();
    for line in source.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix("//") else {
            break;
        };
        if comment.starts_with('~') {
            break;
        }
        let Some((key, value)) = comment.split_once(':') else {
            continue; // an ordinary comment, not a header
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "exit-code" => {
                headers.exit_code = value
                    .parse()
                    .map_err(|_| format!("`exit-code: {value}` is not a number"))?;
            }
            "mode" => {
                headers.mode = match value {
                    "debug" => Mode::Debug,
                    "release" => Mode::Release,
                    _ => return Err(format!("`mode: {value}` must be `debug` or `release`")),
                };
            }
            "stderr-contains" => headers.stderr_contains.push(value.to_string()),
            "ignore" => headers.ignore = Some(value.to_string()),
            // Header keys are lowercase words joined by hyphens. Anything else, such as
            // `// Example module: utils.lynx` or `// T6.2: shifts`, is an ordinary comment.
            _ if !key.chars().all(|c| c.is_ascii_lowercase() || c == '-') => continue,
            _ => return Err(format!("unknown test header `{key}`")),
        }
    }
    Ok(headers)
}

/// Reads every `//~` annotation in a file.
pub fn parse_expectations(source: &str) -> Result<Vec<Expectation>, String> {
    let mut expectations = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let Some(position) = line.find("//~") else {
            continue;
        };
        let line_number = index as u32 + 1;
        let rest = &line[position + 3..];
        // `//~?`: the diagnostic has no location; reported diagnostics use line 0 for that.
        let (rest, unlocated) = match rest.strip_prefix('?') {
            Some(rest) => (rest, true),
            None => (rest, false),
        };
        let carets = rest.chars().take_while(|&c| c == '^').count() as u32;
        let rest = rest[carets as usize..].trim();
        let target = if unlocated {
            0
        } else {
            line_number
                .checked_sub(carets)
                .filter(|&line| line > 0)
                .ok_or_else(|| {
                    format!("line {line_number}: `//~` with {carets} carets points before the file start")
                })?
        };

        let mut words = rest.splitn(2, char::is_whitespace);
        let kind = words.next().unwrap_or_default();
        let severity = Severity::parse(kind).ok_or_else(|| {
            format!(
                "line {line_number}: expected ERROR, WARNING, or NOTE after `//~`, found `{kind}`"
            )
        })?;
        let rest = words.next().unwrap_or_default().trim();

        let (code, message) = match rest.split_once(char::is_whitespace) {
            Some((first, tail)) if is_code(first) => (Some(first.to_string()), tail.trim()),
            _ if is_code(rest) => (Some(rest.to_string()), ""),
            _ => (None, rest),
        };
        expectations.push(Expectation {
            file: None,
            line: target,
            severity,
            code,
            message: (!message.is_empty()).then(|| message.to_string()),
        });
    }
    Ok(expectations)
}

fn is_code(word: &str) -> bool {
    word.len() == 5 && word.starts_with('E') && word[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Parses `lynxc --message-format json` output: one diagnostic per line.
pub fn parse_json_diagnostics(output: &str) -> Result<Vec<Reported>, String> {
    let mut reported = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let value: serde_json::Value = serde_json::from_str(line)
            .map_err(|error| format!("bad JSON diagnostic `{line}`: {error}"))?;
        let severity = value["severity"]
            .as_str()
            .and_then(Severity::parse)
            .ok_or_else(|| format!("diagnostic without a valid severity: {line}"))?;
        let labels = value["labels"].as_array().cloned().unwrap_or_default();
        let primary = labels
            .iter()
            .find(|label| label["primary"] == true)
            .or_else(|| labels.first());
        reported.push(Reported {
            file: primary
                .and_then(|label| label["file"].as_str())
                .map(str::to_string),
            line: primary
                .and_then(|label| label["line"].as_u64())
                .unwrap_or(0) as u32,
            severity,
            code: value["code"].as_str().map(str::to_string),
            message: value["message"].as_str().unwrap_or_default().to_string(),
        });
    }
    Ok(reported)
}

/// Compares a program's output with what the test expects.
pub fn check_run(
    expected_stdout: &str,
    headers: &Headers,
    actual: &RunOutput,
) -> Result<(), String> {
    let mut problems = String::new();
    if actual.exit_code != Some(headers.exit_code) {
        let got = actual
            .exit_code
            .map_or_else(|| "a signal".to_string(), |code| code.to_string());
        writeln!(
            problems,
            "exit code: expected {}, got {got}",
            headers.exit_code
        )
        .unwrap();
    }
    let expected = normalize_newlines(expected_stdout);
    let stdout = normalize_newlines(&actual.stdout);
    if stdout != expected {
        writeln!(
            problems,
            "standard output differs:\n{}",
            line_diff(&expected, &stdout)
        )
        .unwrap();
    }
    let stderr = normalize_newlines(&actual.stderr);
    for needle in &headers.stderr_contains {
        if !stderr.contains(needle.as_str()) {
            writeln!(problems, "standard error does not contain `{needle}`").unwrap();
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        if !stderr.is_empty() {
            writeln!(problems, "--- standard error ---\n{stderr}").unwrap();
        }
        Err(problems)
    }
}

/// Every expectation must match a reported diagnostic, and every reported error or
/// warning must be expected. Unexpected notes are allowed.
pub fn check_errors(expected: &[Expectation], reported: &[Reported]) -> Result<(), String> {
    let mut unmatched: Vec<&Reported> = reported.iter().collect();
    let mut problems = String::new();
    for expectation in expected {
        let found = unmatched.iter().position(|diagnostic| {
            same_file(expectation.file.as_deref(), diagnostic.file.as_deref())
                && diagnostic.line == expectation.line
                && diagnostic.severity == expectation.severity
                && expectation
                    .code
                    .as_ref()
                    .is_none_or(|code| diagnostic.code.as_ref() == Some(code))
                && expectation
                    .message
                    .as_ref()
                    .is_none_or(|message| diagnostic.message.contains(message.as_str()))
        });
        match found {
            Some(index) => {
                unmatched.remove(index);
            }
            None => writeln!(
                problems,
                "missing: line {}: {}",
                expectation.line,
                describe_expectation(expectation)
            )
            .unwrap(),
        }
    }
    for diagnostic in unmatched.iter().filter(|d| d.severity != Severity::Note) {
        writeln!(
            problems,
            "unexpected: {}line {}: {:?} {} {}",
            diagnostic
                .file
                .as_ref()
                .filter(|_| expected.iter().any(|e| e.file.is_some()))
                .map(|f| format!("{f}: "))
                .unwrap_or_default(),
            diagnostic.line,
            diagnostic.severity,
            diagnostic.code.as_deref().unwrap_or("(no code)"),
            diagnostic.message
        )
        .unwrap();
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Whether a reported file is the annotated one: the same path, or one ending in it.
fn same_file(expected: Option<&str>, reported: Option<&str>) -> bool {
    let (Some(expected), Some(reported)) = (expected, reported) else {
        return true;
    };
    let reported = reported.replace('\\', "/");
    reported == expected || reported.ends_with(&format!("/{expected}"))
}

fn describe_expectation(expectation: &Expectation) -> String {
    let place = expectation
        .file
        .as_ref()
        .map(|f| format!("{f}: "))
        .unwrap_or_default();
    format!(
        "{place}{:?} {} {}",
        expectation.severity,
        expectation.code.as_deref().unwrap_or("(any code)"),
        expectation.message.as_deref().unwrap_or("")
    )
}

/// A minimal line diff: shows the first differing line with context.
fn line_diff(expected: &str, actual: &str) -> String {
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let first_difference = expected_lines
        .iter()
        .zip(&actual_lines)
        .position(|(e, a)| e != a)
        .unwrap_or(expected_lines.len().min(actual_lines.len()));
    let mut out = format!("first difference at line {}\n", first_difference + 1);
    let shown = first_difference..first_difference + 5;
    for (label, lines) in [("expected", &expected_lines), ("actual", &actual_lines)] {
        writeln!(out, "  {label}:").unwrap();
        for line in lines.iter().take(shown.end).skip(shown.start) {
            writeln!(out, "    |{line}").unwrap();
        }
        if lines.len() <= first_difference {
            writeln!(out, "    (end of output)").unwrap();
        }
    }
    if expected.ends_with('\n') != actual.ends_with('\n') {
        writeln!(out, "  (the outputs differ in the final newline)").unwrap();
    }
    out
}

/// Runs one test case against a compiler.
pub fn run_case(case: &TestCase, compiler: &dyn Compiler) -> Result<(), String> {
    let source = read(&case.source)?;
    let header_text = match &case.headers_file {
        Some(path) => read(path)?,
        None => source.clone(),
    };
    let headers = parse_headers(&header_text)?;

    match case.kind {
        TestKind::Run | TestKind::Example => {
            let expected_path = case
                .expected_stdout
                .as_ref()
                .ok_or_else(|| format!("{} has no expected output file", case.source.display()))?;
            let expected = read(expected_path)?;
            let output = match &case.fixture {
                // The example and the modules it imports, side by side.
                Some(fixture) => {
                    let scratch = Scratch::new(&case.name)?;
                    copy_dir(fixture, &scratch.0)?;
                    let name = case.source.file_name().expect("a file name");
                    let source = scratch.0.join(name);
                    fs::copy(&case.source, &source).map_err(|e| e.to_string())?;
                    // A module without `main` runs through the fixture's `main.lynx`.
                    let main = scratch.0.join("main.lynx");
                    let entry = if main.is_file() { main } else { source };
                    compiler.run(&entry, headers.mode)?
                }
                None => compiler.run(&case.source, headers.mode)?,
            };
            check_run(&expected, &headers, &output)
        }
        TestKind::Error => {
            let expected = match &case.dir {
                Some(dir) => {
                    let mut all = Vec::new();
                    for file in lynx_files(dir)? {
                        let relative = file
                            .strip_prefix(dir)
                            .map_err(|e| e.to_string())?
                            .to_string_lossy()
                            .replace('\\', "/");
                        let mut found = parse_expectations(&read(&file)?)
                            .map_err(|e| format!("{relative}: {e}"))?;
                        for expectation in &mut found {
                            expectation.file = (expectation.line > 0).then(|| relative.clone());
                        }
                        all.extend(found);
                    }
                    all
                }
                None => {
                    let file = case
                        .source
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                    let mut found = parse_expectations(&source)?;
                    for expectation in &mut found {
                        expectation.file = file.clone().filter(|_| expectation.line > 0);
                    }
                    found
                }
            };
            if expected.is_empty() {
                return Err("an error test needs at least one `//~` annotation".to_string());
            }
            let reported = compiler.check(&case.source)?;
            check_errors(&expected, &reported)
        }
    }
}

/// A scratch directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Result<Scratch, String> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lynx-test-{}-{n}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let entries = fs::read_dir(from).map_err(|e| format!("cannot list {}: {e}", from.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        let target = to.join(path.file_name().expect("a file name"));
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Every `.lynx` file under a directory, sorted.
fn lynx_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            files.extend(lynx_files(&path)?);
        } else if path.extension().is_some_and(|ext| ext == "lynx") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Finds every test under `repo_root/tests`, sorted by name.
pub fn discover(repo_root: &Path) -> Result<Vec<TestCase>, String> {
    let tests = repo_root.join("tests");
    let mut cases = Vec::new();

    for path in files_with_extension(&tests.join("run"), "lynx")? {
        cases.push(TestCase {
            kind: TestKind::Run,
            name: stem(&path),
            expected_stdout: Some(path.with_extension("out")),
            headers_file: None,
            fixture: None,
            dir: None,
            source: path,
        });
    }
    for dir in test_dirs(&tests.join("run"))? {
        let source = dir.join("main.lynx");
        cases.push(TestCase {
            kind: TestKind::Run,
            name: stem(&dir),
            expected_stdout: Some(source.with_extension("out")),
            headers_file: None,
            fixture: None,
            dir: Some(dir),
            source,
        });
    }
    for path in files_with_extension(&tests.join("errors"), "lynx")? {
        cases.push(TestCase {
            kind: TestKind::Error,
            name: stem(&path),
            expected_stdout: None,
            headers_file: None,
            fixture: None,
            dir: None,
            source: path,
        });
    }
    for dir in test_dirs(&tests.join("errors"))? {
        cases.push(TestCase {
            kind: TestKind::Error,
            name: stem(&dir),
            expected_stdout: None,
            headers_file: None,
            fixture: None,
            source: dir.join("main.lynx"),
            dir: Some(dir),
        });
    }
    let examples = repo_root.join("docs").join("examples");
    for path in files_with_extension(&tests.join("examples"), "out")? {
        let name = stem(&path);
        let headers = path.with_extension("headers");
        let fixture = tests.join("examples").join(&name);
        cases.push(TestCase {
            kind: TestKind::Example,
            source: examples.join(format!("{name}.lynx")),
            headers_file: headers.exists().then_some(headers),
            expected_stdout: Some(path),
            fixture: fixture.is_dir().then_some(fixture),
            dir: None,
            name,
        });
    }

    cases.sort_by(|a, b| (a.kind.prefix(), &a.name).cmp(&(b.kind.prefix(), &b.name)));
    Ok(cases)
}

fn files_with_extension(directory: &Path, extension: &str) -> Result<Vec<PathBuf>, String> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot list {}: {error}", directory.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == extension) {
            files.push(path);
        }
    }
    Ok(files)
}

/// Directories with a `main.lynx`: tests made of several files.
fn test_dirs(directory: &Path) -> Result<Vec<PathBuf>, String> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot list {}: {error}", directory.display()))?;
    let mut dirs = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.join("main.lynx").is_file() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Turns test cases into libtest-mimic trials. A non-empty `variant` (such as the backend)
/// is appended to each name: `run::hello@c`.
pub fn trials(cases: Vec<TestCase>, compiler: Arc<dyn Compiler>, variant: &str) -> Vec<Trial> {
    cases
        .into_iter()
        .map(|case| {
            let mut name = format!("{}::{}", case.kind.prefix(), case.name);
            if !variant.is_empty() {
                name = format!("{name}@{variant}");
            }
            let ignored = fs::read_to_string(case.headers_file.as_ref().unwrap_or(&case.source))
                .ok()
                .and_then(|text| parse_headers(&text).ok())
                .is_some_and(|headers| headers.ignore.is_some());
            let compiler = Arc::clone(&compiler);
            Trial::test(name, move || {
                run_case(&case, compiler.as_ref()).map_err(Into::into)
            })
            .with_ignored_flag(ignored)
        })
        .collect()
}

#[cfg(test)]
mod tests;
