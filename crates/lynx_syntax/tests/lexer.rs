use lynx_diagnostics::{SourceMap, render_human};
use lynx_syntax::{
    FloatSuffix, IntSuffix, Keyword, Lexed, TokenKind, add_source, dump_tokens, lex,
};

fn lex_str(text: &str) -> (SourceMap, Lexed) {
    let mut sources = SourceMap::new();
    let file = sources.add("test.lynx", text);
    let lexed = lex(file, text);
    (sources, lexed)
}

/// Token kinds without the final Eof.
fn kinds(text: &str) -> Vec<TokenKind> {
    let (_, lexed) = lex_str(text);
    assert_eq!(lexed.tokens.last().map(|t| t.kind), Some(TokenKind::Eof));
    lexed.tokens[..lexed.tokens.len() - 1]
        .iter()
        .map(|t| t.kind)
        .collect()
}

fn kinds_ok(text: &str) -> Vec<TokenKind> {
    let (_, lexed) = lex_str(text);
    assert!(
        lexed.diagnostics.is_empty(),
        "unexpected diagnostics for {text:?}: {:?}",
        lexed.diagnostics
    );
    kinds(text)
}

/// (code, message) of every diagnostic.
fn errors(text: &str) -> Vec<(String, String)> {
    let (_, lexed) = lex_str(text);
    lexed
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.code.map(|c| c.code.to_string()).unwrap_or_default(),
                d.message.clone(),
            )
        })
        .collect()
}

fn int(value: u64, suffix: IntSuffix) -> TokenKind {
    TokenKind::Int { value, suffix }
}

// ----- T1.1 tokens -----------------------------------------------------------

#[test]
fn every_token_kind() {
    let text = "\
abstract annotation as async await boolean break byte case catch character class
continue default do double else enum export extends false final finally float for
if implements import integer interface is isize long native new null private
protected public return short static string struct super switch this throw true
try ubyte uinteger ulong ushort usize var void while from _name camelCase2
( ) { } [ ] ; , . : ? @ ~
+ - * / % ++ -- += -= *= /= %=
= == ! != !! < <= << <<= >
& && &= | || |= ^ ^=
-> ?. ?? ??=
42 3.5 'x' \"s\"
";
    let (sources, lexed) = lex_str(text);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    insta::assert_snapshot!(dump_tokens(&lexed, &sources));
}

#[test]
fn every_keyword_round_trips() {
    for &keyword in Keyword::ALL {
        assert_eq!(kinds_ok(keyword.as_str()), [TokenKind::Keyword(keyword)]);
    }
    assert_eq!(Keyword::ALL.len(), 58); // Specification §3.4
}

#[test]
fn from_is_contextual() {
    assert_eq!(kinds_ok("from"), [TokenKind::Ident]);
}

#[test]
fn identifiers_are_case_sensitive_and_keywords_are_lowercase() {
    assert_eq!(
        kinds_ok("Void VOID void"),
        [
            TokenKind::Ident,
            TokenKind::Ident,
            TokenKind::Keyword(Keyword::Void)
        ]
    );
}

#[test]
fn longest_match_for_operators() {
    use TokenKind::*;
    assert_eq!(
        kinds_ok("x-->0"),
        [Ident, MinusMinus, Gt, int(0, IntSuffix::None)]
    );
    assert_eq!(kinds_ok("a!=b"), [Ident, BangEq, Ident]);
    assert_eq!(kinds_ok("a!!.b"), [Ident, BangBang, Dot, Ident]);
    assert_eq!(kinds_ok("a??=b"), [Ident, QuestionQuestionEq, Ident]);
    assert_eq!(kinds_ok("a?.b"), [Ident, QuestionDot, Ident]);
    assert_eq!(kinds_ok("x<<=1"), [Ident, ShlEq, int(1, IntSuffix::None)]);
}

// ----- T1.6 `>` is always a single token --------------------------------------

