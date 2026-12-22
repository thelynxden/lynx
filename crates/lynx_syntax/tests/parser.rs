use std::path::{Path, PathBuf};

use lynx_diagnostics::{SourceMap, render_human};
use lynx_syntax::{MAX_NESTING, Parsed, PrintMode, parse, print_module};

fn fixtures(directory: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(directory);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "lynx"))
        .collect();
    files.sort();
    files
}

fn parse_text(text: &str) -> (SourceMap, Parsed) {
    let mut sources = SourceMap::new();
    let file = sources.add("test.lynx", text);
    let parsed = parse(file, sources.file(file).text());
    (sources, parsed)
}

fn rendered(sources: &SourceMap, parsed: &Parsed) -> String {
    parsed
        .diagnostics
        .iter()
        .map(|d| render_human(d, sources, false))
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_ok(text: &str) -> Parsed {
    let (sources, parsed) = parse_text(text);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        rendered(&sources, &parsed)
    );
    parsed
}

fn dump(text: &str) -> String {
    print_module(&parse_ok(text).module, PrintMode::Parenthesized)
}

/// Every file that must parse cleanly: the fixtures and the docs examples.
fn clean_sources() -> Vec<PathBuf> {
    let mut files = fixtures("tests/parser");
    files.extend(fixtures("../../docs/examples"));
    files
}

// ----- T2.3-T2.9: snapshots of each grammar area -----------------------------------------

#[test]
fn fixture_snapshots() {
    for path in fixtures("tests/parser") {
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        insta::assert_snapshot!(name, dump(&text));
    }
}

// ----- T2.10: printing round-trips ------------------------------------------------------------

#[test]
fn print_then_parse_gives_the_same_tree() {
    for path in clean_sources() {
        let text = std::fs::read_to_string(&path).unwrap();
        let first = parse_ok(&text);
        let printed = print_module(&first.module, PrintMode::Source);
        let (sources, second) = parse_text(&printed);
        assert!(
            second.diagnostics.is_empty(),
            "{}: printed source does not parse:\n{}\n--- printed ---\n{printed}",
            path.display(),
            rendered(&sources, &second)
        );
        assert_eq!(
            print_module(&first.module, PrintMode::Parenthesized),
            print_module(&second.module, PrintMode::Parenthesized),
            "{}: tree changed after printing",
            path.display()
        );
        // Printing is stable: printing the reparsed tree gives the same text.
        assert_eq!(
            printed,
            print_module(&second.module, PrintMode::Source),
            "{}",
            path.display()
        );
    }
}

// ----- T2.11: error recovery --------------------------------------------------------------------

#[test]
fn each_error_fixture_reports_exactly_its_three_errors() {
    for path in fixtures("tests/parser/errors") {
        let text = std::fs::read_to_string(&path).unwrap();
        let mut sources = SourceMap::new();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let file = sources.add(format!("{name}.lynx"), text);
        let parsed = parse(file, sources.file(file).text());
        let output = rendered(&sources, &parsed);
        assert_eq!(
            parsed.diagnostics.len(),
            3,
            "{name}: expected 3 diagnostics, got:\n{output}"
        );
        insta::assert_snapshot!(format!("errors_{name}"), output);
    }
}

#[test]
fn statements_after_an_error_still_parse() {
    let (_, parsed) = parse_text("void main()\n{\n    integer x = ;\n    println(\"after\");\n}\n");
    assert_eq!(parsed.diagnostics.len(), 1);
    let printed = print_module(&parsed.module, PrintMode::Source);
    assert!(printed.contains("println(\"after\");"), "{printed}");
}

#[test]
fn unclosed_block_points_at_the_opening_brace() {
    let (sources, parsed) = parse_text("void main()\n{\n    println(1);\n");
    assert_eq!(parsed.diagnostics.len(), 1);
    let output = rendered(&sources, &parsed);
    assert!(output.contains("to close this"), "{output}");
}

#[test]
fn nested_types_and_local_functions_are_reported_as_unsupported() {
    let (_, parsed) =
        parse_text("class A\n{\n    class B {}\n}\nvoid main()\n{\n    void helper() {}\n}\n");
    let codes: Vec<&str> = parsed
        .diagnostics
        .iter()
        .map(|d| d.code.unwrap().code)
        .collect();
    assert_eq!(codes, ["E0014", "E0014"]);
}

#[test]
fn constructor_with_the_wrong_name_suggests_a_return_type() {
    let (_, parsed) = parse_text("class Player\n{\n    public Plaer(string name) {}\n}\n");
    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].help[0].contains("return type"));
}

