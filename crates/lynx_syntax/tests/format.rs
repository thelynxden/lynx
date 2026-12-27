//! T22.2: `lynxc fmt` on every Lynx file in the repository.

use std::path::{Path, PathBuf};

use lynx_diagnostics::SourceMap;
use lynx_syntax::{FormatError, format};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn lynx_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                lynx_files(&path, out);
            }
        } else if name.ends_with(".lynx") {
            out.push(path);
        }
    }
}

fn format_text(text: &str) -> Result<String, FormatError> {
    let mut sources = SourceMap::new();
    let file = sources.add("test.lynx", text);
    format(file, text)
}

/// Every file that parses is formatted without losing anything, and formatting the result
/// again changes nothing.
#[test]
fn formatting_is_safe_and_idempotent_on_every_file() {
    let root = repo_root();
    let mut files = Vec::new();
    for dir in ["tests", "docs", "stdlib", "crates", "editors", "compiler"] {
        lynx_files(&root.join(dir), &mut files);
    }
    assert!(files.len() > 100, "found only {} files", files.len());
    let mut problems = Vec::new();
    let mut formatted_count = 0;
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        let shown = path.strip_prefix(&root).unwrap().display().to_string();
        match format_text(&text) {
            Ok(once) => {
                formatted_count += 1;
                match format_text(&once) {
                    Ok(twice) if twice == once => {}
                    Ok(_) => problems.push(format!("{shown}: formatting twice changes it")),
                    Err(error) => problems.push(format!("{shown}: second pass: {error:?}")),
                }
            }
            Err(FormatError::Syntax(_)) => {}
            Err(FormatError::Unsafe(why)) => problems.push(format!("{shown}: {why}")),
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        formatted_count > 100,
        "formatted only {formatted_count} files"
    );
}

#[test]
fn comments_blank_lines_literals_and_parentheses_are_kept() {
    let text = "// The program.\nimport { a } from \"./a\"; // why\n\n/** Docs. */\nvoid main()\n{\n    // first\n    integer x = 0xFF; // hex\n\n\n    integer y = (x * 2) + 1;\n    /* block */\n    print(\"\\u{41}\" + y);\n    // last\n}\n// end\n";
    let expected = "// The program.\nimport { a } from \"./a\"; // why\n\n/** Docs. */\nvoid main()\n{\n    // first\n    integer x = 0xFF; // hex\n\n    integer y = (x * 2) + 1;\n    /* block */\n    print(\"\\u{41}\" + y);\n    // last\n}\n// end\n";
    assert_eq!(format_text(text).unwrap(), expected);
}

#[test]
fn code_is_reindented_and_crlf_is_kept() {
    let text = "void main() {\r\n  if (true) { print(1); }\r\n}\r\n";
    let expected =
        "void main()\r\n{\r\n    if (true)\r\n    {\r\n        print(1);\r\n    }\r\n}\r\n";
    assert_eq!(format_text(text).unwrap(), expected);
}

#[test]
fn a_comment_inside_an_expression_moves_to_the_end_of_its_statement() {
    let text = "void main()\n{\n    print(1 + // one\n        2);\n}\n";
    let expected = "void main()\n{\n    print(1 +\n        2); // one\n}\n";
    assert_eq!(format_text(text).unwrap(), expected);
}

#[test]
fn fields_stay_together_and_methods_apart() {
    let text = "class A\n{\n    integer x;\n    integer y;\n    void f()\n    {\n    }\n    void g()\n    {\n    }\n}\n\nvoid main()\n{\n}\n";
    let expected = "class A\n{\n    integer x;\n    integer y;\n\n    void f()\n    {\n    }\n\n    void g()\n    {\n    }\n}\n\nvoid main()\n{\n}\n";
    assert_eq!(format_text(text).unwrap(), expected);
}

#[test]
fn files_with_syntax_errors_are_not_formatted() {
    assert!(matches!(
        format_text("void main() { integer = ; }"),
        Err(FormatError::Syntax(_))
    ));
}

#[test]
fn comments_after_headers_and_annotations_stay_on_their_line() {
    let text = "@Deprecated // old\nclass A // the class\n{\n    void f() // why\n    {\n        if (true) // always\n        {\n        }\n    }\n}\n\nvoid main()\n{\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}

#[test]
fn line_breaks_in_chains_operators_and_arguments_are_kept() {
    let text = "void main()\n{\n    ctx.project()\n        .setName(\"a\")\n        .setVersion(\"1\");\n    string s = \"a\"\n        + \"b\";\n    print(\n        1,\n        2\n    );\n    Point p = Point\n    {\n        x: 1,\n        y: 2\n    };\n    var f = () -> { print(1); };\n    var g = switch (s) { case \"a\" -> 1; default -> 2; };\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}

#[test]
fn aligned_trailing_comments_stay_aligned() {
    let text = "void main()\n{\n    integer a = 1;     // one\n    integer bb = 22;   // two\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}

#[test]
fn one_line_declarations_stay_together() {
    let text = "native double sin(double x);\nnative double cos(double x);\n\nvoid main()\n{\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}

#[test]
fn long_lines_are_wrapped() {
    let text = "void main()\n{\n    string message = \"the first part of a long message\" + \" and the second part of it\" + \" and the third\";\n    configure(\"an argument that is long enough\", \"another argument that is long\", 42, true, false, 7);\n    ctx.project().setName(\"a project with a long name\").setVersion(\"1.0.0\").setDescription(\"described\");\n}\n";
    let expected = "void main()\n{\n    string message = \"the first part of a long message\" + \" and the second part of it\"\n        + \" and the third\";\n    configure(\n        \"an argument that is long enough\",\n        \"another argument that is long\",\n        42,\n        true,\n        false,\n        7\n    );\n    ctx.project()\n        .setName(\"a project with a long name\")\n        .setVersion(\"1.0.0\")\n        .setDescription(\"described\");\n}\n";
    let formatted = format_text(text).unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_text(&formatted).unwrap(), formatted);
}

#[test]
fn lines_that_fit_are_not_wrapped() {
    let text = "void main()\n{\n    configure(\"short\", 42);\n    ctx.project().setName(\"a\").setVersion(\"1\");\n    integer total = a + b + c;\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}

/// A lambda stays on one line only with everything in it, so formatting again changes nothing.
#[test]
fn a_one_line_lambda_with_longer_content_becomes_a_block() {
    let text = "void main()\n{\n    run(() -> { twice(() -> { }); });\n    run(() -> { print(1); });\n    check(\"a message that is long\", () -> { check(\"another message that is long\", () -> { print(\"done with it\"); }); });\n}\n";
    let expected = "void main()\n{\n    run(() ->\n    {\n        twice(() ->\n        {\n        });\n    });\n    run(() -> { print(1); });\n    check(\n        \"a message that is long\",\n        () -> { check(\"another message that is long\", () -> { print(\"done with it\"); }); }\n    );\n}\n";
    let formatted = format_text(text).unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_text(&formatted).unwrap(), formatted);
}

#[test]
fn a_blank_line_before_an_export_is_kept() {
    let text = "// A module.\n\nexport integer one()\n{\n    return 1;\n}\n";
    assert_eq!(format_text(text).unwrap(), text);
}
