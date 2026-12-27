//! Referenceable Lynx (`.r.lynx`, Specification §19.7): what a module offers, without its
//! code. Editors show it for go to definition into packages and the standard library.
//!
//! The text is made of pieces of the module's source: its exported declarations and their
//! visible members, with their documentation, and `;` where a body was. So every position
//! in a declaration maps to the source, and back.

use std::collections::HashSet;

use lynx_diagnostics::{FileId, Span};

use crate::ast::{
    Decl, Export, ExprKind, Function, Import, ImportKind, Item, Member, Modifier, Modifiers,
    Module, TypeDecl, UnaryOp, VarDecl,
};
use crate::{TokenKind, lex};

/// The extension of a Referenceable Lynx file.
pub const REFERENCE_SUFFIX: &str = ".r.lynx";

/// The page that explains a declaration of the standard library: of `name` in `module`
/// (`lynx:collections`), or of the member `name` of `owner`. Constructors, fields, and enum
/// constants are parts of their type's page.
pub fn library_page(module: &str, owner: Option<(&str, bool)>, name: &str) -> String {
    let module = module.strip_prefix("lynx:").unwrap_or(module);
    let base = format!("https://docs.lynxlang.dev/std/{module}");
    match owner {
        None => format!("{base}/{name}"),
        Some((owner, true)) => format!("{base}/{owner}/{name}"),
        Some((owner, false)) if owner == name => format!("{base}/{owner}#constructor"),
        Some((owner, false)) => format!("{base}/{owner}#{name}"),
    }
}

/// A module's Referenceable Lynx.
#[derive(Clone, Debug, Default)]
pub struct Reference {
    pub text: String,
    /// In the order of both texts, except that imports come first in the reference.
    pieces: Vec<Piece>,
}

/// A part of the source that is in the reference as it was written.
#[derive(Clone, Copy, Debug)]
struct Piece {
    at: u32,
    source: u32,
    len: u32,
}

impl Reference {
    /// Where the source has what is at `offset` in the reference.
    pub fn to_source(&self, offset: u32) -> Option<u32> {
        self.pieces
            .iter()
            .find(|p| p.at <= offset && offset <= p.at + p.len)
            .map(|p| p.source + (offset - p.at))
    }

    /// Where the reference has a range of the source, when it has all of it.
    pub fn to_reference(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        self.pieces
            .iter()
            .find(|p| p.source <= start && end <= p.source + p.len)
            .map(|p| (p.at + (start - p.source), p.at + (end - p.source)))
    }

    fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn copy(&mut self, source: &str, start: u32, end: u32) {
        self.pieces.push(Piece {
            at: self.text.len() as u32,
            source: start,
            len: end - start,
        });
        self.text.push_str(&source[start as usize..end as usize]);
    }
}

/// Writes the reference of the module in `file`, whose contents are `text`. `name` is what
/// programs import it as, such as `text` or `lynx:collections`.
pub fn reference(module: &Module, file: FileId, text: &str, name: &str) -> Reference {
    let mut head = Reference::default();
    head.push(&format!(
        "// Referenceable Lynx: what \"{name}\" offers, without its code.\n// Lynx wrote this file; changing it does nothing.\n"
    ));
    let Some(unit) = module.units.iter().find(|unit| unit.file == file) else {
        return head;
    };
    let mut writer = Writer {
        module,
        library: name.starts_with("lynx:").then_some(name),
        source: text,
        tokens: lex(file, text)
            .tokens
            .iter()
            .map(|token| (token.kind, token.span))
            .collect(),
        out: Reference::default(),
    };
    for item in &module.items[unit.items.clone()] {
        writer.item(item);
    }
    let body = writer.out;
    let used: HashSet<&str> = body
        .text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .collect();
    let mut first = true;
    for import in unit.imports.iter().filter(|import| uses(import, &used)) {
        if std::mem::take(&mut first) {
            head.push("\n");
        }
        head.copy(text, import.span.start, import.span.end);
        head.push("\n");
    }
    let shift = head.text.len() as u32;
    head.text.push_str(&body.text);
    head.pieces.extend(body.pieces.iter().map(|p| Piece {
        at: p.at + shift,
        ..*p
    }));
    head
}

/// Whether an import brings in one of the names in `used`.
fn uses(import: &Import, used: &HashSet<&str>) -> bool {
    match &import.kind {
        ImportKind::SideEffect => false,
        ImportKind::Default(name) | ImportKind::Namespace(name) => {
            used.contains(name.name.as_str())
        }
        ImportKind::Named(specs) => specs
            .iter()
            .any(|s| used.contains(s.alias.as_ref().unwrap_or(&s.name).name.as_str())),
    }
}

struct Writer<'a> {
    module: &'a Module,
    /// The name of a module of the standard library, which has pages to link to.
    library: Option<&'a str>,
    source: &'a str,
    tokens: Vec<(TokenKind, Span)>,
    out: Reference,
}

