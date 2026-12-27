use std::process::Command;

fn lynxc(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(args)
        .output()
        .expect("lynxc starts")
}

#[test]
fn version_matches_the_workspace_version() {
    let output = lynxc(&["--version"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("lynxc {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_arguments_are_rejected() {
    let output = lynxc(&["--no-such-flag"]);
    assert!(!output.status.success());
}

fn temp_file(name: &str, contents: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("lynxc_cli_{}_{name}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn lex_prints_tokens() {
    let path = temp_file("ok.lynx", b"void main() {}\n");
    let output = lynxc(&["lex", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("1:1 Keyword(Void) \"void\""), "{stdout}");
    assert!(stdout.trim_end().ends_with("Eof \"\""), "{stdout}");
}

#[test]
fn lex_reports_errors_with_exit_code_1() {
    let path = temp_file("bad.lynx", b"integer x = 0b102;\n");
    let output = lynxc(&["lex", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("[E0004]"));
}

#[test]
fn lex_rejects_invalid_utf8() {
    let path = temp_file("latin1.lynx", b"string s = \"caf\xe9\";\n");
    let output = lynxc(&["lex", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("[E0001]"));
}

#[test]
fn missing_file_is_an_error() {
    let output = lynxc(&["lex", "no/such/file.lynx"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
}

#[test]
fn parse_dump_ast_shows_grouping() {
    let path = temp_file("expr.lynx", b"void main()\n{\n    x = a + b * c;\n}\n");
    let output = lynxc(&["parse", "--dump-ast", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("x = a + (b * c);"));
}

#[test]
fn check_prints_json_diagnostics_on_stdout() {
    let path = temp_file("bad_syntax.lynx", b"void main()\n{\n    integer x = ;\n}\n");
    let output = lynxc(&["check", "--message-format", "json", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(first["code"], "E0010");
    assert_eq!(first["labels"][0]["line"], 3);
}

#[test]
fn check_succeeds_on_a_valid_file() {
    let path = temp_file(
        "good.lynx",
        b"void main()\n{\n    println(\"Hello, Lynx!\");\n}\n",
    );
    let output = lynxc(&["check", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_dump_types_prints_expression_types() {
    let path = temp_file(
        "types.lynx",
        b"void main()\n{\n    byte b = 10;\n    var x = b + 1;\n}\n",
    );
    let output = lynxc(&["check", "--dump-types", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("4:13 b + 1 : byte"), "{stdout}");
}

#[test]
fn check_reports_type_errors() {
    let path = temp_file(
        "type_error.lynx",
        b"void main()\n{\n    integer x = \"text\";\n}\n",
    );
    let output = lynxc(&["check", "--message-format", "json", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"code\":\"E0103\""));
}

/// A fresh directory for one test, removed afterwards.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lynxc_cli_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn file(&self, name: &str, contents: &str) -> std::path::PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn exe(path: std::path::PathBuf) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap().to_os_string();
    name.push(std::env::consts::EXE_SUFFIX);
    path.with_file_name(name)
}

#[test]
fn build_writes_a_native_executable() {
    let dir = Scratch::new("build");
    let source = dir.file(
        "hello.lynx",
        "void main()\n{\n    println(\"Hello, native!\");\n}\n",
    );
    let output = lynxc(&["build", source.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let program = exe(dir.0.join("hello"));
    let run = Command::new(&program)
        .output()
        .expect("the built program runs");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "Hello, native!\n");
}

#[test]
fn build_from_a_plan() {
    let dir = Scratch::new("plan");
    dir.file(
        "main.lynx",
        "integer main()\n{\n    println(\"from plan\");\n    return 4;\n}\n",
    );
    let plan = dir.file(
        "build-plan.json",
        r#"{"version": 1, "entry": "main.lynx", "output": "out/app", "mode": "release"}"#,
    );
    let output = lynxc(&["build", "--plan", plan.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(exe(dir.0.join("out/app"))).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout), "from plan\n");
    assert_eq!(run.status.code(), Some(4));
}

#[test]
fn bad_plans_are_rejected() {
    let dir = Scratch::new("bad_plan");
    let plan = dir.file(
        "plan.json",
        r#"{"version": 9, "entry": "a.lynx", "output": "a", "mode": "debug"}"#,
    );
    let output = lynxc(&["build", "--plan", plan.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("version 9"));
}

#[test]
fn run_forwards_the_exit_code_and_modes() {
    let dir = Scratch::new("modes");
    let source = dir.file(
        "wrap.lynx",
        "integer main()\n{\n    integer max = 2147483647;\n    println(max + 1);\n    return 7;\n}\n",
    );
    for backend in ["c", "interp"] {
        let release = lynxc(&[
            "run",
            "--release",
            "--backend",
            backend,
            source.to_str().unwrap(),
        ]);
        assert_eq!(
            String::from_utf8_lossy(&release.stdout),
            "-2147483648\n",
            "{backend}"
        );
        assert_eq!(release.status.code(), Some(7), "{backend}");

        let debug = lynxc(&["run", "--backend", backend, source.to_str().unwrap()]);
        assert_eq!(debug.status.code(), Some(1), "{backend}");
        assert!(
            String::from_utf8_lossy(&debug.stderr).contains("OverflowException"),
            "{backend}"
        );
    }
}

#[test]
fn compile_errors_stop_build_and_run() {
    let dir = Scratch::new("errors");
    let source = dir.file("bad.lynx", "void main()\n{\n    integer x = \"no\";\n}\n");
    for args in [vec!["build"], vec!["run"]] {
        let mut args = args.clone();
        args.push(source.to_str().unwrap());
        let output = lynxc(&args);
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("E0103"));
    }
}

#[test]
fn the_interpreter_refuses_native_functions() {
    let dir = Scratch::new("native");
    let source = dir.file(
        "native.lynx",
        "native integer abs(integer value);\n\nvoid main()\n{\n    println(abs(-5));\n}\n",
    );
    let interp = lynxc(&["run", "--backend", "interp", source.to_str().unwrap()]);
    assert_eq!(interp.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&interp.stderr).contains("native"));
    // The C backend links it against the C library's `abs`.
    let native = lynxc(&["run", source.to_str().unwrap()]);
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        "5\n",
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
}

/// T8.1: the garbage collector reclaims short-lived objects and strings, so memory stays
/// bounded while a program allocates far more than that in total.
#[test]
fn garbage_is_collected() {
    let dir = Scratch::new("gc");
    let source = dir.file(
        "gc.lynx",
        "native long lynx_heap_size();\n\n\
         class Item\n{\n    public string text;\n    public Item(string text)\n    {\n        this.text = text;\n    }\n}\n\n\
         void main()\n{\n    Item kept = new Item(\"\");\n\
             for (integer i = 0; i < 10000000; i++)\n    {\n\
                 Item item = new Item(\"item number \" + i);\n\
                 if (i % 1000000 == 0)\n        {\n            kept = item;\n        }\n    }\n\
             println(kept.text);\n    println(lynx_heap_size() < 64000000L);\n}\n",
    );
    let output = lynxc(&["run", "--release", source.to_str().unwrap()]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "item number 9000000\ntrue\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// T9: `main(string[] args)` receives the arguments after `--`, in both backends.
#[test]
fn main_receives_arguments() {
    let dir = Scratch::new("args");
    let source = dir.file(
        "args.lynx",
        "void main(string[] args)\n{\n    println(args.length());\n    for (string arg : args)\n    {\n        println(arg);\n    }\n}\n",
    );
    for backend in ["interp", "c"] {
        let output = lynxc(&[
            "run",
            "--backend",
            backend,
            source.to_str().unwrap(),
            "--",
            "first",
            "two words",
        ]);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "2\nfirst\ntwo words\n",
            "{backend}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn build_can_emit_c_and_dump_ir() {
    let dir = Scratch::new("emit");
    let source = dir.file("add.lynx", "integer add(integer a, integer b)\n{\n    return a + b;\n}\n\nvoid main()\n{\n    println(add(1, 2));\n}\n");
    let c_file = dir.0.join("add.c");
    let output = lynxc(&[
        "build",
        "--dump-ir",
        "--emit-c",
        c_file.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("fn add(%0: i32, %1: i32) -> i32 [lx_add__i32_i32]")
    );
    assert!(
        std::fs::read_to_string(&c_file)
            .unwrap()
            .contains("static int32_t lx_add__i32_i32(int32_t l0, int32_t l1)")
    );
}

/// T13.5: generic code that makes ever deeper type arguments is reported, not compiled
/// for ever.
#[test]
fn unbounded_instantiation_is_an_error() {
    let dir = Scratch::new("unbounded");
    let source = dir.file(
        "grow.lynx",
        "class Node<T>\n{\n    public void grow(integer n)\n    {\n        if (n > 0)\n        {\n            new Node<Node<T>>().grow(n - 1);\n        }\n    }\n}\n\nvoid main()\n{\n    new Node<integer>().grow(3);\n}\n",
    );
    let output = lynxc(&["run", "--backend", "interp", source.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("E0143"), "{stderr}");
}

/// The same for a generic function whose result is used: the call left out after the error
/// has no value, which once stopped the compiler with an internal error.
#[test]
fn unbounded_instantiation_of_a_value_is_an_error() {
    let dir = Scratch::new("unbounded-value");
    let source = dir.file(
        "deep.lynx",
        "class Wrap<T>\n{\n    public T value;\n\n    public Wrap(T value)\n    {\n        this.value = value;\n    }\n}\n\ninteger deep<T>(T value, integer n)\n{\n    if (n == 0)\n    {\n        return 0;\n    }\n    return deep(new Wrap<T>(value), n - 1);\n}\n\nvoid main()\n{\n    println(deep(1, 3));\n}\n",
    );
    let output = lynxc(&["run", "--backend", "interp", source.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("E0143"), "{stderr}");
}

/// T14.7: a program of 50 modules, each importing the one before it, compiles and runs.
#[test]
fn fifty_modules_compile() {
    let dir = Scratch::new("fifty");
    for index in 0..50 {
        let body = if index == 0 {
            "export integer value0()\n{\n    return 1;\n}\n".to_string()
        } else {
            format!(
                "import {{ value{previous} }} from \"./m{previous}.lynx\";\n\nexport integer value{index}()\n{{\n    return value{previous}() + {index};\n}}\n",
                previous = index - 1
            )
        };
        dir.file(&format!("m{index}.lynx"), &body);
    }
    let main = dir.file(
        "main.lynx",
        "import { value49 } from \"./m49.lynx\";\n\nvoid main()\n{\n    println(value49());\n}\n",
    );
    for backend in ["interp", "c"] {
        let output = lynxc(&["run", "--backend", backend, main.to_str().unwrap()]);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "1226\n",
            "{backend}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// T15.6: `lynxc list-tests --plan` prints the `@Test` functions and methods as JSON.
#[test]
fn list_tests_prints_test_functions() {
    let dir = Scratch::new("list_tests");
    dir.file(
        "build-plan.json",
        r#"{ "version": 1, "entry": "main.lynx", "output": "out", "mode": "debug" }"#,
    );
    dir.file(
        "main.lynx",
        "import { Test } from \"lynx:testing\";\nimport \"./more.lynx\";\n\n@Test\nvoid addsNumbers()\n{\n}\n\nvoid helper()\n{\n}\n\nvoid main()\n{\n}\n",
    );
    dir.file(
        "more.lynx",
        "import { Test } from \"lynx:testing\";\n\nclass Suite\n{\n    @Test\n    public void checksSuite()\n    {\n    }\n}\n",
    );
    let plan = dir.0.join("build-plan.json");
    let output = lynxc(&["list-tests", "--plan", plan.to_str().unwrap()]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        concat!(
            r#"{"tests":[{"file":"main.lynx","line":5,"name":"addsNumbers","owner":null},"#,
            r#"{"file":"more.lynx","line":6,"name":"checksSuite","owner":"Suite"}],"version":1}"#,
            "\n"
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success());
}

/// T17.8: `lynxc build --test` builds a program that runs every `@Test` of the project,
/// exported or not, and exits with 1 when one fails.
#[test]
fn build_test_runs_the_tests() {
    let dir = Scratch::new("build_test");
    dir.file(
        "build-plan.json",
        r#"{ "version": 1, "entry": "main.lynx", "output": "tests", "mode": "debug" }"#,
    );
    dir.file(
        "main.lynx",
        "import { Test, assertEquals } from \"lynx:testing\";\nimport \"./sub/more.lynx\";\n\n@Test\nvoid passes()\n{\n    assertEquals(2, 1 + 1);\n}\n\n@Test\nvoid fails()\n{\n    assertEquals(3, 1 + 1);\n}\n\nvoid main()\n{\n}\n",
    );
    dir.file(
        "sub/more.lynx",
        "import { Test } from \"lynx:testing\";\n\nclass Suite\n{\n    @Test\n    public void inner()\n    {\n    }\n}\n",
    );
    let plan = dir.0.join("build-plan.json");
    let output = lynxc(&["build", "--plan", plan.to_str().unwrap(), "--test"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = std::process::Command::new(exe(dir.0.join("tests")))
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "PASS passes\nFAIL fails: AssertionException: expected: 3, actual: 2\nPASS Suite.inner\n3 tests, 2 passed, 1 failed\n"
    );
    assert_eq!(run.status.code(), Some(1));

    // Only the generated runner may import what a module does not export.
    dir.file(
        "main.lynx",
        "import { Suite } from \"./sub/more.lynx\";\n\nvoid main()\n{\n}\n",
    );
    let output = lynxc(&["check", dir.0.join("main.lynx").to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
}

/// `--color` colors messages; redirected output is plain unless asked.
#[test]
fn color_is_opt_in_when_redirected() {
    let missing = std::env::temp_dir().join("lynxc-color-missing.lynx");
    let missing = missing.to_str().unwrap();
    let plain = lynxc(&["check", missing]);
    assert!(
        String::from_utf8_lossy(&plain.stderr).starts_with("error: cannot read"),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let colored = lynxc(&["check", "--color", "always", missing]);
    assert!(
        String::from_utf8_lossy(&colored.stderr)
            .starts_with("\x1b[1;31merror\x1b[0m\x1b[1m: cannot read"),
        "{}",
        String::from_utf8_lossy(&colored.stderr)
    );
    let source = temp_file(
        "color.lynx",
        b"void main()\n{\n    integer x = \"no\";\n}\n",
    );
    let output = lynxc(&["check", "--color", "never", source.to_str().unwrap()]);
    assert!(!String::from_utf8_lossy(&output.stderr).contains('\x1b'));
    let output = lynxc(&["check", "--color", "always", source.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("\x1b[31m[E0103] Error:"));
}

/// T18.8: the LLVM backend compiles programs with strings and exceptions, which use each
/// platform's C conventions and unwinding, to objects for every release target.
#[cfg(feature = "llvm")]
#[test]
fn llvm_objects_for_every_target() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/run");
    let dir = Scratch::new("targets");
    for target in [
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
    ] {
        for program in ["exceptions.lynx", "strings.lynx"] {
            let object = dir.0.join(format!("{target}-{program}.o"));
            let source = root.join(program);
            for release in [false, true] {
                let mut args = vec![
                    "build",
                    "--backend",
                    "llvm",
                    "--target",
                    target,
                    "--emit-obj",
                    object.to_str().unwrap(),
                    source.to_str().unwrap(),
                ];
                if release {
                    args.push("--release");
                }
                let output = lynxc(&args);
                assert!(
                    output.status.success(),
                    "{target} {program}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert!(std::fs::metadata(&object).unwrap().len() > 0);
            }
        }
    }
}

#[test]
fn fmt_check_lists_unformatted_files_and_fmt_rewrites_them() {
    let path = temp_file("fmt.lynx", b"void main() { // hi\n  print(1);\n}\n");
    let file = path.to_str().unwrap();
    let check = lynxc(&["fmt", "--check", file]);
    assert_eq!(check.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&check.stdout).contains("fmt.lynx"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "void main() { // hi\n  print(1);\n}\n",
        "--check changes nothing"
    );

    assert!(lynxc(&["fmt", file]).status.success());
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert_eq!(formatted, "void main()\n{ // hi\n    print(1);\n}\n");
    assert!(lynxc(&["fmt", "--check", file]).status.success());
    std::fs::remove_file(&path).ok();
}

#[test]
fn fmt_leaves_files_with_errors_alone() {
    let source = b"void main() { integer = ; }\n";
    let path = temp_file("fmt_bad.lynx", source);
    let output = lynxc(&["fmt", path.to_str().unwrap()]);
    let after = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(after, source);
    assert!(String::from_utf8_lossy(&output.stderr).contains("not formatted"));
}

#[test]
fn fmt_dash_formats_standard_input() {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(["fmt", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"void main(){print(1);}")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "void main()\n{\n    print(1);\n}\n"
    );
}

#[test]
fn explain_prints_an_explanation_without_test_annotations() {
    let output = lynxc(&["--explain", "e0103"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("# E0103: mismatched types"), "{text}");
    assert!(text.contains("// error E0103"), "{text}");
    assert!(!text.contains("//~"), "{text}");
    assert_eq!(lynxc(&["--explain", "E9999"]).status.code(), Some(1));
}

#[test]
fn doc_writes_html_pages_and_warns_about_documentation_mistakes() {
    let dir = std::env::temp_dir().join(format!("lynxc_cli_{}_doc", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.lynx");
    std::fs::write(
        &source,
        "/**\n * Doubles a number.\n * @param m wrong name\n */\nexport integer twice(integer n)\n{\n    return n * 2;\n}\n\nvoid main()\n{\n}\n",
    )
    .unwrap();
    let out = dir.join("site");
    let output = lynxc(&[
        "doc",
        source.to_str().unwrap(),
        "--output",
        out.to_str().unwrap(),
        "--title",
        "Doubler",
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("E0151"), "{stderr}");
    let page = std::fs::read_to_string(out.join("main.html")).unwrap();
    assert!(page.contains("Doubles a number."));
    assert!(out.join("index.html").is_file() && out.join("style.css").is_file());
    std::fs::remove_dir_all(&dir).ok();
}

/// Phase 25: `lynxc expand`, `build --emit-generated`, and the cache of processor results.
#[test]
fn annotation_processors_from_the_command_line() {
    let dir = Scratch::new("processors");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/run/processors");
    dir.file(
        "json.lynx",
        &std::fs::read_to_string(repo.join("json.lynx")).unwrap(),
    );
    dir.file(
        "main.lynx",
        "import { Json } from \"./json.lynx\";

@Json
struct Point
{
    integer x;
    integer y;
}

@Json
struct Player
{
    string name;
    Point at;
}

void main()
{
}
",
    );
    let main = dir.0.join("main.lynx");
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_lynxc"))
            .args(args)
            .env("LYNX_CACHE_DIR", dir.0.join("cache"))
            .env("LYNX_PROCESSOR_LOG", "1")
            .output()
            .unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
        assert!(output.status.success(), "{}", text(output.stderr));
        (text(output.stdout), text(output.stderr))
    };
    let path = main.to_str().unwrap();
    let (expanded, log) = run(&["expand", path]);
    assert!(expanded.starts_with(
        "// Generated by JsonProcessor (json.lynx) for `Point` (main.lynx). Do not edit.\nclass PointJson\n{\n"
    ));
    assert!(log.contains("round 1: ran"), "{log}");

    // T25.9: the same program again runs no processor, in any command.
    let (again, log) = run(&["expand", path]);
    assert_eq!(again, expanded);
    assert!(
        log.contains("round 1: cached") && !log.contains(": ran"),
        "{log}"
    );
    let (_, log) = run(&["check", path]);
    assert!(log.contains("cached") && !log.contains(": ran"), "{log}");

    // T25.8: the same text as files, whose names say what they are for.
    let out = dir.0.join("generated");
    let exe = dir.0.join("program.exe");
    run(&[
        "build",
        path,
        "-o",
        exe.to_str().unwrap(),
        "--emit-generated",
        out.to_str().unwrap(),
    ]);
    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap();
    let files = [
        read("main.Point.JsonProcessor.lynx"),
        read("main.Player.JsonProcessor.lynx"),
    ];
    assert_eq!(files.join("\n"), expanded);

    // A change that processors see runs them; one that they do not see does not.
    let source = std::fs::read_to_string(&main).unwrap();
    dir.file(
        "main.lynx",
        &source.replace("void main()\n{", "void main()\n{\n    println(1);"),
    );
    let (_, log) = run(&["check", path]);
    assert!(!log.contains(": ran"), "{log}");
    dir.file(
        "main.lynx",
        &source.replace("integer y;", "integer y;\n    integer z = 0;"),
    );
    let (_, log) = run(&["check", path]);
    assert!(log.contains("round 1: ran"), "{log}");
    // So does a change to the processor.
    dir.file("main.lynx", &source);
    let processor = std::fs::read_to_string(dir.0.join("json.lynx")).unwrap();
    dir.file("json.lynx", &processor.replace("? \", \" :", "? \",  \" :"));
    let (_, log) = run(&["check", path]);
    assert!(log.contains("round 1: ran"), "{log}");
}