#[test]
fn greater_than_is_never_combined() {
    use TokenKind::*;
    let (_, lexed) = lex_str("List<List<integer>> a >> b >= c >>= d");
    let k: Vec<TokenKind> = lexed.tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        k,
        [
            Ident,
            Lt,
            Ident,
            Lt,
            Keyword(lynx_syntax::Keyword::Integer),
            Gt,
            Gt,
            Ident,
            Gt,
            Gt,
            Ident,
            Gt,
            Eq,
            Ident,
            Gt,
            Gt,
            Eq,
            Ident,
            Eof
        ]
    );
    // The parser recombines adjacent tokens: `>>` in `List<List<integer>>`, and `>>`, `>=`, `>>=`.
    let t = &lexed.tokens;
    assert!(t[5].is_joined_to(&t[6]), "`>>` closing two lists");
    assert!(t[8].is_joined_to(&t[9]), "`>>` shift");
    assert!(t[11].is_joined_to(&t[12]), "`>=`");
    assert!(
        t[14].is_joined_to(&t[15]) && t[15].is_joined_to(&t[16]),
        "`>>=`"
    );
}

#[test]
fn spaced_greater_than_signs_are_not_joined() {
    let (_, lexed) = lex_str("a > > b");
    assert!(!lexed.tokens[1].is_joined_to(&lexed.tokens[2]));
}

// ----- T1.2 integers ---------------------------------------------------------

#[test]
fn integer_literals() {
    assert_eq!(
        kinds_ok("0 42 1_000_000"),
        [
            int(0, IntSuffix::None),
            int(42, IntSuffix::None),
            int(1_000_000, IntSuffix::None)
        ]
    );
    assert_eq!(
        kinds_ok("0xFF 0Xff 0xDEAD_BEEF"),
        [
            int(255, IntSuffix::None),
            int(255, IntSuffix::None),
            int(0xDEAD_BEEF, IntSuffix::None)
        ]
    );
    assert_eq!(
        kinds_ok("0b1010 0B1_0"),
        [int(10, IntSuffix::None), int(2, IntSuffix::None)]
    );
    assert_eq!(
        kinds_ok("42L 42u 42uL 0xFFuL"),
        [
            int(42, IntSuffix::Long),
            int(42, IntSuffix::Unsigned),
            int(42, IntSuffix::UnsignedLong),
            int(255, IntSuffix::UnsignedLong)
        ]
    );
    assert_eq!(
        kinds_ok("18446744073709551615"),
        [int(u64::MAX, IntSuffix::None)]
    );
}

#[test]
fn integer_followed_by_member_access_is_not_a_float() {
    use TokenKind::*;
    assert_eq!(
        kinds_ok("1.toString()"),
        [int(1, IntSuffix::None), Dot, Ident, LParen, RParen]
    );
}

#[test]
fn integer_errors() {
    assert_eq!(
        errors("18446744073709551616"),
        [("E0003".into(), "integer literal is too large".into())]
    );
    assert_eq!(
        errors("0x"),
        [("E0004".into(), "hexadecimal literal has no digits".into())]
    );
    assert_eq!(
        errors("0b"),
        [("E0004".into(), "binary literal has no digits".into())]
    );
    assert_eq!(
        errors("0b102"),
        [(
            "E0004".into(),
            "invalid digit `2` in a binary literal".into()
        )]
    );
    assert_eq!(
        errors("1_"),
        [("E0004".into(), "number cannot end with `_`".into())]
    );
    assert_eq!(
        errors("0x_1"),
        [("E0004".into(), "number cannot start with `_`".into())]
    );
    assert_eq!(
        errors("42ul"),
        [(
            "E0004".into(),
            "invalid suffix `ul` on a number literal".into()
        )]
    );
    assert_eq!(
        errors("1f"),
        [(
            "E0004".into(),
            "invalid suffix `f` on an integer literal".into()
        )]
    );
    assert_eq!(
        errors("0xGG"),
        [("E0004".into(), "hexadecimal literal has no digits".into())]
    );
}

// ----- T1.3 floats -----------------------------------------------------------

#[test]
fn float_literals() {
    let none = TokenKind::Float {
        suffix: FloatSuffix::None,
    };
    let float = TokenKind::Float {
        suffix: FloatSuffix::Float,
    };
    assert_eq!(
        kinds_ok("1.0 2.5e-3 1e10 1E+2 1_000.000_1"),
        [none, none, none, none, none]
    );
    assert_eq!(kinds_ok("1.0f 2e3f"), [float, float]);
}