impl Writer<'_> {
    fn item(&mut self, item: &Item) {
        let decl = match item {
            Item::ReExport { span, .. } => {
                self.out.push("\n");
                self.out.copy(self.source, span.start, span.end);
                self.out.push("\n");
                return;
            }
            Item::Decl {
                export: Export::None,
                ..
            } => return,
            Item::Decl { decl, .. } => decl,
        };
        let name = match decl {
            Decl::Function(f) => &f.name,
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => &d.name,
            Decl::Enum(e) => &e.name,
            Decl::Annotation(a) => &a.name,
            Decl::Variable(v) => &v.name,
        };
        // Names with `__` belong to the compiler (Specification §5.3).
        if name.name.starts_with("__") {
            return;
        }
        self.out.push("\n");
        if let Some(library) = self.library {
            let page = library_page(library, None, &name.name);
            self.out.push(&format!("// {page}\n"));
        }
        self.doc(decl.modifiers(), "");
        let start = self.export_start(item.start());
        match decl {
            Decl::Function(f) => self.function(start, f),
            Decl::Class(d) => self.type_decl(start, d, false, false),
            Decl::Interface(d) => self.type_decl(start, d, true, false),
            Decl::Struct(d) => self.type_decl(start, d, true, true),
            Decl::Enum(e) => self.out.copy(self.source, start, e.span.end),
            Decl::Annotation(a) => self.out.copy(self.source, start, a.span.end),
            Decl::Variable(v) => self.variable(start, v, false),
        }
        self.out.push("\n");
    }

    /// `start`, or where the `export` or `export default` before it starts.
    fn export_start(&self, start: u32) -> u32 {
        let mut before = self.source[..start as usize].trim_end();
        before = before.strip_suffix("default").map_or(before, str::trim_end);
        match before.strip_suffix("export") {
            Some(rest) => rest.len() as u32,
            None => start,
        }
    }

    fn doc(&mut self, modifiers: &Modifiers, indent: &str) {
        if let Some(doc) = modifiers.doc {
            self.out.push(indent);
            self.out.copy(self.source, doc.start, doc.end);
            self.out.push("\n");
        }
    }

    /// Where the last token before `offset` ends: comments there are left out.
    fn token_end_before(&self, offset: u32) -> u32 {
        self.tokens
            .iter()
            .map(|(_, span)| span.end)
            .take_while(|&end| end <= offset)
            .last()
            .unwrap_or(offset)
    }

    fn function(&mut self, start: u32, function: &Function) {
        let end = match &function.body {
            Some(body) => body.span.start,
            // Without its `;`.
            None => self.source[..function.span.end as usize]
                .trim_end_matches(';')
                .len() as u32,
        };
        let end = self.token_end_before(end);
        self.out.copy(self.source, start, end);
        self.out.push(";");
    }

    /// `defaults`: a struct's field, whose initializer a literal of the struct can rely on.
    fn variable(&mut self, start: u32, variable: &VarDecl, defaults: bool) {
        // A constant's value is part of what it is; other initializers are code.
        let constant = (defaults || variable.modifiers.has(Modifier::Final))
            && variable.init.is_some_and(|init| self.is_literal(init));
        if constant || variable.init.is_none() {
            self.out.copy(self.source, start, variable.span.end);
            if !self.out.text.ends_with(';') {
                self.out.push(";");
            }
        } else {
            self.out.copy(self.source, start, variable.name.span.end);
            self.out.push(";");
        }
    }

    fn is_literal(&self, expr: crate::ast::ExprId) -> bool {
        match &self.module.ast[expr].kind {
            ExprKind::Literal(_) => true,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => self.is_literal(*operand),
            _ => false,
        }
    }

    /// A class, interface, or struct with the members other code can use. Members are
    /// private by default in classes, and public in interfaces and structs.
    fn type_decl(&mut self, start: u32, decl: &TypeDecl, public: bool, is_struct: bool) {
        let brace = self
            .tokens
            .iter()
            .find(|(kind, span)| *kind == TokenKind::LBrace && span.start >= decl.name.span.end)
            .map_or(decl.span.end, |(_, span)| span.start);
        let end = self.token_end_before(brace);
        self.out.copy(self.source, start, end);
        self.out.push("\n{\n");
        let mut hidden_fields = false;
        let mut previous_was_field = None;
        for member in &decl.members {
            let modifiers = match member {
                Member::Field(f) => &f.modifiers,
                Member::Method(m) => &m.modifiers,
                Member::Constructor(c) => &c.modifiers,
            };
            let visible = modifiers.has(Modifier::Public)
                || modifiers.has(Modifier::Protected)
                || (public && !modifiers.has(Modifier::Private));
            let is_field = matches!(member, Member::Field(_));
            if !visible {
                hidden_fields |= is_field && !modifiers.has(Modifier::Static);
                continue;
            }
            // Plain fields stay together.
            let plain = is_field && modifiers.doc.is_none();
            if previous_was_field.is_some_and(|previous| !(previous && plain)) {
                self.out.push("\n");
            }
            previous_was_field = Some(is_field);
            // Fields and constructors are on the type's own page.
            if let (Some(library), Member::Method(m)) = (self.library, member)
                && !m.name.name.starts_with("__")
            {
                let page = library_page(library, Some((&decl.name.name, true)), &m.name.name);
                self.out.push(&format!("    // {page}\n"));
            }
            self.doc(modifiers, "    ");
            self.out.push("    ");
            let span = member.span();
            let start = modifiers
                .annotations
                .first()
                .map_or(span.start, |a| a.span.start.min(span.start));
            match member {
                Member::Field(f) => self.variable(start, f, is_struct),
                Member::Method(m) => self.function(start, m),
                Member::Constructor(c) => {
                    let end = self.token_end_before(c.body.span.start);
                    self.out.copy(self.source, start, end);
                    self.out.push(";");
                }
            }
            self.out.push("\n");
        }
        if hidden_fields && public {
            // It cannot be written as a literal (Specification §13.1), which matters to users.
            self.out.push("    // It also has private fields.\n");
        }
        self.out.push("}");
    }
}
