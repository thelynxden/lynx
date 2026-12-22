//! Turns source text into tokens (Specification §3, Grammar §2).
//!
//! The lexer never stops at an error: it reports a diagnostic, produces a best-effort
//! token, and carries on, so one run reports every lexical problem in a file.

use lynx_diagnostics::{Diagnostic, FileId, Span, codes};

use crate::token::{FloatSuffix, IntSuffix, Keyword, StringId, Token, TokenKind};

/// The result of lexing one file.
#[derive(Debug, Default)]
pub struct Lexed {
    /// Every token, ending with exactly one [`TokenKind::Eof`].
    pub tokens: Vec<Token>,
    /// Decoded values of string literals, indexed by [`StringId`].
    pub strings: Vec<String>,
    /// Spans of `/** ... */` comments, in source order, for attaching to declarations.
    pub doc_comments: Vec<Span>,
    /// Spans of every comment, documentation comments included, in source order, for the
    /// formatter.
    pub comments: Vec<Span>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Lexed {
    pub fn string(&self, id: StringId) -> &str {
        &self.strings[id.0 as usize]
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }
}

pub fn lex(file: FileId, text: &str) -> Lexed {
    let mut lexer = Lexer {
        file,
        text,
        pos: 0,
        out: Lexed::default(),
        last_unknown: None,
    };
    if text.starts_with('\u{FEFF}') {
        lexer.pos = '\u{FEFF}'.len_utf8();
    }
    lexer.run();
    lexer.out
}

struct Lexer<'a> {
    file: FileId,
    text: &'a str,
    pos: usize,
    out: Lexed,
    /// Index of the diagnostic for the previous unknown character, so that a run of
    /// unknown characters produces one diagnostic instead of one per character.
    last_unknown: Option<usize>,
}

