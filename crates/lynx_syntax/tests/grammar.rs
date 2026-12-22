//! The VS Code grammar (`editors/vscode`, T22.1) highlights every keyword the lexer knows.

use lynx_syntax::Keyword;

#[test]
fn the_vscode_grammar_names_every_keyword() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../editors/vscode/syntaxes/lynx.tmLanguage.json"
    );
    let grammar = std::fs::read_to_string(path).unwrap();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let missing: Vec<&str> = Keyword::ALL
        .iter()
        .map(|keyword| keyword.as_str())
        .filter(|keyword| {
            !grammar.match_indices(keyword).any(|(at, _)| {
                let before = grammar[..at].chars().next_back().is_none_or(|c| !word(c));
                let after = grammar[at + keyword.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !word(c));
                before && after
            })
        })
        .collect();
    assert!(
        missing.is_empty(),
        "keywords missing from the grammar: {missing:?}"
    );
}
