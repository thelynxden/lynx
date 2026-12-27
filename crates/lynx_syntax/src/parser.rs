//! Recursive-descent parser (Grammar §3) with the disambiguation rules of Grammar §4.
//!
//! Error handling: the first error inside a statement, member, or top-level item is
//! reported; later errors in the same construct are suppressed (they are usually
//! consequences of the first), and the parser skips ahead to the end of the construct.
//! Every loop makes progress, so the parser always terminates.

use lynx_diagnostics::{Diagnostic, ErrorCode, FileId, Span, codes};

use crate::ast::*;
use crate::lexer::{Lexed, lex};
use crate::token::{Keyword as K, Token, TokenKind as T};

/// Deepest nesting of expressions, statements, and types. Real code stays far below this;
/// the limit keeps adversarial input from overflowing the stack.
pub const MAX_NESTING: u32 = 100;

#[derive(Debug)]
pub struct Parsed {
    pub module: Module,
    /// Lexer and parser diagnostics, in source order.
    pub diagnostics: Vec<Diagnostic>,
}

impl Parsed {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }
}

/// Lexes and parses one file.
pub fn parse(file: FileId, text: &str) -> Parsed {
    parse_with(file, text, &[])
}

/// Parses `library` sources (such as `lynx:core`) and then `text` into one module: the
/// library's declarations come first, and every node lives in the same syntax tree.
pub fn parse_with(file: FileId, text: &str, library: &[(FileId, &str)]) -> Parsed {
    let mut builder = ProgramBuilder::default();
    for &(source, source_text) in library {
        builder.add(source, source_text);
    }
    builder.add(file, text);
    let core = library.first().map(|&(core, _)| core);
    for &(source, _) in library {
        builder.library(source);
    }
    builder.finish(file, core)
}

/// Parses the files of a program one at a time into one syntax tree, so a driver can read
/// each file's imports before loading the files they name.
#[derive(Default)]
pub struct ProgramBuilder {
    ast: Ast,
    items: Vec<Item>,
    units: Vec<Unit>,
    diagnostics: Vec<Diagnostic>,
    links: std::collections::HashMap<(FileId, u32), FileId>,
    library: Vec<FileId>,
    docs: std::collections::HashMap<Span, crate::doc::Doc>,
    generated: std::collections::HashMap<FileId, Generated>,
}

impl ProgramBuilder {
    /// Takes a finished program apart again, to add generated units to it. What `finish`
    /// does not know (`test_runner`, `build_script`) is the caller's to keep.
    pub fn resume(module: Module) -> ProgramBuilder {
        ProgramBuilder {
            ast: module.ast,
            items: module.items,
            units: module.units,
            diagnostics: Vec::new(),
            links: module.links,
            library: module.library,
            docs: module.docs,
            generated: module.generated,
        }
    }

    /// Records that a file was generated, as part of another file's module.
    pub fn generated(&mut self, file: FileId, from: Generated) {
        self.generated.insert(file, from);
    }

    /// Parses one file and returns its index among the units.
    pub fn add(&mut self, file: FileId, text: &str) -> usize {
        let lexed = lex(file, text);
        for &span in &lexed.doc_comments {
            self.docs.insert(span, crate::doc::parse(text, span));
        }
        let mut parser = Parser::new(file, text, lexed);
        parser.ast = std::mem::take(&mut self.ast);
        let module = parser.module();
        self.ast = module.ast;
        let start = self.items.len();
        self.items.extend(module.items);
        self.units.push(Unit {
            file,
            imports: module.imports,
            items: start..self.items.len(),
        });
        self.diagnostics.extend(parser.lexer_diagnostics);
        self.diagnostics.extend(parser.diagnostics);
        self.units.len() - 1
    }

    pub fn unit(&self, index: usize) -> &Unit {
        &self.units[index]
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Marks a file as part of the standard library.
    pub fn library(&mut self, file: FileId) {
        if !self.library.contains(&file) {
            self.library.push(file);
        }
    }

    /// Records the file a module specifier (a string in an import or re-export) names.
    pub fn link(&mut self, specifier: Span, target: FileId) {
        self.links.insert((specifier.file, specifier.start), target);
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }

    /// The program, with `entry` as the file that has `main`.
    pub fn finish(mut self, entry: FileId, core: Option<FileId>) -> Parsed {
        self.diagnostics.sort_by_key(|d| match d.primary_span() {
            // Diagnostics without a location go last.
            Some(s) => (false, Some(s.file), s.start),
            None => (true, None, 0),
        });
        let imports = self
            .units
            .iter_mut()
            .find(|u| u.file == entry)
            .map(|u| std::mem::take(&mut u.imports))
            .unwrap_or_default();
        // The entry's imports stay with its unit too.
        let unit_imports = imports.iter().map(clone_import).collect();
        if let Some(unit) = self.units.iter_mut().find(|u| u.file == entry) {
            unit.imports = unit_imports;
        }
        Parsed {
            module: Module {
                file: entry,
                imports,
                items: self.items,
                ast: self.ast,
                units: self.units,
                core,
                library: self.library,
                test_runner: None,
                build_script: None,
                links: self.links,
                generated: self.generated,
                docs: self.docs,
            },
            diagnostics: self.diagnostics,
        }
    }
}

fn clone_import(import: &Import) -> Import {
    let specs = |list: &[ImportSpec]| {
        list.iter()
            .map(|s| ImportSpec {
                name: s.name.clone(),
                alias: s.alias.clone(),
                span: s.span,
            })
            .collect()
    };
    Import {
        kind: match &import.kind {
            ImportKind::SideEffect => ImportKind::SideEffect,
            ImportKind::Default(name) => ImportKind::Default(name.clone()),
            ImportKind::Named(list) => ImportKind::Named(specs(list)),
            ImportKind::Namespace(name) => ImportKind::Namespace(name.clone()),
        },
        source: import.source.clone(),
        span: import.span,
    }
}

struct Parser<'a> {
    file: FileId,
    text: &'a str,
    tokens: Vec<Token>,
    strings: Vec<String>,
    doc_comments: Vec<Span>,
    lexer_diagnostics: Vec<Diagnostic>,
    pos: usize,
    ast: Ast,
    diagnostics: Vec<Diagnostic>,
    /// Set after an error; suppresses follow-on errors until the next statement or item.
    recovering: bool,
    depth: u32,
    /// Token position at which a missing `;` was reported and treated as present.
    inserted_semi: Option<usize>,
    /// The doc comment and annotations before an `export`, for its declaration.
    leading: Option<(Option<Span>, Vec<Annotation>)>,
}

/// Saved parser state for speculative parsing (Grammar §4).
struct Checkpoint {
    pos: usize,
    diagnostics: usize,
    exprs: usize,
    stmts: usize,
    types: usize,
    recovering: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeDeclKind {
    Class,
    Interface,
    Struct,
}

#[derive(Clone, Copy)]
struct TypeOptions {
    /// `<>` is allowed (only in `new`).
    diamond: bool,
    /// A trailing `?` makes the type nullable. Off after `is` and `as`, so that
    /// `x is Foo ? a : b` stays a conditional expression (Grammar §4.5).
    nullable: bool,
}

const TYPE: TypeOptions = TypeOptions {
    diamond: false,
    nullable: true,
};

impl<'a> Parser<'a> {
    fn new(file: FileId, text: &'a str, lexed: Lexed) -> Self {
        Parser {
            file,
            text,
            tokens: lexed.tokens,
            strings: lexed.strings,
            doc_comments: lexed.doc_comments,
            lexer_diagnostics: lexed.diagnostics,
            pos: 0,
            ast: Ast::default(),
            diagnostics: Vec::new(),
            recovering: false,
            depth: 0,
            inserted_semi: None,
            leading: None,
        }
    }

    fn peek(&self) -> T {
        self.tokens[self.pos].kind
    }

    fn peek_at(&self, offset: usize) -> T {
        let index = (self.pos + offset).min(self.tokens.len() - 1);
        self.tokens[index].kind
    }

