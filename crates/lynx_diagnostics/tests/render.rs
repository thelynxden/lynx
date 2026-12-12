use lynx_diagnostics::{Diagnostic, SourceMap, Span, codes, render_human, render_json};

fn sample() -> (SourceMap, Diagnostic) {
    let mut sources = SourceMap::new();
    let file = sources.add(
        "main.lynx",
        "void main()\n{\n    integer count = \"three\";\n}\n",
    );
    let diagnostic = Diagnostic::error("mismatched types")
        .with_code(codes::E0002)
        .with_primary(
            Span::new(file, 34, 41),
            "expected `integer`, found `string`",
        )
        .with_secondary(Span::new(file, 18, 25), "declared as `integer` here")
        .with_help("use `\"three\".length()` or a number literal");
    (sources, diagnostic)
}

#[test]
fn human_single_line() {
    let (sources, diagnostic) = sample();
    insta::assert_snapshot!(render_human(&diagnostic, &sources, false));
}

#[test]
fn human_multi_line_span() {
    let mut sources = SourceMap::new();
    let file = sources.add("block.lynx", "if (ready)\n{\n    start();\n}\n");
    let diagnostic = Diagnostic::warning("this block is never executed")
        .with_primary(Span::new(file, 11, 27), "unreachable block")
        .with_note("`ready` is always false here");
    insta::assert_snapshot!(render_human(&diagnostic, &sources, false));
}

#[test]
fn human_crlf_source() {
    let mut sources = SourceMap::new();
    let file = sources.add("windows.lynx", "void main()\r\n{\r\n    x = 1;\r\n}\r\n");
    let diagnostic = Diagnostic::error("cannot find `x` in this scope")
        .with_primary(Span::new(file, 20, 21), "not found");
    insta::assert_snapshot!(render_human(&diagnostic, &sources, false));
}

#[test]
fn human_without_location() {
    let sources = SourceMap::new();
    let diagnostic = Diagnostic::error("no `main` function found")
        .with_help("add `void main()` to the entry file");
    insta::assert_snapshot!(render_human(&diagnostic, &sources, false));
}

#[test]
fn json_line() {
    let (sources, diagnostic) = sample();
    let json = render_json(&diagnostic, &sources);
    assert!(
        !json.contains('\n'),
        "JSON diagnostics must fit on one line"
    );
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    insta::assert_json_snapshot!(value);
}

#[test]
fn json_columns_count_characters() {
    let mut sources = SourceMap::new();
    let file = sources.add("unicode.lynx", "string s = \"é\" + y;");
    let diagnostic = Diagnostic::error("cannot find `y` in this scope")
        .with_primary(Span::new(file, 18, 19), "not found");
    let value: serde_json::Value =
        serde_json::from_str(&render_json(&diagnostic, &sources)).unwrap();
    // "é" is two bytes: `y` starts at byte offset 18 but is the 18th character, so column 18
    // (counting bytes would give column 19).
    assert_eq!(value["labels"][0]["start"], 18);
    assert_eq!(value["labels"][0]["column"], 18);
}
