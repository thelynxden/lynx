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
