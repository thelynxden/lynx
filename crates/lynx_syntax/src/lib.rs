//! Lynx tokens, lexer, parser, and AST.
//!
//! - [`lex`] turns source text into [`Token`]s.
//! - [`parse`] lexes and parses a file into an [`ast::Module`].
//! - [`print_module`] turns a module back into source.
//! - [`format`] formats a file, keeping its comments, for `lynxc fmt`.

pub mod ast;
pub mod doc;
mod dump;
mod format;
mod lexer;
mod parser;
mod printer;
mod reference;
mod token;

use std::fmt::Write as _;

use lynx_diagnostics::{Diagnostic, FileId, SourceMap, Span, codes};

pub use dump::{dump_syntax, quote};
pub use format::{FormatError, format};
pub use lexer::{Lexed, lex};
pub use parser::{MAX_NESTING, Parsed, ProgramBuilder, parse, parse_with};
pub use printer::{PrintMode, print_member_signature, print_module, print_signature};
pub use reference::{REFERENCE_SUFFIX, Reference, library_page, reference};
pub use token::{FloatSuffix, IntSuffix, Keyword, StringId, Token, TokenKind};

/// Adds a file's bytes to the source map, checking that they are UTF-8.
///
/// Invalid UTF-8 is reported at the first bad byte. The file is still added, with the bad
/// bytes replaced by U+FFFD, so the diagnostic can show the surrounding source.
pub fn add_source(
    sources: &mut SourceMap,
    name: impl Into<String>,
    bytes: Vec<u8>,
) -> Result<FileId, Box<Diagnostic>> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(sources.add(name, text)),
        Err(error) => {
            // Everything before the first bad byte is unchanged by the replacement.
            let offset = error.utf8_error().valid_up_to() as u32;
            let text = String::from_utf8_lossy(error.as_bytes()).into_owned();
            let file = sources.add(name, text);
            let replacement = '\u{FFFD}'.len_utf8() as u32;
            let diagnostic = Diagnostic::error("source file is not valid UTF-8")
                .with_code(codes::E0001)
                .with_primary(
                    Span::new(file, offset, offset + replacement),
                    "invalid byte here",
                )
                .with_help("save the file with UTF-8 encoding");
            Err(Box::new(diagnostic))
        }
    }
}

/// One line per token, `line:column kind text`, for `lynxc lex` and snapshot tests.
pub fn dump_tokens(lexed: &Lexed, sources: &SourceMap) -> String {
    let mut out = String::new();
    for token in &lexed.tokens {
        let file = sources.file(token.span.file);
        let position = file.line_col(token.span.start);
        let kind = match token.kind {
            TokenKind::Str(id) => format!("Str({:?})", lexed.string(id)),
            other => format!("{other:?}"),
        };
        writeln!(out, "{position} {kind} {:?}", file.slice(token.span)).unwrap();
    }
    out
}
