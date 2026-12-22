//! `lynxc fmt` (T22.2): formats a file in the house style, keeping its comments.
//!
//! The result is checked before it is returned: it must parse to the same program, with
//! the same comments in the same order. When it does not, the file is left alone, so the
//! formatter never changes what a program means or loses a comment.

use lynx_diagnostics::{Diagnostic, FileId, Span};

use crate::printer::format_module;
use crate::{PrintMode, lex, parse, print_module};

#[derive(Debug)]
pub enum FormatError {
    /// The file has syntax errors; it is formatted only once it parses.
    Syntax(Vec<Diagnostic>),
    /// The formatted text would differ in meaning or comments (a formatter bug); says how.
    Unsafe(String),
}

/// Formats `text`, the contents of `file`. Line endings stay as they were (`\r\n` when the
/// file's first line ends with one).
pub fn format(file: FileId, text: &str) -> Result<String, FormatError> {
    let parsed = parse(file, text);
    if parsed.has_errors() {
        return Err(FormatError::Syntax(parsed.diagnostics));
    }
    let comments = lex(file, text).comments;
    let formatted = format_module(&parsed.module, text, &comments);

    let reparsed = parse(file, &formatted);
    if reparsed.has_errors()
        || print_module(&reparsed.module, PrintMode::Parenthesized)
            != print_module(&parsed.module, PrintMode::Parenthesized)
    {
        return Err(FormatError::Unsafe(
            "the formatted program would differ from the original".to_string(),
        ));
    }
    let before = comment_texts(text, &comments);
    let after = comment_texts(&formatted, &lex(file, &formatted).comments);
    if before != after {
        let lost = before
            .iter()
            .zip(&after)
            .position(|(a, b)| a != b)
            .unwrap_or(before.len().min(after.len()));
        let line = comments
            .get(lost)
            .map(|span| text[..span.start as usize].matches('\n').count() + 1);
        return Err(FormatError::Unsafe(match line {
            Some(line) => format!("the comment on line {line} would be moved or lost"),
            None => "a comment would be moved or lost".to_string(),
        }));
    }

    let crlf = text
        .find('\n')
        .is_some_and(|end| text[..end].ends_with('\r'));
    Ok(if crlf {
        formatted.replace('\n', "\r\n")
    } else {
        formatted
    })
}

/// Comment texts without `\r` and trailing spaces, which the formatter may drop.
fn comment_texts(text: &str, comments: &[Span]) -> Vec<String> {
    comments
        .iter()
        .map(|span| {
            text[span.start as usize..span.end as usize]
                .replace('\r', "")
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}