    fn token(&self) -> Token {
        self.tokens[self.pos]
    }

    fn at(&self, kind: T) -> bool {
        self.peek() == kind
    }

    fn at_kw(&self, keyword: K) -> bool {
        self.peek() == T::Keyword(keyword)
    }

    fn bump(&mut self) -> Token {
        let token = self.tokens[self.pos];
        if token.kind != T::Eof {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, kind: T) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, keyword: K) -> bool {
        self.eat(T::Keyword(keyword))
    }

    fn text_of(&self, span: Span) -> &'a str {
        &self.text[span.start as usize..span.end as usize]
    }

    fn start(&self) -> u32 {
        self.token().span.start
    }

    fn prev_end(&self) -> u32 {
        if self.pos == 0 {
            0
        } else {
            self.tokens[self.pos - 1].span.end
        }
    }

    /// Span from `start` to the end of the last consumed token.
    fn span_from(&self, start: u32) -> Span {
        Span::new(self.file, start, self.prev_end().max(start))
    }

    /// True when `n` tokens starting at the current one are adjacent (no space between).
    fn joined(&self, n: usize) -> bool {
        (0..n.saturating_sub(1)).all(|i| {
            let a = self.tokens[(self.pos + i).min(self.tokens.len() - 1)];
            let b = self.tokens[(self.pos + i + 1).min(self.tokens.len() - 1)];
            a.is_joined_to(&b)
        })
    }

    fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            pos: self.pos,
            diagnostics: self.diagnostics.len(),
            exprs: self.ast.exprs.len(),
            stmts: self.ast.stmts.len(),
            types: self.ast.types.len(),
            recovering: self.recovering,
        }
    }

    fn rewind(&mut self, checkpoint: Checkpoint) {
        self.pos = checkpoint.pos;
        self.diagnostics.truncate(checkpoint.diagnostics);
        self.ast.exprs.truncate(checkpoint.exprs);
        self.ast.stmts.truncate(checkpoint.stmts);
        self.ast.types.truncate(checkpoint.types);
        self.recovering = checkpoint.recovering;
    }

    /// Runs `attempt` and reports whether it succeeded without errors; always rewinds.
    fn lookahead(&mut self, attempt: impl FnOnce(&mut Self) -> bool) -> bool {
        let checkpoint = self.checkpoint();
        let errors_before = self.diagnostics.len();
        self.recovering = false;
        let ok = attempt(self) && self.diagnostics.len() == errors_before;
        self.rewind(checkpoint);
        ok
    }

    fn describe(&self, token: Token) -> String {
        match token.kind {
            T::Ident => format!("identifier `{}`", self.text_of(token.span)),
            T::Keyword(k) => format!("keyword `{}`", k.as_str()),
            T::Int { .. } | T::Float { .. } => format!("number `{}`", self.text_of(token.span)),
            T::Char(_) => "a character literal".to_string(),
            T::Str(_) => "a string literal".to_string(),
            T::Eof => "end of file".to_string(),
            _ => format!("`{}`", self.text_of(token.span)),
        }
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        if !self.recovering {
            self.diagnostics.push(diagnostic);
        }
        self.recovering = true;
    }

    fn error_at(
        &mut self,
        span: Span,
        code: ErrorCode,
        message: impl Into<String>,
        label: impl Into<String>,
    ) {
        self.report(
            Diagnostic::error(message)
                .with_code(code)
                .with_primary(span, label),
        );
    }

    /// "expected X, found Y" at the current token.
    fn expected(&mut self, what: &str) {
        let token = self.token();
        let found = self.describe(token);
        self.error_at(
            token.span,
            codes::E0010,
            format!("expected {what}, found {found}"),
            format!("expected {what}"),
        );
    }

    fn expect(&mut self, kind: T, what: &str) -> bool {
        if self.eat(kind) {
            true
        } else {
            self.expected(what);
            false
        }
    }

    fn expect_kw(&mut self, keyword: K) -> bool {
        if self.eat_kw(keyword) {
            true
        } else {
            self.expected(&format!("`{}`", keyword.as_str()));
            false
        }
    }

    /// `;` ending a statement or declaration. A missing `;` before a token on a later
    /// line is reported without abandoning the statement, so the next line still parses.
    fn expect_semi(&mut self) {
        if self.eat(T::Semi) {
            return;
        }
        let next_line = self.text[self.prev_end() as usize..self.start() as usize].contains('\n');
        let recovering = self.recovering;
        self.expected("`;`");
        if next_line && !recovering && self.pos > 0 {
            let end = self.prev_end();
            if let Some(last) = self.diagnostics.last_mut() {
                last.labels[0].span = Span::new(self.file, end, end);
                last.labels[0].message = "add `;` here".to_string();
            }
            self.recovering = false;
            self.inserted_semi = Some(self.pos);
        }
    }

    /// Closing delimiter of a block or body; points back at the opening one if missing.
    fn expect_close(&mut self, close: T, what: &str, open: Span) {
        if self.eat(close) {
            return;
        }
        let token = self.token();
        let found = self.describe(token);
        self.report(
            Diagnostic::error(format!("expected {what}, found {found}"))
                .with_code(codes::E0010)
                .with_primary(token.span, format!("expected {what}"))
                .with_secondary(open, "to close this"),
        );
    }

    fn nested<R>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> R,
        too_deep: impl FnOnce(&mut Self) -> R,
    ) -> R {
        if self.depth >= MAX_NESTING {
            let span = self.token().span;
            self.error_at(
                span,
                codes::E0013,
                "code is nested too deeply",
                format!("more than {MAX_NESTING} levels of nesting"),
            );
            return too_deep(self);
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    /// Skips to the end of the current statement: past a `;`, or up to a `}` that closes
    /// the enclosing block. Nested braces are skipped whole.
    fn sync_statement(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.peek() {
                T::Eof => break,
                T::Semi if depth == 0 => {
                    self.bump();
                    break;
                }
                T::RBrace if depth == 0 => break,
                T::LBrace => depth += 1,
                T::RBrace => depth -= 1,
                _ => {}
            }
            self.bump();
        }
        self.recovering = false;
    }

    fn at_declaration_start(&self) -> bool {
        matches!(
            self.peek(),
            T::At
                | T::Keyword(
                    K::Import
                        | K::Export
                        | K::Class
                        | K::Interface
                        | K::Struct
                        | K::Enum
                        | K::Annotation
                        | K::Public
                        | K::Protected
                        | K::Private
                        | K::Static
                        | K::Abstract
                        | K::Native
                        | K::Async
                )
        )
    }

    /// Skips to the next declaration: past a `;` or a `{...}` body, or up to a keyword that
    /// starts a declaration, or a `}` that closes the enclosing body.
    fn sync_declaration(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.peek() {
                T::Eof => break,
                T::Semi if depth == 0 => {
                    self.bump();
                    break;
                }
                T::RBrace if depth == 0 => break,
                T::LBrace => depth += 1,
                T::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        self.bump();
                        break;
                    }
                }
                _ if depth == 0 && self.at_declaration_start() => break,
                _ => {}
            }
            self.bump();
        }
        self.recovering = false;
    }

    /// After parsing a construct that reported errors: unless it ended cleanly with `;`
    /// or `}`, skip the rest of it.
    fn finish_construct(&mut self, errors_before: usize, sync: fn(&mut Self)) {
        let had_errors = self.diagnostics.len() > errors_before || self.recovering;
        let ended_cleanly = (self.pos > 0
            && matches!(self.tokens[self.pos - 1].kind, T::Semi | T::RBrace))
            || self.inserted_semi == Some(self.pos);
        if had_errors && !ended_cleanly {
            sync(self);
        }
        self.recovering = false;
    }

    fn ident(&mut self) -> Ident {
        let token = self.token();
        if token.kind == T::Ident {
            self.bump();
            Ident {
                name: self.text_of(token.span).to_string(),
                span: token.span,
            }
        } else {
            self.expected("an identifier");
            Ident {
                name: String::new(),
                span: Span::new(self.file, token.span.start, token.span.start),
            }
        }
    }

    fn at_contextual(&self, word: &str) -> bool {
        self.at(T::Ident) && self.text_of(self.token().span) == word
    }

    fn qualified_name(&mut self) -> QualifiedName {
        let start = self.start();
        let mut parts = vec![self.ident()];
        while self.at(T::Dot) && self.peek_at(1) == T::Ident {
            self.bump();
            parts.push(self.ident());
        }
        QualifiedName {
            parts,
            span: self.span_from(start),
        }
    }

    fn string_literal(&mut self) -> StringLit {
        let token = self.token();
        if let T::Str(id) = token.kind {
            self.bump();
            StringLit {
                value: self.strings[id.0 as usize].clone(),
                span: token.span,
            }
        } else {
            self.expected("a string literal");
            StringLit {
                value: String::new(),
                span: token.span,
            }
        }
    }

    fn module(&mut self) -> Module {
        let mut imports = Vec::new();
        let mut items = Vec::new();
        while !self.at(T::Eof) {
            let before = self.pos;
            let errors_before = self.diagnostics.len();
            self.recovering = false;
            if self.at_kw(K::Import) {
                let import = self.import();
                if !items.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("imports must come before declarations")
                            .with_code(codes::E0015)
                            .with_primary(import.span, "move this import to the top of the file"),
                    );
                }
                imports.push(import);
            } else if let Some(item) = self.item() {
                items.push(item);
            }
            self.finish_construct(errors_before, Self::sync_declaration);
            if self.pos == before {
                self.bump();
            }
        }
        Module {
            file: self.file,
            imports,
            items,
            ast: std::mem::take(&mut self.ast),
            units: Vec::new(),
            core: None,
            library: Vec::new(),
            test_runner: None,
            build_script: None,
            links: std::collections::HashMap::new(),
            generated: std::collections::HashMap::new(),
            docs: std::collections::HashMap::new(),
        }
    }

    fn import(&mut self) -> Import {
        let start = self.start();
        self.bump(); // import
        let kind = match self.peek() {
            T::Str(_) => ImportKind::SideEffect,
            T::Ident => {
                let name = self.ident();
                self.expect_from();
                ImportKind::Default(name)
            }
            T::LBrace => {
                let specs = self.import_specs();
                self.expect_from();
                ImportKind::Named(specs)
            }
            T::Star => {
                self.bump();
                self.expect_kw(K::As);
                let name = self.ident();
                self.expect_from();
                ImportKind::Namespace(name)
            }
            _ => {
                self.expected("`{`, `*`, a name, or a string after `import`");
                ImportKind::SideEffect
            }
        };
        let source = self.string_literal();
        self.expect_semi();
        Import {
            kind,
            source,
            span: self.span_from(start),
        }
    }

    fn expect_from(&mut self) {
        if self.at_contextual("from") {
            self.bump();
        } else {
            self.expected("`from`");
        }
    }

    /// `{ A, B as C }`
    fn import_specs(&mut self) -> Vec<ImportSpec> {
        let open = self.token().span;
        self.bump(); // {
        let mut specs = Vec::new();
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            let start = self.start();
            let name = self.ident();
            let alias = if self.eat_kw(K::As) {
                Some(self.ident())
            } else {
                None
            };
            specs.push(ImportSpec {
                name,
                alias,
                span: self.span_from(start),
            });
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect_close(T::RBrace, "`}`", open);
        specs
    }

    fn item(&mut self) -> Option<Item> {
        // Annotations come first, even before `export` (Specification §22.2).
        if self.at(T::At) {
            let doc = self.doc_comment();
            let mut annotations = Vec::new();
            while self.at(T::At) {
                annotations.push(self.annotation());
            }
            self.leading = Some((doc, annotations));
        }
        // `/** ... */ export class ...`: the comment is before `export`, not the declaration.
        if self.leading.is_none() && self.at_kw(K::Export) {
            let doc = self.doc_comment();
            if doc.is_some() {
                self.leading = Some((doc, Vec::new()));
            }
        }
        if !self.at_kw(K::Export) {
            let decl = self.declaration()?;
            return Some(Item::Decl {
                export: Export::None,
                decl,
            });
        }
        let start = self.start();
        self.bump(); // export
        if self.at(T::LBrace) {
            let specs = self.import_specs();
            self.expect_from();
            let source = self.string_literal();
            self.expect_semi();
            return Some(Item::ReExport {
                specs,
                source,
                span: self.span_from(start),
            });
        }
        let export = if self.eat_kw(K::Default) {
            Export::Default
        } else {
            Export::Named
        };
        let decl = self.declaration()?;
        Some(Item::Decl { export, decl })
    }

    fn declaration(&mut self) -> Option<Decl> {
        let start = self.start();
        let modifiers = self.modifiers();
        match self.peek() {
            T::Keyword(K::Class) => Some(Decl::Class(self.type_decl(
                TypeDeclKind::Class,
                modifiers,
                start,
            ))),
            T::Keyword(K::Interface) => Some(Decl::Interface(self.type_decl(
                TypeDeclKind::Interface,
                modifiers,
                start,
            ))),
            T::Keyword(K::Struct) => Some(Decl::Struct(self.type_decl(
                TypeDeclKind::Struct,
                modifiers,
                start,
            ))),
            T::Keyword(K::Enum) => Some(Decl::Enum(self.enum_decl(modifiers, start))),
            T::Keyword(K::Annotation) => {
                Some(Decl::Annotation(self.annotation_decl(modifiers, start)))
            }
            _ if self.at_type_start() => {
                let ty = self.ty(TYPE);
                let name = self.ident();
                if self.at(T::LParen) || self.at(T::Lt) {
                    Some(Decl::Function(self.function(modifiers, ty, name, start)))
                } else {
                    Some(Decl::Variable(self.var_rest(
                        modifiers,
                        Some(ty),
                        name,
                        start,
                    )))
                }
            }
            _ => {
                self.expected("a declaration");
                None
            }
        }
    }

    fn at_type_start(&self) -> bool {
        self.at(T::Ident) || primitive(self.peek()).is_some()
    }

    fn modifiers(&mut self) -> Modifiers {
        let (doc, annotations) = match self.leading.take() {
            Some((doc, annotations)) => (doc.or_else(|| self.doc_comment()), annotations),
            None => (self.doc_comment(), Vec::new()),
        };
        let mut modifiers = Modifiers {
            doc,
            annotations,
            ..Modifiers::default()
        };
        loop {
            if self.at(T::At) {
                let annotation = self.annotation();
                modifiers.annotations.push(annotation);
                continue;
            }
            let modifier = match self.peek() {
                T::Keyword(K::Public) => Modifier::Public,
                T::Keyword(K::Protected) => Modifier::Protected,
                T::Keyword(K::Private) => Modifier::Private,
                T::Keyword(K::Static) => Modifier::Static,
                T::Keyword(K::Final) => Modifier::Final,
                T::Keyword(K::Abstract) => Modifier::Abstract,
                T::Keyword(K::Default) => Modifier::Default,
                T::Keyword(K::Async) => Modifier::Async,
                T::Keyword(K::Native) => Modifier::Native,
                _ => break,
            };
            let span = self.bump().span;
            if let Some(&(_, first)) = modifiers.list.iter().find(|(m, _)| *m == modifier) {
                self.diagnostics.push(
                    Diagnostic::error(format!("duplicate modifier `{}`", modifier.as_str()))
                        .with_code(codes::E0011)
                        .with_primary(span, "remove this")
                        .with_secondary(first, "already given here"),
                );
            }
            modifiers.list.push((modifier, span));
        }
        modifiers
    }

    /// The `/** */` comment directly before the current token, if any.
    fn doc_comment(&self) -> Option<Span> {
        let start = self.start();
        let previous_end = self.prev_end();
        self.doc_comments
            .iter()
            .rev()
            .find(|doc| doc.end <= start && doc.start >= previous_end)
            .copied()
    }

    fn annotation(&mut self) -> Annotation {
        let start = self.start();
        self.bump(); // @
        let name = self.qualified_name();
        let mut args = AnnotationArgs::None;
        if self.at(T::LParen) {
            let open = self.bump().span;
            if self.at(T::RParen) {
                // `@Name()` is the same as `@Name`.
            } else if self.at(T::Ident) && self.peek_at(1) == T::Eq {
                // Grammar §4.6: `name =` starts a named element.
                let mut pairs = Vec::new();
                loop {
                    let element = self.ident();
                    self.expect(T::Eq, "`=`");
                    let value = self.expr();
                    pairs.push((element, value));
                    if !self.eat(T::Comma) {
                        break;
                    }
                }
                args = AnnotationArgs::Named(pairs);
            } else {
                args = AnnotationArgs::Value(self.expr());
            }
            self.expect_close(T::RParen, "`)`", open);
        }
        Annotation {
            name,
            args,
            span: self.span_from(start),
        }
    }

    fn type_params(&mut self) -> Vec<TypeParam> {
        let mut params = Vec::new();
        if !self.at(T::Lt) {
            return params;
        }
        let open = self.bump().span;
        loop {
            let start = self.start();
            let name = self.ident();
            let mut bounds = Vec::new();
            if self.eat_kw(K::Extends) {
                bounds.push(self.ty(TYPE));
                while self.eat(T::Amp) {
                    bounds.push(self.ty(TYPE));
                }
            }
            params.push(TypeParam {
                name,
                bounds,
                span: self.span_from(start),
            });
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect_close(T::Gt, "`>`", open);
        params
    }

    fn params(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        let open = self.token().span;
        if !self.expect(T::LParen, "`(`") {
            return params;
        }
        while !self.at(T::RParen) && !self.at(T::Eof) {
            let start = self.start();
            let mut annotations = Vec::new();
            while self.at(T::At) {
                annotations.push(self.annotation());
            }
            let is_final = self.eat_kw(K::Final);
            let ty = self.ty(TYPE);
            let name = self.ident();
            params.push(Param {
                annotations,
                is_final,
                ty,
                name,
                span: self.span_from(start),
            });
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect_close(T::RParen, "`)`", open);
        params
    }

    fn function(
        &mut self,
        modifiers: Modifiers,
        return_type: TypeId,
        name: Ident,
        start: u32,
    ) -> Function {
        let type_params = self.type_params();
        let params = self.params();
        let body = if self.at(T::LBrace) {
            Some(self.block())
        } else {
            self.expect_semi();
            None
        };
        Function {
            modifiers,
            return_type,
            name,
            type_params,
            params,
            body,
            span: self.span_from(start),
        }
    }

    /// The part of a variable declaration after its name.
    fn var_rest(
        &mut self,
        modifiers: Modifiers,
        ty: Option<TypeId>,
        name: Ident,
        start: u32,
    ) -> VarDecl {
        let init = if self.eat(T::Eq) {
            Some(self.expr())
        } else {
            None
        };
        self.expect_semi();
        VarDecl {
            modifiers,
            ty,
            name,
            init,
            span: self.span_from(start),
        }
    }

    fn type_decl(&mut self, kind: TypeDeclKind, modifiers: Modifiers, start: u32) -> TypeDecl {
        self.bump(); // class / interface / struct
        let name = self.ident();
        let type_params = self.type_params();
        let mut extends = Vec::new();
        let mut implements = Vec::new();
        if kind != TypeDeclKind::Struct && self.eat_kw(K::Extends) {
            extends.push(self.ty(TYPE));
            // Interfaces may extend several interfaces; classes are checked later.
            while self.eat(T::Comma) {
                extends.push(self.ty(TYPE));
            }
        }
        if kind != TypeDeclKind::Interface && self.eat_kw(K::Implements) {
            implements = self.type_list();
        }
        let members = self.class_body(Some(&name.name));
        TypeDecl {
            modifiers,
            name,
            type_params,
            extends,
            implements,
            members,
            span: self.span_from(start),
        }
    }

    fn type_list(&mut self) -> Vec<TypeId> {
        let mut types = vec![self.ty(TYPE)];
        while self.eat(T::Comma) {
            types.push(self.ty(TYPE));
        }
        types
    }

    /// `{ members }`. `class_name` is `None` for anonymous classes.
    fn class_body(&mut self, class_name: Option<&str>) -> Vec<Member> {
        let mut members = Vec::new();
        let open = self.token().span;
        if !self.expect(T::LBrace, "`{`") {
            return members;
        }
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            let before = self.pos;
            let errors_before = self.diagnostics.len();
            self.recovering = false;
            if let Some(member) = self.member(class_name) {
                members.push(member);
            }
            self.finish_construct(errors_before, Self::sync_declaration);
            if self.pos == before {
                self.bump();
            }
        }
        self.expect_close(T::RBrace, "`}`", open);
        members
    }

    fn member(&mut self, class_name: Option<&str>) -> Option<Member> {
        let start = self.start();
        let modifiers = self.modifiers();
        match self.peek() {
            T::Keyword(K::Class | K::Interface | K::Struct | K::Enum | K::Annotation) => {
                // Parse the whole nested declaration so recovery resumes after it.
                let keyword = self.token().span;
                let nested = match self.peek() {
                    T::Keyword(K::Class) => {
                        self.type_decl(TypeDeclKind::Class, modifiers, start).name
                    }
                    T::Keyword(K::Interface) => {
                        self.type_decl(TypeDeclKind::Interface, modifiers, start)
                            .name
                    }
                    T::Keyword(K::Struct) => {
                        self.type_decl(TypeDeclKind::Struct, modifiers, start).name
                    }
                    T::Keyword(K::Enum) => self.enum_decl(modifiers, start).name,
                    _ => self.annotation_decl(modifiers, start).name,
                };
                self.diagnostics.push(
                    Diagnostic::error("nested type declarations are not supported yet")
                        .with_code(codes::E0014)
                        .with_primary(
                            keyword.to(nested.span),
                            "declare this type at the top level of the module",
                        ),
                );
                None
            }
            T::Ident if self.peek_at(1) == T::LParen => {
                Some(self.constructor(modifiers, class_name, start))
            }
            _ if self.at_type_start() => {
                let ty = self.ty(TYPE);
                let name = self.ident();
                if self.at(T::LParen) || self.at(T::Lt) {
                    Some(Member::Method(self.function(modifiers, ty, name, start)))
                } else {
                    Some(Member::Field(self.var_rest(
                        modifiers,
                        Some(ty),
                        name,
                        start,
                    )))
                }
            }
            _ => {
                self.expected("a field, method, or constructor");
                None
            }
        }
    }

    fn constructor(
        &mut self,
        modifiers: Modifiers,
        class_name: Option<&str>,
        start: u32,
    ) -> Member {
        let name = self.ident();
        match class_name {
            Some(class) if class == name.name => {}
            Some(class) => self.report(
                Diagnostic::error(format!(
                    "constructor `{}` does not match the class name `{class}`",
                    name.name
                ))
                .with_code(codes::E0010)
                .with_primary(name.span, "constructors are named after their class")
                .with_help("if this is a method, add its return type"),
            ),
            None => self.error_at(
                name.span,
                codes::E0010,
                "anonymous classes cannot declare constructors",
                "if this is a method, add its return type",
            ),
        }
        let params = self.params();
        let body = self.block();
        Member::Constructor(Constructor {
            modifiers,
            name,
            params,
            body,
            span: self.span_from(start),
        })
    }

    fn enum_decl(&mut self, modifiers: Modifiers, start: u32) -> EnumDecl {
        self.bump(); // enum
        let name = self.ident();
        let mut constants = Vec::new();
        let mut constant_docs = Vec::new();
        let open = self.token().span;
        if self.expect(T::LBrace, "`{`") {
            while self.at(T::Ident) {
                constant_docs.push(self.doc_comment());
                constants.push(self.ident());
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect_close(T::RBrace, "`}`", open);
        }
        EnumDecl {
            modifiers,
            name,
            constants,
            constant_docs,
            span: self.span_from(start),
        }
    }

    fn annotation_decl(&mut self, modifiers: Modifiers, start: u32) -> AnnotationDecl {
        self.bump(); // annotation
        let name = self.ident();
        let mut elements = Vec::new();
        let open = self.token().span;
        if self.expect(T::LBrace, "`{`") {
            while !self.at(T::RBrace) && !self.at(T::Eof) {
                let before = self.pos;
                let errors_before = self.diagnostics.len();
                self.recovering = false;
                let element_start = self.start();
                let ty = self.ty(TYPE);
                let element = self.ident();
                self.expect(T::LParen, "`(`");
                self.expect(T::RParen, "`)` (annotation elements take no parameters)");
                let default = if self.eat_kw(K::Default) {
                    Some(self.expr())
                } else {
                    None
                };
                if self.at(T::LBrace) {
                    // Parse the body so the error is reported once, then drop it.
                    let body = self.block();
                    self.error_at(
                        body.span,
                        codes::E0010,
                        "annotation elements have no bodies",
                        "remove this body",
                    );
                } else {
                    self.expect_semi();
                }
                elements.push(AnnotationElement {
                    ty,
                    name: element,
                    default,
                    span: self.span_from(element_start),
                });
                self.finish_construct(errors_before, Self::sync_declaration);
                if self.pos == before {
                    self.bump();
                }
            }
            self.expect_close(T::RBrace, "`}`", open);
        }
        AnnotationDecl {
            modifiers,
            name,
            elements,
            span: self.span_from(start),
        }
    }

    fn ty(&mut self, options: TypeOptions) -> TypeId {
        self.nested(
            |p| p.ty_inner(options),
            |p| {
                let span = p.token().span;
                p.ast.alloc_type(TypeKind::Error, span)
            },
        )
    }

    fn ty_inner(&mut self, options: TypeOptions) -> TypeId {
        let start = self.start();
        let mut ty = if let Some(primitive) = primitive(self.peek()) {
            let span = self.bump().span;
            self.ast.alloc_type(TypeKind::Primitive(primitive), span)
        } else if self.at(T::Ident) {
            let name = self.qualified_name();
            let args = if self.at(T::Lt) {
                Some(self.type_args(options.diamond))
            } else {
                None
            };
            let span = self.span_from(start);
            self.ast.alloc_type(TypeKind::Named { name, args }, span)
        } else {
            self.expected("a type");
            let span = self.token().span;
            return self.ast.alloc_type(TypeKind::Error, span);
        };
        if options.nullable && self.eat(T::Question) {
            let span = self.span_from(start);
            ty = self.ast.alloc_type(TypeKind::Nullable(ty), span);
        }
        while self.at(T::LBracket) && self.peek_at(1) == T::RBracket {
            self.bump();
            self.bump();
            let span = self.span_from(start);
            ty = self.ast.alloc_type(TypeKind::Array(ty), span);
            if options.nullable && self.eat(T::Question) {
                let span = self.span_from(start);
                ty = self.ast.alloc_type(TypeKind::Nullable(ty), span);
            }
        }
        ty
    }

    /// `<A, B>`; `<>` only when `diamond` is allowed.
    fn type_args(&mut self, diamond: bool) -> Vec<TypeId> {
        let open = self.bump().span; // <
        let mut args = Vec::new();
        if self.at(T::Gt) {
            if !diamond {
                self.error_at(
                    open.to(self.token().span),
                    codes::E0010,
                    "empty type argument list",
                    "`<>` is only allowed after `new`",
                );
            }
            self.bump();
            return args;
        }
        loop {
            args.push(self.ty(TYPE));
            if !self.eat(T::Comma) {
                break;
            }
        }
        // Each `>` is its own token, so `List<List<integer>>` closes both lists (Grammar §2).
        self.expect_close(T::Gt, "`>`", open);
        args
    }

    fn block(&mut self) -> Block {
        let start = self.start();
        let open = self.token().span;
        let mut stmts = Vec::new();
        if !self.expect(T::LBrace, "`{`") {
            return Block {
                stmts,
                span: self.span_from(start),
            };
        }
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            let before = self.pos;
            stmts.push(self.statement());
            if self.pos == before {
                self.bump();
            }
        }
        self.expect_close(T::RBrace, "`}`", open);
        Block {
            stmts,
            span: self.span_from(start),
        }
    }

    fn statement(&mut self) -> StmtId {
        self.recovering = false;
        let errors_before = self.diagnostics.len();
        let stmt = self.nested(
            |p| p.statement_inner(),
            |p| {
                let span = p.token().span;
                p.ast.alloc_stmt(StmtKind::Error, span)
            },
        );
        self.finish_construct(errors_before, Self::sync_statement);
        stmt
    }

    fn statement_inner(&mut self) -> StmtId {
        let start = self.start();
        let kind = match self.peek() {
            T::LBrace => StmtKind::Block(self.block()),
            T::Semi => {
                self.bump();
                StmtKind::Empty
            }
            T::Keyword(K::If) => self.if_statement(),
            T::Keyword(K::While) => {
                self.bump();
                let cond = self.paren_expr();
                let body = self.statement();
                StmtKind::While { cond, body }
            }
            T::Keyword(K::Do) => {
                self.bump();
                let body = self.statement();
                self.expect_kw(K::While);
                let cond = self.paren_expr();
                self.expect_semi();
                StmtKind::DoWhile { body, cond }
            }
            T::Keyword(K::For) => self.for_statement(),
            T::Keyword(K::Switch) => StmtKind::Switch(self.switch()),
            T::Keyword(K::Try) => self.try_statement(start),
            T::Keyword(K::Return) => {
                self.bump();
                let value = if self.at(T::Semi) || self.at(T::RBrace) {
                    None
                } else {
                    Some(self.expr())
                };
                self.expect_semi();
                StmtKind::Return(value)
            }
            T::Keyword(K::Throw) => {
                self.bump();
                let value = self.expr();
                self.expect_semi();
                StmtKind::Throw(value)
            }
            T::Keyword(K::Break) => {
                self.bump();
                self.expect_semi();
                StmtKind::Break
            }
            T::Keyword(K::Continue) => {
                self.bump();
                self.expect_semi();
                StmtKind::Continue
            }
            _ if self.at_local_declaration() => {
                let decl = self.local_var(true);
                StmtKind::Var(decl)
            }
            _ => {
                let expr = self.expr();
                self.expect_semi();
                StmtKind::Expr(expr)
            }
        };
        let span = self.span_from(start);
        self.ast.alloc_stmt(kind, span)
    }

    fn paren_expr(&mut self) -> ExprId {
        let open = self.token().span;
        self.expect(T::LParen, "`(`");
        let expr = self.expr();
        self.expect_close(T::RParen, "`)`", open);
        expr
    }

    /// `if ... else if ... else ...`. The chain is collected in a loop and linked from the
    /// end, so a long `else if` chain does not deepen the parser's recursion.
    fn if_statement(&mut self) -> StmtKind {
        let mut branches = Vec::new();
        let mut otherwise = None;
        loop {
            let start = self.start();
            self.bump(); // if
            let cond = self.paren_expr();
            let then = self.statement();
            branches.push((start, cond, then));
            if !self.eat_kw(K::Else) {
                break;
            }
            if !self.at_kw(K::If) {
                otherwise = Some(self.statement());
                break;
            }
        }
        while branches.len() > 1 {
            let (start, cond, then) = branches.pop().expect("more than one branch");
            let span = self.span_from(start);
            otherwise = Some(self.ast.alloc_stmt(
                StmtKind::If {
                    cond,
                    then,
                    otherwise,
                },
                span,
            ));
        }
        let (_, cond, then) = branches.pop().expect("at least one branch");
        StmtKind::If {
            cond,
            then,
            otherwise,
        }
    }

    /// Grammar §4.1: a declaration starts with `final`, an annotation, `var`, a primitive
    /// type, or a type followed by an identifier.
    fn at_local_declaration(&mut self) -> bool {
        match self.peek() {
            T::Keyword(K::Final | K::Var) | T::At => true,
            kind if primitive(kind).is_some() => true,
            T::Ident => self.lookahead(|p| {
                p.ty(TYPE);
                p.at(T::Ident)
            }),
            _ => false,
        }
    }

    /// `[annotations] [final] (Type | var) name [= init]`, with `;` when `with_semi`.
    fn local_var(&mut self, with_semi: bool) -> VarDecl {
        let start = self.start();
        let modifiers = self.modifiers();
        let ty = if self.eat_kw(K::Var) {
            None
        } else {
            Some(self.ty(TYPE))
        };
        let name = self.ident();
        if self.at(T::LParen) {
            let span = self.token().span;
            self.error_at(
                span,
                codes::E0014,
                "local functions are not supported yet",
                "declare the function at the top level, or assign a lambda to a functional interface",
            );
        }
        let init = if self.eat(T::Eq) {
            Some(self.expr())
        } else {
            None
        };
        if with_semi {
            self.expect_semi();
        }
        VarDecl {
            modifiers,
            ty,
            name,
            init,
            span: self.span_from(start),
        }
    }

    fn for_statement(&mut self) -> StmtKind {
        self.bump(); // for
        let open = self.token().span;
        if !self.expect(T::LParen, "`(`") {
            return StmtKind::Error;
        }
        let is_for_each = self.lookahead(|p| {
            p.eat_kw(K::Final);
            if !p.eat_kw(K::Var) {
                p.ty(TYPE);
            }
            p.at(T::Ident) && p.peek_at(1) == T::Colon
        });
        if is_for_each {
            let is_final = self.eat_kw(K::Final);
            let ty = if self.eat_kw(K::Var) {
                None
            } else {
                Some(self.ty(TYPE))
            };
            let name = self.ident();
            self.expect(T::Colon, "`:`");
            let iterable = self.expr();
            self.expect_close(T::RParen, "`)`", open);
            let body = self.statement();
            return StmtKind::ForEach {
                is_final,
                ty,
                name,
                iterable,
                body,
            };
        }

        let init = if self.at(T::Semi) {
            ForInit::None
        } else if self.at_local_declaration() {
            ForInit::Var(self.local_var(false))
        } else {
            ForInit::Exprs(self.expr_list(T::Semi))
        };
        self.expect(T::Semi, "`;`");
        let cond = if self.at(T::Semi) {
            None
        } else {
            Some(self.expr())
        };
        self.expect(T::Semi, "`;`");
        let update = if self.at(T::RParen) {
            Vec::new()
        } else {
            self.expr_list(T::RParen)
        };
        self.expect_close(T::RParen, "`)`", open);
        let body = self.statement();
        StmtKind::For {
            init,
            cond,
            update,
            body,
        }
    }

    fn expr_list(&mut self, end: T) -> Vec<ExprId> {
        let mut exprs = vec![self.expr()];
        while !self.at(end) && self.eat(T::Comma) {
            exprs.push(self.expr());
        }
        exprs
    }

    fn try_statement(&mut self, start: u32) -> StmtKind {
        let try_span = self.bump().span;
        let mut resources = Vec::new();
        if self.at(T::LParen) {
            let open = self.bump().span;
            while !self.at(T::RParen) && !self.at(T::Eof) {
                resources.push(self.local_var(false));
                if !self.eat(T::Semi) {
                    break;
                }
            }
            self.expect_close(T::RParen, "`)`", open);
        }
        let body = self.block();
        let mut catches = Vec::new();
        while self.at_kw(K::Catch) {
            let catch_start = self.start();
            self.bump();
            let open = self.token().span;
            self.expect(T::LParen, "`(`");
            let mut types = vec![self.ty(TYPE)];
            while self.eat(T::Pipe) {
                types.push(self.ty(TYPE));
            }
            let name = self.ident();
            self.expect_close(T::RParen, "`)`", open);
            let body = self.block();
            catches.push(Catch {
                types,
                name,
                body,
                span: self.span_from(catch_start),
            });
        }
        let finally = if self.eat_kw(K::Finally) {
            Some(self.block())
        } else {
            None
        };
        if resources.is_empty() && catches.is_empty() && finally.is_none() {
            self.diagnostics.push(
                Diagnostic::error("`try` without `catch` or `finally`")
                    .with_code(codes::E0012)
                    .with_primary(try_span, "this `try` handles nothing")
                    .with_secondary(
                        self.span_from(start),
                        "add a `catch` or `finally` block after this",
                    )
                    .with_note("only a `try` with resources may stand alone"),
            );
        }
        StmtKind::Try(Try {
            resources,
            body,
            catches,
            finally,
        })
    }

    fn switch(&mut self) -> Switch {
        self.bump(); // switch
        let scrutinee = self.paren_expr();
        let mut arms = Vec::new();
        let open = self.token().span;
        if self.expect(T::LBrace, "`{`") {
            while !self.at(T::RBrace) && !self.at(T::Eof) {
                let before = self.pos;
                arms.push(self.switch_arm());
                if self.pos == before {
                    self.bump();
                }
            }
            self.expect_close(T::RBrace, "`}`", open);
        }
        Switch { scrutinee, arms }
    }

    fn switch_arm(&mut self) -> SwitchArm {
        let start = self.start();
        let mut patterns = Vec::new();
        if self.eat_kw(K::Default) {
            // default arm: no patterns
        } else if self.expect_kw(K::Case) {
            loop {
                patterns.push(self.pattern());
                if !self.eat(T::Comma) {
                    break;
                }
            }
        }
        self.expect(T::Arrow, "`->`");
        let body = if self.at(T::LBrace) {
            ArmBody::Block(self.block())
        } else if self.eat_kw(K::Throw) {
            let value = self.expr();
            self.expect_semi();
            ArmBody::Throw(value)
        } else {
            let value = self.expr();
            self.expect_semi();
            ArmBody::Expr(value)
        };
        SwitchArm {
            patterns,
            body,
            span: self.span_from(start),
        }
    }

    fn pattern(&mut self) -> Pattern {
        match self.peek() {
            T::Int { .. }
            | T::Float { .. }
            | T::Char(_)
            | T::Str(_)
            | T::Keyword(K::True | K::False | K::Null) => Pattern::Literal(self.primary()),
            T::Minus if matches!(self.peek_at(1), T::Int { .. } | T::Float { .. }) => {
                let start = self.start();
                self.bump();
                let operand = self.primary();
                let span = self.span_from(start);
                Pattern::Literal(self.ast.alloc_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Neg,
                        operand,
                    },
                    span,
                ))
            }
            T::Ident if matches!(self.peek_at(1), T::Comma | T::Arrow) => {
                Pattern::Name(self.ident())
            }
            _ => {
                let ty = self.ty(TYPE);
                let binding = self.ident();
                Pattern::Type { ty, binding }
            }
        }
    }

    fn expr(&mut self) -> ExprId {
        self.nested(
            |p| {
                if p.at_lambda() {
                    p.lambda()
                } else {
                    p.assignment()
                }
            },
            |p| {
                let span = p.token().span;
                p.ast.alloc_expr(ExprKind::Error, span)
            },
        )
    }

    /// Grammar §4.2: `x ->`, or a parenthesized list followed by `->`.
    fn at_lambda(&self) -> bool {
        match self.peek() {
            T::Ident => self.peek_at(1) == T::Arrow,
            T::LParen => {
                let mut depth = 0u32;
                let mut index = self.pos;
                loop {
                    match self.tokens[index].kind {
                        T::LParen => depth += 1,
                        T::RParen => {
                            depth -= 1;
                            if depth == 0 {
                                return self
                                    .tokens
                                    .get(index + 1)
                                    .is_some_and(|t| t.kind == T::Arrow);
                            }
                        }
                        T::Eof | T::LBrace | T::Semi => return false,
                        _ => {}
                    }
                    index += 1;
                }
            }
            _ => false,
        }
    }

    fn lambda(&mut self) -> ExprId {
        let start = self.start();
        let mut params = Vec::new();
        if self.at(T::Ident) {
            let name = self.ident();
            params.push(LambdaParam {
                ty: None,
                span: name.span,
                name,
            });
        } else {
            let open = self.bump().span; // (
            while !self.at(T::RParen) && !self.at(T::Eof) {
                let param_start = self.start();
                let ty = if self.at(T::Ident) && matches!(self.peek_at(1), T::Comma | T::RParen) {
                    None
                } else {
                    Some(self.ty(TYPE))
                };
                let name = self.ident();
                params.push(LambdaParam {
                    ty,
                    name,
                    span: self.span_from(param_start),
                });
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect_close(T::RParen, "`)`", open);
        }
        self.expect(T::Arrow, "`->`");
        let body = if self.at(T::LBrace) {
            LambdaBody::Block(self.block())
        } else {
            LambdaBody::Expr(self.expr())
        };
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Lambda { params, body }, span)
    }

    fn assignment(&mut self) -> ExprId {
        let start = self.start();
        let target = self.conditional();
        let Some((op, tokens)) = self.assign_op() else {
            return target;
        };
        for _ in 0..tokens {
            self.bump();
        }
        let value = self.expr();
        let span = self.span_from(start);
        self.ast
            .alloc_expr(ExprKind::Assign { op, target, value }, span)
    }

    fn assign_op(&self) -> Option<(AssignOp, usize)> {
        let op = match self.peek() {
            T::Eq => AssignOp::Assign,
            T::PlusEq => AssignOp::Add,
            T::MinusEq => AssignOp::Sub,
            T::StarEq => AssignOp::Mul,
            T::SlashEq => AssignOp::Div,
            T::PercentEq => AssignOp::Rem,
            T::AmpEq => AssignOp::BitAnd,
            T::PipeEq => AssignOp::BitOr,
            T::CaretEq => AssignOp::BitXor,
            T::ShlEq => AssignOp::Shl,
            T::QuestionQuestionEq => AssignOp::Coalesce,
            T::Gt if self.peek_at(1) == T::Gt && self.peek_at(2) == T::Eq && self.joined(3) => {
                return Some((AssignOp::Shr, 3));
            }
            _ => return None,
        };
        Some((op, 1))
    }

    fn conditional(&mut self) -> ExprId {
        let start = self.start();
        let cond = self.binary(1);
        if !self.eat(T::Question) {
            return cond;
        }
        let then = self.expr();
        self.expect(T::Colon, "`:`");
        let otherwise = self.nested(
            |p| p.conditional(),
            |p| {
                let span = p.token().span;
                p.ast.alloc_expr(ExprKind::Error, span)
            },
        );
        let span = self.span_from(start);
        self.ast.alloc_expr(
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            },
            span,
        )
    }

    /// Precedence climbing over the binary operators and `is`.
    fn binary(&mut self, min_precedence: u8) -> ExprId {
        let start = self.start();
        let mut lhs = self.cast();
        loop {
            if self.at_kw(K::Is) && IS_PRECEDENCE >= min_precedence {
                self.bump();
                let ty = self.ty(TypeOptions {
                    diamond: false,
                    nullable: false,
                });
                let binding = if self.at(T::Ident) {
                    Some(self.ident())
                } else {
                    None
                };
                let span = self.span_from(start);
                lhs = self.ast.alloc_expr(
                    ExprKind::Is {
                        expr: lhs,
                        ty,
                        binding,
                    },
                    span,
                );
                continue;
            }
            let Some((op, tokens)) = self.binary_op() else {
                break;
            };
            let precedence = op.precedence();
            if precedence < min_precedence {
                break;
            }
            for _ in 0..tokens {
                self.bump();
            }
            let next_min = if op.is_right_associative() {
                precedence
            } else {
                precedence + 1
            };
            let rhs = self.nested(
                |p| p.binary(next_min),
                |p| {
                    let span = p.token().span;
                    p.ast.alloc_expr(ExprKind::Error, span)
                },
            );
            let span = self.span_from(start);
            lhs = self.ast.alloc_expr(ExprKind::Binary { op, lhs, rhs }, span);
        }
        lhs
    }

    fn binary_op(&self) -> Option<(BinaryOp, usize)> {
        let op = match self.peek() {
            T::QuestionQuestion => BinaryOp::Coalesce,
            T::PipePipe => BinaryOp::Or,
            T::AmpAmp => BinaryOp::And,
            T::Pipe => BinaryOp::BitOr,
            T::Caret => BinaryOp::BitXor,
            T::Amp => BinaryOp::BitAnd,
            T::EqEq => BinaryOp::Eq,
            T::BangEq => BinaryOp::NotEq,
            T::Lt => BinaryOp::Lt,
            T::LtEq => BinaryOp::LtEq,
            T::Shl => BinaryOp::Shl,
            T::Plus => BinaryOp::Add,
            T::Minus => BinaryOp::Sub,
            T::Star => BinaryOp::Mul,
            T::Slash => BinaryOp::Div,
            T::Percent => BinaryOp::Rem,
            // `>` tokens are joined here: `>>`, `>=`; `>>=` is an assignment (Grammar §2).
            T::Gt => {
                return if self.peek_at(1) == T::Gt && self.joined(2) {
                    if self.peek_at(2) == T::Eq && self.joined(3) {
                        None
                    } else {
                        Some((BinaryOp::Shr, 2))
                    }
                } else if self.peek_at(1) == T::Eq && self.joined(2) {
                    Some((BinaryOp::GtEq, 2))
                } else {
                    Some((BinaryOp::Gt, 1))
                };
            }
            _ => return None,
        };
        Some((op, 1))
    }

    fn cast(&mut self) -> ExprId {
        let start = self.start();
        let mut expr = self.unary();
        while self.eat_kw(K::As) {
            let ty = self.ty(TypeOptions {
                diamond: false,
                nullable: false,
            });
            let span = self.span_from(start);
            expr = self.ast.alloc_expr(ExprKind::As { expr, ty }, span);
        }
        expr
    }

    fn unary(&mut self) -> ExprId {
        let start = self.start();
        let op = match self.peek() {
            T::Minus => UnaryOp::Neg,
            T::Plus => UnaryOp::Plus,
            T::Bang => UnaryOp::Not,
            T::Tilde => UnaryOp::BitNot,
            T::PlusPlus => UnaryOp::PreIncrement,
            T::MinusMinus => UnaryOp::PreDecrement,
            T::Keyword(K::Await) => UnaryOp::Await,
            T::BangBang => {
                // In prefix position `!!` is two `!` (the lexer cannot tell).
                self.bump();
                let operand = self.unary_operand();
                let inner_span = Span::new(self.file, start + 1, self.prev_end());
                let inner = self.ast.alloc_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Not,
                        operand,
                    },
                    inner_span,
                );
                let span = self.span_from(start);
                return self.ast.alloc_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Not,
                        operand: inner,
                    },
                    span,
                );
            }
            _ => {
                let primary = self.primary();
                return self.postfix(primary, start);
            }
        };
        self.bump();
        let operand = self.unary_operand();
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Unary { op, operand }, span)
    }

    fn unary_operand(&mut self) -> ExprId {
        self.nested(
            |p| p.unary(),
            |p| {
                let span = p.token().span;
                p.ast.alloc_expr(ExprKind::Error, span)
            },
        )
    }

    fn postfix(&mut self, mut expr: ExprId, start: u32) -> ExprId {
        loop {
            let kind = match self.peek() {
                T::Dot | T::QuestionDot => {
                    let null_safe = self.bump().kind == T::QuestionDot;
                    let name = self.ident();
                    let type_args = self.generic_call_args();
                    ExprKind::Member {
                        object: expr,
                        name,
                        type_args,
                        null_safe,
                    }
                }
                T::LParen => ExprKind::Call {
                    callee: expr,
                    args: self.args(),
                },
                T::LBracket => {
                    let open = self.bump().span;
                    let index = self.expr();
                    self.expect_close(T::RBracket, "`]`", open);
                    ExprKind::Index {
                        object: expr,
                        index,
                    }
                }
                T::BangBang | T::PlusPlus | T::MinusMinus => {
                    let op = match self.bump().kind {
                        T::BangBang => PostfixOp::NonNull,
                        T::PlusPlus => PostfixOp::Increment,
                        _ => PostfixOp::Decrement,
                    };
                    ExprKind::Postfix { op, operand: expr }
                }
                _ => return expr,
            };
            let span = self.span_from(start);
            expr = self.ast.alloc_expr(kind, span);
        }
    }

    /// Grammar §4.3: `<...>` after a name is a type argument list only when it parses as
    /// one and is followed by `(`. Otherwise it is a comparison.
    fn generic_call_args(&mut self) -> Vec<TypeId> {
        if !self.at(T::Lt) {
            return Vec::new();
        }
        let is_generic = self.lookahead(|p| {
            p.type_args(false);
            p.at(T::LParen)
        });
        if is_generic {
            self.type_args(false)
        } else {
            Vec::new()
        }
    }

    fn args(&mut self) -> Vec<ExprId> {
        let open = self.bump().span; // (
        let mut args = Vec::new();
        while !self.at(T::RParen) && !self.at(T::Eof) {
            args.push(self.expr());
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect_close(T::RParen, "`)`", open);
        args
    }

    fn primary(&mut self) -> ExprId {
        let start = self.start();
        let token = self.token();
        let literal = match token.kind {
            T::Int { value, suffix } => Some(Literal::Int { value, suffix }),
            T::Float { suffix } => {
                let raw = self.text_of(token.span);
                let digits = raw.trim_end_matches('f').replace('_', "");
                Some(Literal::Float {
                    text: digits,
                    suffix,
                })
            }
            T::Char(c) => Some(Literal::Char(c)),
            T::Str(id) => Some(Literal::String(self.strings[id.0 as usize].clone())),
            T::Keyword(K::True) => Some(Literal::Bool(true)),
            T::Keyword(K::False) => Some(Literal::Bool(false)),
            T::Keyword(K::Null) => Some(Literal::Null),
            _ => None,
        };
        if let Some(literal) = literal {
            self.bump();
            return self.ast.alloc_expr(ExprKind::Literal(literal), token.span);
        }

        let kind = match token.kind {
            T::Ident if self.at_struct_literal() => self.struct_literal(),
            T::Ident => {
                let name = self.ident();
                let type_args = self.generic_call_args();
                ExprKind::Name { name, type_args }
            }
            T::Keyword(K::This) => {
                self.bump();
                ExprKind::This
            }
            T::Keyword(K::Super) => {
                self.bump();
                ExprKind::Super
            }
            T::LParen => {
                // Parentheses only group; the printer adds them back where needed, and the
                // formatter keeps the ones written.
                let open = self.bump().span;
                let inner = self.expr();
                self.expect_close(T::RParen, "`)`", open);
                self.ast.parenthesized.insert(inner);
                return inner;
            }
            T::Keyword(K::New) => self.new_expr(),
            T::LBracket => {
                let open = self.bump().span;
                let mut elements = Vec::new();
                while !self.at(T::RBracket) && !self.at(T::Eof) {
                    elements.push(self.expr());
                    if !self.eat(T::Comma) {
                        break;
                    }
                }
                self.expect_close(T::RBracket, "`]`", open);
                ExprKind::Array(elements)
            }
            T::Keyword(K::Switch) => ExprKind::Switch(self.switch()),
            _ => {
                self.expected("an expression");
                return self.ast.alloc_expr(ExprKind::Error, token.span);
            }
        };
        let span = self.span_from(start);
        self.ast.alloc_expr(kind, span)
    }

    /// Grammar §4.4: a (qualified) name, optional type arguments, then `{`.
    fn at_struct_literal(&mut self) -> bool {
        self.lookahead(|p| {
            p.qualified_name();
            if p.at(T::Lt) {
                p.type_args(false);
            }
            p.at(T::LBrace)
        })
    }

    fn struct_literal(&mut self) -> ExprKind {
        let name = self.qualified_name();
        let type_args = if self.at(T::Lt) {
            self.type_args(false)
        } else {
            Vec::new()
        };
        let open = self.bump().span; // {
        let mut fields = Vec::new();
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            let field = self.ident();
            self.expect(T::Colon, "`:`");
            let value = self.expr();
            fields.push((field, value));
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect_close(T::RBrace, "`}`", open);
        ExprKind::Struct {
            name,
            type_args,
            fields,
        }
    }

    fn new_expr(&mut self) -> ExprKind {
        self.bump(); // new
        let start = self.start();
        let base = if let Some(primitive) = primitive(self.peek()) {
            let span = self.bump().span;
            self.ast.alloc_type(TypeKind::Primitive(primitive), span)
        } else {
            let name = self.qualified_name();
            let args = if self.at(T::Lt) {
                Some(self.type_args(true))
            } else {
                None
            };
            let span = self.span_from(start);
            self.ast.alloc_type(TypeKind::Named { name, args }, span)
        };

        // `new Player?[3]`: an array of nullable elements.
        let element = if self.at(T::Question) && self.peek_at(1) == T::LBracket {
            self.bump();
            let span = self.span_from(start);
            self.ast.alloc_type(TypeKind::Nullable(base), span)
        } else {
            base
        };
        if self.at(T::LBracket) {
            let open = self.bump().span;
            let len = self.expr();
            self.expect_close(T::RBracket, "`]`", open);
            let mut extra_dims = 0;
            while self.at(T::LBracket) && self.peek_at(1) == T::RBracket {
                self.bump();
                self.bump();
                extra_dims += 1;
            }
            return ExprKind::NewArray {
                element,
                len,
                extra_dims,
            };
        }

        let args = if self.at(T::LParen) {
            self.args()
        } else {
            self.expected("`(` or `[` after the type in `new`");
            Vec::new()
        };
        let body = if self.at(T::LBrace) {
            Some(self.class_body(None))
        } else {
            None
        };
        ExprKind::New {
            ty: base,
            args,
            body,
        }
    }
}

fn primitive(kind: T) -> Option<PrimitiveType> {
    Some(match kind {
        T::Keyword(K::Void) => PrimitiveType::Void,
        T::Keyword(K::Boolean) => PrimitiveType::Boolean,
        T::Keyword(K::Byte) => PrimitiveType::Byte,
        T::Keyword(K::Short) => PrimitiveType::Short,
        T::Keyword(K::Integer) => PrimitiveType::Integer,
        T::Keyword(K::Long) => PrimitiveType::Long,
        T::Keyword(K::Ubyte) => PrimitiveType::Ubyte,
        T::Keyword(K::Ushort) => PrimitiveType::Ushort,
        T::Keyword(K::Uinteger) => PrimitiveType::Uinteger,
        T::Keyword(K::Ulong) => PrimitiveType::Ulong,
        T::Keyword(K::Isize) => PrimitiveType::Isize,
        T::Keyword(K::Usize) => PrimitiveType::Usize,
        T::Keyword(K::Float) => PrimitiveType::Float,
        T::Keyword(K::Double) => PrimitiveType::Double,
        T::Keyword(K::Character) => PrimitiveType::Character,
        T::Keyword(K::String) => PrimitiveType::String,
        _ => return None,
    })
}
