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
