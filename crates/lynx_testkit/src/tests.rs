use super::*;
use std::collections::HashMap;

/// A compiler that returns canned results, keyed by source file name.
#[derive(Default)]
struct FakeCompiler {
    runs: HashMap<String, RunOutput>,
    checks: HashMap<String, Vec<Reported>>,
}

impl Compiler for FakeCompiler {
    fn run(&self, source: &Path, _mode: Mode) -> Result<RunOutput, String> {
        self.runs
            .get(&stem(source))
            .cloned()
            .ok_or_else(|| "no canned run".to_string())
    }
    fn check(&self, source: &Path) -> Result<Vec<Reported>, String> {
        self.checks
            .get(&stem(source))
            .cloned()
            .ok_or_else(|| "no canned check".to_string())
    }
}

fn ok_output(stdout: &str) -> RunOutput {
    RunOutput {
        stdout: stdout.to_string(),
        stderr: String::new(),
        exit_code: Some(0),
    }
}

/// A temporary repository layout, removed on drop.
struct TempRepo(PathBuf);

impl TempRepo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lynx_testkit_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        TempRepo(root)
    }
    fn write(&self, relative: &str, contents: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn headers_default_when_absent() {
    assert_eq!(
        parse_headers("void main()\n{\n}\n").unwrap(),
        Headers::default()
    );
}

#[test]
fn headers_are_read_from_leading_comments() {
    let source = "// exit-code: 1\n// mode: release\n// stderr-contains: OverflowException\n// stderr-contains: at main\n\nvoid main() {}\n// exit-code: 5\n";
    let headers = parse_headers(source).unwrap();
    assert_eq!(headers.exit_code, 1);
    assert_eq!(headers.mode, Mode::Release);
    assert_eq!(headers.stderr_contains, ["OverflowException", "at main"]);
}

#[test]
fn ordinary_leading_comments_are_not_headers() {
    let source = "// The entry point is a top-level function.\n// Example module: utils.lynx\n// T6.2: shifts\nvoid main() {}\n";
    assert_eq!(parse_headers(source).unwrap(), Headers::default());
}

#[test]
fn unknown_or_invalid_headers_are_errors() {
    assert!(
        parse_headers("// exitcode: 1\n")
            .unwrap_err()
            .contains("unknown test header")
    );
    assert!(parse_headers("// exit-code: one\n").is_err());
    assert!(parse_headers("// mode: fast\n").is_err());
}

#[test]
fn expectations_parse_code_message_and_carets() {
    let source = "\
void main()
{
    println(name.length());    //~ ERROR E0402 cannot access member
    integer x = 1;
    //~^ WARNING unused variable
    //~^^^ NOTE E0001
}
";
    let expectations = parse_expectations(source).unwrap();
    assert_eq!(
        expectations,
        [
            Expectation {
                file: None,
                line: 3,
                severity: Severity::Error,
                code: Some("E0402".into()),
                message: Some("cannot access member".into()),
            },
            Expectation {
                file: None,
                line: 4,
                severity: Severity::Warning,
                code: None,
                message: Some("unused variable".into()),
            },
            Expectation {
                file: None,
                line: 3,
                severity: Severity::Note,
                code: Some("E0001".into()),
                message: None,
            },
        ]
    );
}

#[test]
fn expectations_reject_bad_annotations() {
    assert!(parse_expectations("x //~ FAIL E0001").is_err());
    assert!(parse_expectations("//~^ ERROR E0001").is_err());
}

#[test]
fn json_diagnostics_use_the_primary_label_line() {
    let output = r#"{"version":1,"severity":"error","code":"E0002","message":"unknown character","labels":[{"file":"a.lynx","start":0,"end":1,"line":7,"column":1,"end_line":7,"end_column":2,"message":"","primary":false},{"file":"a.lynx","start":5,"end":6,"line":9,"column":2,"end_line":9,"end_column":3,"message":"here","primary":true}],"notes":[],"help":[]}
{"version":1,"severity":"warning","code":null,"message":"no location","labels":[],"notes":[],"help":[]}
"#;
    let reported = parse_json_diagnostics(output).unwrap();
    assert_eq!(reported[0].line, 9);
    assert_eq!(reported[0].code.as_deref(), Some("E0002"));
    assert_eq!(reported[1].severity, Severity::Warning);
    assert_eq!(reported[1].line, 0);
}

#[test]
fn run_check_normalizes_newlines() {
    let output = ok_output("Hello\r\nLynx\r\n");
    assert!(check_run("Hello\nLynx\n", &Headers::default(), &output).is_ok());
}

#[test]
fn run_check_reports_output_exit_code_and_stderr_problems() {
    let headers = Headers {
        exit_code: 1,
        stderr_contains: vec!["NullException".into()],
        ..Headers::default()
    };
    let output = RunOutput {
        stdout: "a\nB\n".into(),
        stderr: "boom".into(),
        exit_code: Some(0),
    };
    let error = check_run("a\nb\n", &headers, &output).unwrap_err();
    assert!(error.contains("exit code: expected 1, got 0"), "{error}");
    assert!(error.contains("first difference at line 2"), "{error}");
    assert!(
        error.contains("does not contain `NullException`"),
        "{error}"
    );
}

#[test]
fn run_check_notices_a_missing_final_newline() {
    let error = check_run("done\n", &Headers::default(), &ok_output("done")).unwrap_err();
    assert!(error.contains("final newline"), "{error}");
}

#[test]
fn error_check_matches_and_reports_missing_and_unexpected() {
    let expected = parse_expectations("a //~ ERROR E0402\nb //~ WARNING unused\n").unwrap();
    let reported = vec![
        Reported {
            file: None,
            line: 1,
            severity: Severity::Error,
            code: Some("E0402".into()),
            message: "x".into(),
        },
        Reported {
            file: None,
            line: 2,
            severity: Severity::Warning,
            code: None,
            message: "variable is unused".into(),
        },
        Reported {
            file: None,
            line: 2,
            severity: Severity::Note,
            code: None,
            message: "notes are allowed".into(),
        },
    ];
    assert!(check_errors(&expected, &reported).is_ok());

    let wrong = vec![Reported {
        file: None,
        line: 1,
        severity: Severity::Error,
        code: Some("E0001".into()),
        message: "x".into(),
    }];
    let error = check_errors(&expected, &wrong).unwrap_err();
    assert!(error.contains("missing: line 1"), "{error}");
    assert!(error.contains("missing: line 2"), "{error}");
    assert!(error.contains("unexpected: line 1"), "{error}");
}

#[test]
fn discovery_and_running_with_a_fake_compiler() {
    let repo = TempRepo::new("discovery");
    repo.write("tests/run/hello.lynx", "void main() { println(\"hi\"); }\n");
    repo.write("tests/run/hello.out", "hi\n");
    repo.write("tests/errors/bad.lynx", "x //~ ERROR E0002\n");
    repo.write("tests/examples/01-hello-world.out", "Hello, Lynx!\n");
    repo.write("docs/examples/01-hello-world.lynx", "void main() {}\n");
    repo.write("tests/examples/16-null-safety.out", "");
    repo.write("tests/examples/16-null-safety.headers", "// exit-code: 1\n");
    repo.write("docs/examples/16-null-safety.lynx", "void main() {}\n");

    let cases = discover(&repo.0).unwrap();
    let names: Vec<String> = cases
        .iter()
        .map(|c| format!("{}::{}", c.kind.prefix(), c.name))
        .collect();
    assert_eq!(
        names,
        [
            "errors::bad",
            "examples::01-hello-world",
            "examples::16-null-safety",
            "run::hello"
        ]
    );

    let mut compiler = FakeCompiler::default();
    compiler.runs.insert("hello".into(), ok_output("hi\n"));
    compiler
        .runs
        .insert("01-hello-world".into(), ok_output("Hello, Lynx!\n"));
    compiler.runs.insert(
        "16-null-safety".into(),
        RunOutput {
            exit_code: Some(1),
            ..RunOutput::default()
        },
    );
    compiler.checks.insert(
        "bad".into(),
        vec![Reported {
            file: None,
            line: 1,
            severity: Severity::Error,
            code: Some("E0002".into()),
            message: String::new(),
        }],
    );
    for case in &cases {
        run_case(case, &compiler).unwrap_or_else(|error| panic!("{}: {error}", case.name));
    }

    // A wrong canned result makes the case fail.
    compiler.runs.insert("hello".into(), ok_output("bye\n"));
    let hello = cases.iter().find(|c| c.name == "hello").unwrap();
    assert!(run_case(hello, &compiler).is_err());
}

#[test]
fn run_test_without_expected_output_fails() {
    let repo = TempRepo::new("missing_out");
    repo.write("tests/run/lonely.lynx", "void main() {}\n");
    let cases = discover(&repo.0).unwrap();
    let mut compiler = FakeCompiler::default();
    compiler.runs.insert("lonely".into(), ok_output(""));
    let error = run_case(&cases[0], &compiler).unwrap_err();
    assert!(error.contains("cannot read"), "{error}");
}

#[test]
fn error_test_without_annotations_fails() {
    let repo = TempRepo::new("no_annotations");
    repo.write("tests/errors/empty.lynx", "void main() {}\n");
    let cases = discover(&repo.0).unwrap();
    let error = run_case(&cases[0], &FakeCompiler::default()).unwrap_err();
    assert!(error.contains("at least one"), "{error}");
}

#[test]
fn unlocated_expectations_target_line_zero() {
    let expectations = parse_expectations("//~? ERROR E0116 no `main`\nvoid start() {}\n").unwrap();
    assert_eq!(expectations[0].line, 0);
    assert_eq!(expectations[0].code.as_deref(), Some("E0116"));
    let reported = vec![Reported {
        file: None,
        line: 0,
        severity: Severity::Error,
        code: Some("E0116".into()),
        message: "no `main` function found".into(),
    }];
    assert!(check_errors(&expectations, &reported).is_ok());
}