impl Lexer<'_> {
    fn run(&mut self) {
        loop {
            self.skip_trivia();
            let start = self.pos;
            let Some(c) = self.peek() else {
                self.push(TokenKind::Eof, start);
                return;
            };
            match c {
                'a'..='z' | 'A'..='Z' | '_' => self.ident(start),
                '0'..='9' => self.number(start),
                '"' => self.string(start),
                '\'' => self.character(start),
                _ => {
                    if let Some(kind) = self.punctuation() {
                        self.push(kind, start);
                    } else {
                        self.bump();
                        self.unknown(start);
                        continue;
                    }
                }
            }
            self.last_unknown = None;
        }
    }

    // ----- helpers -------------------------------------------------------------

    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn peek_nth(&self, n: usize) -> Option<char> {
        self.text[self.pos..].chars().nth(n)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn eat_while(&mut self, predicate: impl Fn(char) -> bool) -> &str {
        let start = self.pos;
        while self.peek().is_some_and(&predicate) {
            self.bump();
        }
        &self.text[start..self.pos]
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start as u32, end as u32)
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        let span = self.span(start, self.pos);
        self.out.tokens.push(Token { kind, span });
    }

    fn error(&mut self, diagnostic: Diagnostic) {
        self.out.diagnostics.push(diagnostic);
    }

    // ----- trivia --------------------------------------------------------------

    fn skip_trivia(&mut self) {
        loop {
            match (self.peek(), self.peek_nth(1)) {
                (Some(' ' | '\t' | '\n' | '\r' | '\u{0C}'), _) => {
                    self.bump();
                }
                (Some('/'), Some('/')) => {
                    let start = self.pos;
                    self.eat_while(|c| c != '\n');
                    let span = self.span(start, self.pos);
                    self.out.comments.push(span);
                }
                (Some('/'), Some('*')) => self.block_comment(),
                _ => return,
            }
        }
    }

    fn block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        // `/**/` is an empty ordinary comment, not a documentation comment.
        let is_doc = self.peek() == Some('*') && self.peek_nth(1) != Some('/');
        match self.text[self.pos..].find("*/") {
            Some(offset) => {
                self.pos += offset + 2;
                let span = self.span(start, self.pos);
                self.out.comments.push(span);
                if is_doc {
                    self.out.doc_comments.push(span);
                }
            }
            None => {
                self.pos = self.text.len();
                let span = self.span(start, start + 2);
                self.error(
                    Diagnostic::error("unterminated block comment")
                        .with_code(codes::E0009)
                        .with_primary(span, "this comment is never closed with `*/`")
                        .with_note("block comments do not nest"),
                );
            }
        }
    }

    fn unknown(&mut self, start: usize) {
        if let Some(index) = self.last_unknown {
            let diagnostic = &mut self.out.diagnostics[index];
            if let Some(label) = diagnostic.labels.first_mut() {
                if label.span.end as usize == start {
                    label.span.end = self.pos as u32;
                    diagnostic.message = "unknown characters".to_string();
                    return;
                }
            }
        }
        let span = self.span(start, self.pos);
        let c = &self.text[start..self.pos];
        self.last_unknown = Some(self.out.diagnostics.len());
        self.error(
            Diagnostic::error("unknown character")
                .with_code(codes::E0002)
                .with_primary(span, format!("`{}` is not valid here", c.escape_debug())),
        );
    }

    // ----- identifiers and keywords --------------------------------------------

    fn ident(&mut self, start: usize) {
        let text = self.eat_while(|c| c.is_ascii_alphanumeric() || c == '_');
        let kind = Keyword::from_ident(text).map_or(TokenKind::Ident, TokenKind::Keyword);
        self.push(kind, start);
    }

    // ----- numbers -------------------------------------------------------------

    fn number(&mut self, start: usize) {
        let radix = match (self.peek(), self.peek_nth(1)) {
            (Some('0'), Some('x' | 'X')) => 16,
            (Some('0'), Some('b' | 'B')) => 2,
            _ => 10,
        };
        if radix != 10 {
            self.pos += 2;
        }

        let digits_start = self.pos;
        let digits = match radix {
            16 => self.eat_while(|c| c.is_ascii_hexdigit() || c == '_'),
            _ => self.eat_while(|c| c.is_ascii_digit() || c == '_'),
        }
        .to_string();

        let mut is_float = false;
        if radix == 10 {
            // `1.5` is a float; `1.toString()` is an integer followed by `.`.
            if self.peek() == Some('.') && self.peek_nth(1).is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
                let fraction_start = self.pos;
                let fraction = self
                    .eat_while(|c| c.is_ascii_digit() || c == '_')
                    .to_string();
                self.check_digit_group(&fraction, fraction_start);
                is_float = true;
            }
            if self.at_exponent() {
                self.bump();
                if matches!(self.peek(), Some('+' | '-')) {
                    self.bump();
                }
                let exponent_start = self.pos;
                let exponent = self
                    .eat_while(|c| c.is_ascii_digit() || c == '_')
                    .to_string();
                self.check_digit_group(&exponent, exponent_start);
                is_float = true;
            }
        }

        let suffix_start = self.pos;
        let suffix = self
            .eat_while(|c| c.is_ascii_alphanumeric() || c == '_')
            .to_string();

        if digits.is_empty() {
            let span = self.span(start, self.pos);
            let base = if radix == 16 { "hexadecimal" } else { "binary" };
            self.error(
                Diagnostic::error(format!("{base} literal has no digits"))
                    .with_code(codes::E0004)
                    .with_primary(span, "expected digits after the prefix"),
            );
            // Whatever followed the prefix (`0xGG`) is covered by this error; no suffix error.
            self.push(
                TokenKind::Int {
                    value: 0,
                    suffix: IntSuffix::None,
                },
                start,
            );
            return;
        }
        self.check_digit_group(&digits, digits_start);

        if is_float {
            let suffix = match suffix.as_str() {
                "" => FloatSuffix::None,
                "f" => FloatSuffix::Float,
                _ => {
                    self.invalid_suffix(&suffix, suffix_start, "`f`");
                    FloatSuffix::None
                }
            };
            self.push(TokenKind::Float { suffix }, start);
            return;
        }

        let int_suffix = match suffix.as_str() {
            "" => IntSuffix::None,
            "L" => IntSuffix::Long,
            "u" => IntSuffix::Unsigned,
            "uL" => IntSuffix::UnsignedLong,
            "f" if radix == 10 => {
                let span = self.span(suffix_start, self.pos);
                self.error(
                    Diagnostic::error("invalid suffix `f` on an integer literal")
                        .with_code(codes::E0004)
                        .with_primary(span, "integer literals cannot be `float`")
                        .with_help(format!("write `{digits}.0f` for a float")),
                );
                IntSuffix::None
            }
            _ => {
                self.invalid_suffix(&suffix, suffix_start, "`L`, `u`, or `uL`");
                IntSuffix::None
            }
        };

        let value = self.integer_value(&digits, radix, start, digits_start);
        self.push(
            TokenKind::Int {
                value,
                suffix: int_suffix,
            },
            start,
        );
    }

    fn at_exponent(&self) -> bool {
        matches!(self.peek(), Some('e' | 'E'))
            && match self.peek_nth(1) {
                Some('+' | '-') => self.peek_nth(2).is_some_and(|c| c.is_ascii_digit()),
                Some(c) => c.is_ascii_digit(),
                None => false,
            }
    }

    /// Digits may contain `_` separators, but not at the start or end of a group.
    fn check_digit_group(&mut self, digits: &str, start: usize) {
        let span = self.span(start, start + digits.len());
        if digits.starts_with('_') {
            self.error(
                Diagnostic::error("number cannot start with `_`")
                    .with_code(codes::E0004)
                    .with_primary(span, "`_` must come between digits"),
            );
        } else if digits.ends_with('_') {
            self.error(
                Diagnostic::error("number cannot end with `_`")
                    .with_code(codes::E0004)
                    .with_primary(span, "`_` must come between digits"),
            );
        }
    }

    fn integer_value(
        &mut self,
        digits: &str,
        radix: u32,
        start: usize,
        digits_start: usize,
    ) -> u64 {
        let cleaned: String = digits.chars().filter(|&c| c != '_').collect();
        if cleaned.is_empty() {
            return 0;
        }
        if radix == 2 {
            if let Some(offset) = digits.find(|c: char| c != '0' && c != '1' && c != '_') {
                let position = digits_start + offset;
                let bad = &digits[offset..offset + 1];
                let span = self.span(position, position + 1);
                self.error(
                    Diagnostic::error(format!("invalid digit `{bad}` in a binary literal"))
                        .with_code(codes::E0004)
                        .with_primary(span, "binary literals use only 0 and 1"),
                );
                return 0;
            }
        }
        u64::from_str_radix(&cleaned, radix).unwrap_or_else(|_| {
            let span = self.span(start, self.pos);
            self.error(
                Diagnostic::error("integer literal is too large")
                    .with_code(codes::E0003)
                    .with_primary(
                        span,
                        "the largest integer literal is 18446744073709551615 (ulong)",
                    ),
            );
            0
        })
    }

    fn invalid_suffix(&mut self, suffix: &str, start: usize, valid: &str) {
        let span = self.span(start, start + suffix.len());
        self.error(
            Diagnostic::error(format!("invalid suffix `{suffix}` on a number literal"))
                .with_code(codes::E0004)
                .with_primary(span, format!("valid suffixes here: {valid}")),
        );
    }

    // ----- strings and characters ----------------------------------------------

    fn string(&mut self, start: usize) {
        self.bump(); // opening quote
        let mut value = String::new();
        loop {
            match self.peek() {
                None | Some('\n' | '\r') => {
                    let span = self.span(start, self.pos);
                    self.error(
                        Diagnostic::error("unterminated string literal")
                            .with_code(codes::E0005)
                            .with_primary(span, "missing closing `\"`")
                            .with_note("string literals cannot span lines"),
                    );
                    break;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    if let Some(c) = self.escape() {
                        value.push(c);
                    }
                }
                Some(c) => {
                    self.bump();
                    value.push(c);
                }
            }
        }
        let id = StringId(self.out.strings.len() as u32);
        self.out.strings.push(value);
        self.push(TokenKind::Str(id), start);
    }

    fn character(&mut self, start: usize) {
        self.bump(); // opening quote
        let mut value = String::new();
        let mut terminated = false;
        loop {
            match self.peek() {
                None | Some('\n' | '\r') => break,
                Some('\'') => {
                    self.bump();
                    terminated = true;
                    break;
                }
                Some('\\') => {
                    if let Some(c) = self.escape() {
                        value.push(c);
                    }
                }
                Some(c) => {
                    self.bump();
                    value.push(c);
                }
            }
        }

        let span = self.span(start, self.pos);
        let mut chars = value.chars();
        let first = chars.next();
        if !terminated {
            self.error(
                Diagnostic::error("unterminated character literal")
                    .with_code(codes::E0006)
                    .with_primary(span, "missing closing `'`"),
            );
        } else if first.is_none() {
            self.error(
                Diagnostic::error("empty character literal")
                    .with_code(codes::E0008)
                    .with_primary(span, "a character literal holds exactly one character"),
            );
        } else if chars.next().is_some() {
            self.error(
                Diagnostic::error("character literal contains more than one character")
                    .with_code(codes::E0008)
                    .with_primary(span, "a character literal holds exactly one character")
                    .with_help(format!(
                        "use double quotes for a string: \"{}\"",
                        value.escape_debug()
                    )),
            );
        }
        self.push(TokenKind::Char(first.unwrap_or('\0')), start);
    }

    /// Reads an escape sequence starting at `\`. Returns `None` after reporting an error.
    fn escape(&mut self) -> Option<char> {
        let start = self.pos;
        self.bump(); // backslash
        let c = match self.peek() {
            // End of line or file: the enclosing literal reports it as unterminated.
            None | Some('\n' | '\r') => return None,
            Some(c) => c,
        };
        self.bump();
        let simple = match c {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            '0' => Some('\0'),
            '\\' => Some('\\'),
            '\'' => Some('\''),
            '"' => Some('"'),
            'u' => return self.unicode_escape(start),
            _ => None,
        };
        if simple.is_none() {
            let span = self.span(start, self.pos);
            self.error(
                Diagnostic::error(format!("unknown escape sequence `\\{}`", c.escape_debug()))
                    .with_code(codes::E0007)
                    .with_primary(span, "not a valid escape")
                    .with_help("valid escapes: \\n \\r \\t \\0 \\\\ \\' \\\" \\u{...}"),
            );
        }
        simple
    }

    /// `\u{XXXX}` with 1 to 6 hex digits naming a Unicode scalar value.
    fn unicode_escape(&mut self, start: usize) -> Option<char> {
        let problem = if !self.eat('{') {
            Some("expected `{` after `\\u`, as in `\\u{1F600}`".to_string())
        } else {
            let digits = self.eat_while(|c| c.is_ascii_hexdigit()).to_string();
            if !self.eat('}') {
                Some("expected `}` to close the Unicode escape".to_string())
            } else if digits.is_empty() || digits.len() > 6 {
                Some("a Unicode escape needs 1 to 6 hex digits".to_string())
            } else {
                let value = u32::from_str_radix(&digits, 16).expect("validated hex digits");
                match char::from_u32(value) {
                    Some(c) => return Some(c),
                    None => Some(format!(
                        "`{digits}` is not a Unicode scalar value (surrogates and values above 10FFFF are not allowed)"
                    )),
                }
            }
        };
        let span = self.span(start, self.pos);
        self.error(
            Diagnostic::error("invalid Unicode escape")
                .with_code(codes::E0007)
                .with_primary(span, problem.unwrap_or_default()),
        );
        None
    }

    // ----- punctuation ---------------------------------------------------------

    fn punctuation(&mut self) -> Option<TokenKind> {
        use TokenKind::*;
        let c = self.peek()?;
        let kind = match c {
            '(' => LParen,
            ')' => RParen,
            '{' => LBrace,
            '}' => RBrace,
            '[' => LBracket,
            ']' => RBracket,
            ';' => Semi,
            ',' => Comma,
            '.' => Dot,
            ':' => Colon,
            '@' => At,
            '~' => Tilde,
            '>' => Gt,
            '+' | '-' | '*' | '/' | '%' | '=' | '!' | '<' | '&' | '|' | '^' | '?' => {
                self.bump();
                return Some(self.operator(c));
            }
            _ => return None,
        };
        self.bump();
        Some(kind)
    }

    /// Longest match for operators that can be followed by more operator characters.
    fn operator(&mut self, first: char) -> TokenKind {
        use TokenKind::*;
        match first {
            '+' if self.eat('+') => PlusPlus,
            '+' if self.eat('=') => PlusEq,
            '+' => Plus,
            '-' if self.eat('-') => MinusMinus,
            '-' if self.eat('=') => MinusEq,
            '-' if self.eat('>') => Arrow,
            '-' => Minus,
            '*' if self.eat('=') => StarEq,
            '*' => Star,
            '/' if self.eat('=') => SlashEq,
            '/' => Slash,
            '%' if self.eat('=') => PercentEq,
            '%' => Percent,
            '=' if self.eat('=') => EqEq,
            '=' => Eq,
            '!' if self.eat('=') => BangEq,
            '!' if self.eat('!') => BangBang,
            '!' => Bang,
            '<' if self.eat('<') => {
                if self.eat('=') {
                    ShlEq
                } else {
                    Shl
                }
            }
            '<' if self.eat('=') => LtEq,
            '<' => Lt,
            '&' if self.eat('&') => AmpAmp,
            '&' if self.eat('=') => AmpEq,
            '&' => Amp,
            '|' if self.eat('|') => PipePipe,
            '|' if self.eat('=') => PipeEq,
            '|' => Pipe,
            '^' if self.eat('=') => CaretEq,
            '^' => Caret,
            '?' if self.eat('.') => QuestionDot,
            '?' if self.eat('?') => {
                if self.eat('=') {
                    QuestionQuestionEq
                } else {
                    QuestionQuestion
                }
            }
            '?' => Question,
            _ => unreachable!("operator() is only called for operator characters"),
        }
    }
}