#[test]
fn doc_comments_attach_to_the_next_declaration() {
    let text = "/** The entry point. */\nvoid main() {}\n\n/** Not attached */\n\nvoid other() {}\n// line\nvoid third() {}\n";
    let parsed = parse_ok(text);
    let docs: Vec<Option<&str>> = parsed
        .module
        .items
        .iter()
        .map(|item| match item {
            lynx_syntax::ast::Item::Decl {
                decl: lynx_syntax::ast::Decl::Function(f),
                ..
            } => f
                .modifiers
                .doc
                .map(|span| &text[span.start as usize..span.end as usize]),
            _ => None,
        })
        .collect();
    // A doc comment followed by a blank line still documents the next declaration.
    assert_eq!(
        docs,
        [
            Some("/** The entry point. */"),
            Some("/** Not attached */"),
            None
        ]
    );
}

#[test]
fn doc_comments_attach_before_export_annotations_and_enum_constants() {
    let text = "/** Exported. */\nexport void a() {}\n/** Annotated. */\n@Deprecated\nexport void b() {}\n/** Colors. */\nexport enum Color\n{\n    /** First. */\n    RED,\n    GREEN\n}\n";
    let parsed = parse_ok(text);
    let slice = |span: Option<lynx_diagnostics::Span>| {
        span.map(|span| &text[span.start as usize..span.end as usize])
    };
    let docs: Vec<Option<&str>> = parsed
        .module
        .items
        .iter()
        .map(|item| match item {
            lynx_syntax::ast::Item::Decl { decl, .. } => slice(decl.modifiers().doc),
            _ => None,
        })
        .collect();
    assert_eq!(
        docs,
        [
            Some("/** Exported. */"),
            Some("/** Annotated. */"),
            Some("/** Colors. */")
        ]
    );
    let lynx_syntax::ast::Item::Decl {
        decl: lynx_syntax::ast::Decl::Enum(color),
        ..
    } = &parsed.module.items[2]
    else {
        panic!("an enum");
    };
    let constants: Vec<Option<&str>> = color.constant_docs.iter().map(|d| slice(*d)).collect();
    assert_eq!(constants, [Some("/** First. */"), None]);
    assert_eq!(parsed.module.docs.len(), 4);
}

// ----- robustness -----------------------------------------------------------------------------------

#[test]
fn nesting_beyond_the_limit_is_an_error_not_a_crash() {
    let depth = MAX_NESTING as usize + 50;
    let text = format!(
        "void main()\n{{\n    x = {}1{};\n}}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let (_, parsed) = parse_text(&text);
    let codes: Vec<&str> = parsed
        .diagnostics
        .iter()
        .map(|d| d.code.unwrap().code)
        .collect();
    assert_eq!(codes, ["E0013"]);

    let ok = format!(
        "void main()\n{{\n    x = {}1{};\n}}\n",
        "(".repeat(40),
        ")".repeat(40)
    );
    parse_ok(&ok);
}

#[test]
fn long_else_if_chains_do_not_count_as_nesting() {
    let mut text = String::from("void main()\n{\n    if (x == 0) {}\n");
    for i in 1..2_000 {
        text.push_str(&format!("    else if (x == {i}) {{}}\n"));
    }
    text.push_str("    else {}\n}\n");
    let parsed = parse_ok(&text);
    // The printer walks the chain in a loop too.
    let printed = print_module(&parsed.module, PrintMode::Source);
    assert!(printed.contains("else if (x == 1999)"));
}

#[test]
fn never_panics_or_hangs_on_random_token_soup() {
    const PIECES: &[&str] = &[
        "void",
        "main",
        "x",
        "Foo",
        "<",
        ">",
        ">>",
        "(",
        ")",
        "{",
        "}",
        "[",
        "]",
        ";",
        ",",
        ".",
        "?",
        "?.",
        "??",
        "!!",
        "=",
        "==",
        "->",
        ":",
        "+",
        "-",
        "*",
        "1",
        "\"s\"",
        "'c'",
        "class",
        "interface",
        "struct",
        "enum",
        "annotation",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "default",
        "try",
        "catch",
        "finally",
        "return",
        "new",
        "var",
        "final",
        "import",
        "export",
        "from",
        "as",
        "is",
        "@",
        "integer",
        "string",
        "public",
        "static",
        "this",
        "null",
        "true",
        " ",
        "\n",
    ];
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..5_000 {
        let length = (next() % 40) as usize;
        let text: String = (0..length)
            .map(|_| PIECES[(next() % PIECES.len() as u64) as usize])
            .collect::<Vec<_>>()
            .join(" ");
        let (sources, parsed) = parse_text(&text);
        for diagnostic in &parsed.diagnostics {
            render_human(diagnostic, &sources, false);
        }
        print_module(&parsed.module, PrintMode::Source);
    }
}
