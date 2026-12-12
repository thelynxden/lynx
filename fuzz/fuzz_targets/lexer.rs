//! The lexer must never panic, and its spans must stay inside the file and in order.
#![no_main]

use libfuzzer_sys::fuzz_target;
use lynx_diagnostics::SourceMap;

fuzz_target!(|data: &[u8]| {
    let mut sources = SourceMap::new();
    let Ok(file) = lynx_syntax::add_source(&mut sources, "fuzz.lynx", data.to_vec()) else {
        return;
    };
    let text = sources.file(file).text();
    let lexed = lynx_syntax::lex(file, text);
    let mut previous_end = 0;
    for token in &lexed.tokens {
        assert!(token.span.start >= previous_end);
        assert!(token.span.end as usize <= text.len());
        previous_end = token.span.end;
    }
    assert_eq!(lexed.tokens.last().map(|t| t.kind), Some(lynx_syntax::TokenKind::Eof));
});