#[test]
fn float_errors() {
    assert_eq!(
        errors("1.5L"),
        [(
            "E0004".into(),
            "invalid suffix `L` on a number literal".into()
        )]
    );
    assert_eq!(
        errors("1.5_"),
        [("E0004".into(), "number cannot end with `_`".into())]
    );
    // `1e` has no exponent digits, so `e` is read as an invalid suffix.
    assert_eq!(
        errors("1e"),
        [(
            "E0004".into(),
            "invalid suffix `e` on a number literal".into()
        )]
    );
}

// ----- T1.4 characters and strings ---------------------------------------------

#[test]
fn character_literals_and_escapes() {
    use TokenKind::Char;
    assert_eq!(
        kinds_ok(r"'A' '\n' '\r' '\t' '\0' '\\' '\'' '\u{1F600}' 'é'"),
        [
            Char('A'),
            Char('\n'),
            Char('\r'),
            Char('\t'),
            Char('\0'),
            Char('\\'),
            Char('\''),
            Char('😀'),
            Char('é')
        ]
    );
}

#[test]
fn string_literals_are_decoded() {
    let (_, lexed) = lex_str(r#""Hello, Lynx!\n" "tab\tquote\"" "\u{48}\u{1F600}" "" "é""#);
    assert!(lexed.diagnostics.is_empty());
    assert_eq!(
        lexed.strings,
        ["Hello, Lynx!\n", "tab\tquote\"", "H😀", "", "é"]
    );
}

#[test]
fn character_and_string_errors() {
    assert_eq!(
        errors("\"abc"),
        [("E0005".into(), "unterminated string literal".into())]
    );
    assert_eq!(
        errors("\"abc\nx\""),
        [
            ("E0005".into(), "unterminated string literal".into()),
            ("E0005".into(), "unterminated string literal".into()),
        ]
    );
    assert_eq!(
        errors("'a"),
        [("E0006".into(), "unterminated character literal".into())]
    );
    assert_eq!(
        errors("''"),
        [("E0008".into(), "empty character literal".into())]
    );
    assert_eq!(
        errors("'ab'"),
        [(
            "E0008".into(),
            "character literal contains more than one character".into()
        )]
    );
    assert_eq!(
        errors(r#""\q""#),
        [("E0007".into(), "unknown escape sequence `\\q`".into())]
    );
    assert_eq!(
        errors(r#""\u{D800}""#),
        [("E0007".into(), "invalid Unicode escape".into())]
    );
    assert_eq!(
        errors(r#""\u{110000}""#),
        [("E0007".into(), "invalid Unicode escape".into())]
    );
    assert_eq!(
        errors(r#""\u{}""#),
        [("E0007".into(), "invalid Unicode escape".into())]
    );
    assert_eq!(
        errors(r#""\u{1234567}""#),
        [("E0007".into(), "invalid Unicode escape".into())]
    );
    assert_eq!(
        errors(r#""\u41""#),
        [("E0007".into(), "invalid Unicode escape".into())]
    );
}

// ----- T1.5 comments ---------------------------------------------------------

#[test]
fn comments_are_skipped_and_doc_comments_recorded() {
    let text = "// line\n/* block */ a /** doc */ b /**/ c /*** stars ***/ d";
    let (sources, lexed) = lex_str(text);
    assert!(lexed.diagnostics.is_empty());
    let idents = lexed
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Ident)
        .count();
    assert_eq!(idents, 4);
    let docs: Vec<&str> = lexed
        .doc_comments
        .iter()
        .map(|span| sources.file(span.file).slice(*span))
        .collect();
    assert_eq!(docs, ["/** doc */", "/*** stars ***/"]);
}

#[test]
fn block_comments_do_not_nest() {
    use TokenKind::*;
    // The comment ends at the first `*/`, so `still */` is code.
    assert_eq!(kinds("/* outer /* inner */ still */"), [Ident, Star, Slash]);
}

#[test]
fn unterminated_block_comment() {
    assert_eq!(
        errors("a /* never closed"),
        [("E0009".into(), "unterminated block comment".into())]
    );
}

// ----- T1.7 recovery -----------------------------------------------------------

#[test]
fn separate_unknown_characters_each_report_one_error() {
    let found = errors("a # b $ c `");
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|(code, _)| code == "E0002"));
    assert_eq!(
        kinds("a # b $ c `"),
        [TokenKind::Ident, TokenKind::Ident, TokenKind::Ident]
    );
}

#[test]
fn a_run_of_unknown_characters_reports_one_error() {
    assert_eq!(
        errors("a ### b"),
        [("E0002".into(), "unknown characters".into())]
    );
}

#[test]
fn errors_render_with_source_snippets() {
    let text = "void main()\n{\n    integer x = 0b102 # 1;\n    string s = \"unterminated;\n}\n";
    let (sources, lexed) = lex_str(text);
    let rendered: Vec<String> = lexed
        .diagnostics
        .iter()
        .map(|d| render_human(d, &sources, false))
        .collect();
    insta::assert_snapshot!(rendered.join("\n"));
}

// ----- T1.8 encodings ----------------------------------------------------------

#[test]
fn byte_order_mark_is_skipped() {
    let (_, lexed) = lex_str("\u{FEFF}void");
    assert!(lexed.diagnostics.is_empty());
    assert_eq!(lexed.tokens[0].kind, TokenKind::Keyword(Keyword::Void));
    assert_eq!(lexed.tokens[0].span.start, 3);
}

#[test]
fn crlf_line_endings() {
    let (sources, lexed) = lex_str("void\r\nmain\r\n");
    assert!(lexed.diagnostics.is_empty());
    let main = lexed.tokens[1];
    assert_eq!(
        sources.file(main.span.file).line_col(main.span.start).line,
        2
    );
}

#[test]
fn invalid_utf8_is_reported_at_the_first_bad_byte() {
    let mut sources = SourceMap::new();
    let diagnostic = add_source(&mut sources, "bad.lynx", b"void main\xff()".to_vec()).unwrap_err();
    assert_eq!(diagnostic.code.unwrap().code, "E0001");
    assert_eq!(diagnostic.primary_span().unwrap().start, 9);
    // The bad byte became U+FFFD (3 bytes); the label covers all of it, so rendering works.
    assert_eq!(diagnostic.primary_span().unwrap().end, 12);
    let rendered = lynx_diagnostics::render_human(&diagnostic, &sources, false);
    assert!(rendered.contains("invalid byte here"), "{rendered}");

    let ok = add_source(&mut sources, "good.lynx", b"void".to_vec());
    assert!(ok.is_ok());
}

// ----- T1.9 robustness (portable stand-in for the nightly fuzz target) ---------

#[test]
fn never_panics_on_random_input() {
    const PIECES: &[&str] = &[
        "a", "Z_9", "void", " ", "\n", "\r\n", "\t", "0", "9", "0x", "0b", "_", ".", "e", "E", "+",
        "-", "f", "L", "u", "\"", "'", "\\", "\\u{", "}", "{", "/", "*", "/*", "*/", "//", "/**",
        "<", ">", "=", "!", "?", "&", "|", "^", "#", "é", "😀", "\u{FEFF}", "\0",
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..20_000 {
        let length = (next() % 24) as usize;
        let text: String = (0..length)
            .map(|_| PIECES[(next() % PIECES.len() as u64) as usize])
            .collect();
        let (sources, lexed) = lex_str(&text);
        // Spans must stay inside the file, in order, and end with Eof.
        let mut previous_end = 0;
        for token in &lexed.tokens {
            assert!(
                token.span.start >= previous_end && token.span.end as usize <= text.len(),
                "bad span in {text:?}"
            );
            previous_end = token.span.end;
        }
        assert_eq!(lexed.tokens.last().unwrap().kind, TokenKind::Eof);
        for diagnostic in &lexed.diagnostics {
            render_human(diagnostic, &sources, false);
        }
    }
}

// ----- T1.10 every example lexes -----------------------------------------------

#[test]
fn every_docs_example_lexes_without_errors() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
    let mut count = 0;
    for entry in std::fs::read_dir(&examples).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "lynx") {
            let text = std::fs::read_to_string(&path).unwrap();
            let (sources, lexed) = lex_str(&text);
            let rendered: Vec<String> = lexed
                .diagnostics
                .iter()
                .map(|d| render_human(d, &sources, false))
                .collect();
            assert!(
                lexed.diagnostics.is_empty(),
                "{}:\n{}",
                path.display(),
                rendered.join("\n")
            );
            count += 1;
        }
    }
    assert!(count >= 19, "expected the docs examples, found {count}");
}
