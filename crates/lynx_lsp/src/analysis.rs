//! What the server knows about one open file: the front end's results for its current
//! text, and the queries the editor asks (T22.4).

use std::panic::AssertUnwindSafe;
use std::path::Path;

use lynx_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use lynx_sema::types::TyKind;
use lynx_sema::{Checked, FnKind, Resolution};
use lynx_syntax::ast::{Decl, ExprKind, Item, Member, Module};

pub struct Analysis {
    pub sources: SourceMap,
    /// The open file.
    pub file: FileId,
    pub module: Module,
    /// The type checker's results; also after syntax errors, which the parser recovers from.
    pub checked: Option<Checked>,
    pub diagnostics: Vec<Diagnostic>,
    /// It has syntax errors.
    pub broken: bool,
    /// It has annotation processors, which only run without syntax errors.
    pub processors: bool,
    /// The documentation comment of each declaration, by the span of its name.
    pub(crate) docs: std::collections::HashMap<Span, Span>,
    pub(crate) uses: std::cell::OnceCell<Vec<(Span, Span)>>,
}

/// Checks `text`, the open file at `path`, with the modules it imports read from disk,
/// and the `packages` its project can import.
pub fn analyze(path: &Path, text: &str, packages: &lynx_driver::Packages) -> Analysis {
    analyze_with(path, text, packages, std::collections::HashMap::new())
}

/// Like [`analyze`], with `texts` instead of what other open files have on disk.
pub fn analyze_with(
    path: &Path,
    text: &str,
    packages: &lynx_driver::Packages,
    texts: std::collections::HashMap<std::path::PathBuf, String>,
) -> Analysis {
    let loaded = lynx_driver::load_program_with(path, text.as_bytes().to_vec(), packages, texts);
    let mut diagnostics = loaded.parsed.diagnostics;
    let parsed_cleanly = !diagnostics.iter().any(Diagnostic::is_error);
    diagnostics.extend(loaded.unresolved);
    let processors = loaded.compiler.is_some();
    let module = loaded.parsed.module;
    let options = lynx_sema::Options {
        require_main: false,
    };
    // Half-typed code can reach corners the checker was not written for; a panic there
    // costs the answers, not the server.
    let checked = std::panic::catch_unwind(AssertUnwindSafe(|| {
        lynx_sema::check_module(&module, options)
    }))
    .ok();
    if parsed_cleanly && let Some(checked) = &checked {
        diagnostics.extend(checked.diagnostics.iter().cloned());
    }
    Analysis {
        sources: loaded.sources,
        file: module.file,
        docs: doc_spans(&module),
        uses: std::cell::OnceCell::new(),
        module,
        checked,
        diagnostics,
        broken: !parsed_cleanly,
        processors,
    }
}

/// Each documented declaration's name span, with its comment's span.
fn doc_spans(module: &Module) -> std::collections::HashMap<Span, Span> {
    let mut out = std::collections::HashMap::new();
    let mut add = |name: Span, doc: Option<Span>| {
        if let Some(doc) = doc {
            out.insert(name, doc);
        }
    };
    for item in &module.items {
        let Item::Decl { decl, .. } = item else {
            continue;
        };
        match decl {
            Decl::Function(f) => add(f.name.span, f.modifiers.doc),
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                add(d.name.span, d.modifiers.doc);
                for member in &d.members {
                    match member {
                        Member::Field(f) => add(f.name.span, f.modifiers.doc),
                        Member::Method(m) => add(m.name.span, m.modifiers.doc),
                        Member::Constructor(c) => add(c.name.span, c.modifiers.doc),
                    }
                }
            }
            Decl::Enum(e) => {
                add(e.name.span, e.modifiers.doc);
                for (constant, doc) in e.constants.iter().zip(&e.constant_docs) {
                    add(constant.span, *doc);
                }
            }
            Decl::Annotation(a) => add(a.name.span, a.modifiers.doc),
            Decl::Variable(v) => add(v.name.span, v.modifiers.doc),
        }
    }
    out
}

/// A completion: what to insert, and what it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    /// The type or signature, when known.
    pub detail: Option<String>,
    /// Its documentation comment, as Markdown.
    pub documentation: Option<String>,
    /// The text it replaces, when not the word before the cursor (module paths).
    pub replace: Option<(u32, u32)>,
    /// An import to add with it: the offset to insert at, and the text (auto-import).
    pub import: Option<(u32, String)>,
    /// What to insert, when not the label.
    pub insert: Option<String>,
    /// It is called: insert parentheses, with the cursor in them when it takes arguments.
    pub call: Option<bool>,
    /// The type of the value, or of what a call returns.
    pub ty: Option<lynx_sema::types::Ty>,
    /// Whether that type is the one wanted here.
    pub fits: bool,
    /// How near its declaration is: 0 is a local variable.
    pub rank: u8,
    /// How many more functions have the name.
    pub overloads: u32,
}

/// What a hover shows: a declaration or type as Lynx code, and its documentation.
pub struct HoverInfo {
    pub span: Span,
    pub code: String,
    /// Markdown.
    pub documentation: Option<String>,
    /// The page of the docs about it, in the standard library.
    pub page: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionKind {
    #[default]
    Variable,
    Function,
    Field,
    Method,
    Class,
    Struct,
    Interface,
    Enum,
    EnumMember,
    Keyword,
    Module,
    File,
    TypeParameter,
}

impl Analysis {
    pub fn text(&self) -> &str {
        self.sources.file(self.file).text()
    }

    /// The documentation of the declaration whose name is at `name`, as Markdown.
    pub fn documentation(&self, name: Span) -> Option<String> {
        let doc = self.module.docs.get(self.docs.get(&name)?)?;
        let markdown = doc.to_markdown();
        (!markdown.is_empty()).then_some(markdown)
    }

    /// The page of the docs about the standard library's declaration whose name is at `name`.
    pub fn library_page(&self, name: Span) -> Option<String> {
        let unit = self.module.units.iter().find(|u| u.file == name.file)?;
        if !self.is_library(unit.file) {
            return None;
        }
        // `lynx:core` is built in; the other modules are files.
        let path = Path::new(self.sources.file(unit.file).name());
        let stem = path.file_stem()?.to_string_lossy().into_owned();
        let page = |owner, name: &str| Some(lynx_syntax::library_page(&stem, owner, name));
        for item in &self.module.items[unit.items.clone()] {
            let Item::Decl { export, decl } = item else {
                continue;
            };
            if *export == lynx_syntax::ast::Export::None {
                continue;
            }
            let (declared, ..) = crate::features::declared(decl);
            if crate::features::decl_name_span(decl) == name {
                return page(None, declared);
            }
            match decl {
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    for member in &d.members {
                        let (at, method) = match member {
                            Member::Field(f) => (&f.name, false),
                            Member::Method(m) => (&m.name, true),
                            Member::Constructor(c) => (&c.name, false),
                        };
                        if at.span == name {
                            return page(Some((declared, method)), &at.name);
                        }
                    }
                }
                Decl::Enum(e) => {
                    if let Some(constant) = e.constants.iter().find(|c| c.span == name) {
                        return page(Some((declared, false)), &constant.name);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Where an editor shows something: generated code is in no file, so its place is the
    /// declaration it was generated for.
    pub(crate) fn origin(&self, mut span: Span) -> Span {
        while let Some(from) = self.module.generated.get(&span.file) {
            span = from.span;
        }
        span
    }

    pub(crate) fn here(&self, span: Span, offset: u32) -> bool {
        span.file == self.file && span.start <= offset && offset <= span.end
    }

    /// The span of the name an expression with a resolution stands for.
    pub(crate) fn name_span(&self, expr: lynx_syntax::ast::ExprId) -> Span {
        let node = &self.module.ast[expr];
        match &node.kind {
            ExprKind::Name { name, .. } | ExprKind::Member { name, .. } => name.span,
            ExprKind::New { ty, .. } => self.module.ast[*ty].span,
            _ => node.span,
        }
    }

    /// Where the name at `offset` is declared.
    pub fn definition(&self, offset: u32) -> Option<Span> {
        if let Some((_, target)) = self.import_target(offset) {
            return Some(target);
        }
        let mut best: Option<(u32, Span)> = None;
        let mut consider = |span: Span, target: Option<Span>| {
            if let Some(target) = target
                && self.here(span, offset)
                && best.is_none_or(|(len, _)| span.end - span.start < len)
            {
                best = Some((span.end - span.start, target));
            }
        };
        for &(at, target) in self.uses() {
            consider(at, Some(target));
        }
        best.map(|(_, target)| target)
    }

    pub(crate) fn resolution_span(
        &self,
        checked: &Checked,
        resolution: &Resolution,
    ) -> Option<Span> {
        Some(match *resolution {
            Resolution::Local(id) => checked.locals[id.0 as usize].span,
            Resolution::Global(id) => checked.globals[id.0 as usize].span,
            Resolution::Function(id) => checked.functions[id.0 as usize].span,
            Resolution::Field(def, index) => {
                checked.defs[def.0 as usize].fields[index as usize].span
            }
            Resolution::EnumConstant(id, ordinal) => {
                self.enum_constant_span(checked.enums[id.0 as usize].span, ordinal)?
            }
            Resolution::Intrinsic(_) | Resolution::Method(_) => return None,
        })
    }

    pub(crate) fn enum_constant_span(&self, enum_name: Span, ordinal: u32) -> Option<Span> {
        self.module.items.iter().find_map(|item| match item {
            Item::Decl {
                decl: Decl::Enum(e),
                ..
            } if e.name.span == enum_name => e.constants.get(ordinal as usize).map(|c| c.span),
            _ => None,
        })
    }

    pub(crate) fn type_span(&self, checked: &Checked, ty: lynx_sema::types::Ty) -> Option<Span> {
        match checked.types.kind(ty) {
            TyKind::Class { id, .. } | TyKind::Struct { id, .. } | TyKind::Interface { id, .. } => {
                Some(checked.defs[*id as usize].span)
            }
            TyKind::Enum { id, .. } => Some(checked.enums[*id as usize].span),
            TyKind::Param { id, .. } => Some(checked.type_params[*id as usize].span),
            TyKind::Nullable(inner) | TyKind::Array(inner) => self.type_span(checked, *inner),
            _ => None,
        }
    }

    /// What to show for the name or expression at `offset`: Lynx code, and the
    /// documentation of the declaration it is or refers to.
    pub fn hover(&self, offset: u32) -> Option<HoverInfo> {
        let checked = self.checked.as_ref()?;
        // An imported name: what it imports.
        if let Some((span, target)) = self.import_target(offset) {
            return Some(HoverInfo {
                span,
                code: self.declaration_text(checked, target)?,
                documentation: self.documentation(target),
                page: self.library_page(target),
            });
        }
        let types = &checked.types;
        // The span hovered, the code, and the name span of the declaration shown.
        let mut best: Option<(Span, String, Option<Span>)> = None;
        let mut consider = |span: Span, text: String, declared: Option<Span>| {
            if self.here(span, offset)
                && best
                    .as_ref()
                    .is_none_or(|(b, _, _)| span.end - span.start < b.end - b.start)
            {
                best = Some((span, text, declared));
            }
        };
        // Declarations, by their names.
        // (`this` has the span of its method's name.)
        for local in checked.locals.iter().filter(|l| l.name != "this") {
            let text = format!("{} {}", types.display(local.ty), local.name);
            consider(local.span, text, None);
        }
        for global in &checked.globals {
            let text = format!("{} {}", types.display(global.ty), global.name);
            consider(global.span, text, Some(global.span));
        }
        for (index, function) in checked.functions.iter().enumerate() {
            if !function.implicit {
                let text = self.signature(checked, index);
                consider(function.span, text, Some(function.span));
            }
        }
        for def in &checked.defs {
            consider(
                def.span,
                self.describe_type(checked, def.ty),
                Some(def.span),
            );
            for field in &def.fields {
                let text = format!("{} {}", types.display(field.ty), field.name);
                consider(field.span, text, Some(field.span));
            }
        }
        for info in &checked.enums {
            consider(info.span, format!("enum {}", info.name), Some(info.span));
        }
        // Uses of names: what they refer to.
        for (&expr, resolution) in &checked.resolutions {
            if let Some(text) = self.describe(checked, resolution) {
                let declared = self.resolution_span(checked, resolution);
                consider(self.name_span(expr), text, declared);
            }
        }
        // Names in struct literals and `case`s.
        for &(at, target) in self.uses() {
            if self.here(at, offset)
                && let Some(text) = self.declaration_text(checked, target)
            {
                consider(at, text, Some(target));
            }
        }
        // Other expressions: their types.
        for (&expr, &ty) in &checked.expr_types {
            consider(self.module.ast[expr].span, types.display(ty), None);
        }
        for (&ty, &resolved) in &checked.resolved_types {
            let text = self.describe_type(checked, resolved);
            consider(
                self.module.ast[ty].span,
                text,
                self.type_span(checked, resolved),
            );
        }
        let (span, code, declared) = best?;
        Some(HoverInfo {
            span,
            code,
            documentation: declared.and_then(|name| self.documentation(name)),
            page: declared.and_then(|name| self.library_page(name)),
        })
    }

    /// What a resolved name is, as a declaration would say it.
    pub(crate) fn describe(&self, checked: &Checked, resolution: &Resolution) -> Option<String> {
        let types = &checked.types;
        Some(match *resolution {
            Resolution::Local(id) => {
                let local = &checked.locals[id.0 as usize];
                format!("{} {}", types.display(local.ty), local.name)
            }
            Resolution::Global(id) => {
                let global = &checked.globals[id.0 as usize];
                format!("{} {}", types.display(global.ty), global.name)
            }
            Resolution::Function(id) => self.signature(checked, id.0 as usize),
            Resolution::Field(def, index) => {
                let def = &checked.defs[def.0 as usize];
                let field = &def.fields[index as usize];
                format!("{} {}.{}", types.display(field.ty), def.name, field.name)
            }
            Resolution::EnumConstant(id, ordinal) => {
                let info = &checked.enums[id.0 as usize];
                format!("{}.{}", info.name, info.constants.get(ordinal as usize)?)
            }
            Resolution::Intrinsic(_) | Resolution::Method(_) => return None,
        })
    }

    /// A type, with what kind of declaration it is when it has one.
    pub(crate) fn describe_type(&self, checked: &Checked, ty: lynx_sema::types::Ty) -> String {
        let shown = checked.types.display(ty);
        match checked.types.kind(ty) {
            TyKind::Class { .. } => format!("class {shown}"),
            TyKind::Struct { .. } => format!("struct {shown}"),
            TyKind::Interface { .. } => format!("interface {shown}"),
            TyKind::Enum { .. } => format!("enum {shown}"),
            _ => shown,
        }
    }

    pub(crate) fn signature(&self, checked: &Checked, index: usize) -> String {
        let function = &checked.functions[index];
        let types = &checked.types;
        let params: Vec<String> = function.params.iter().map(|&p| types.display(p)).collect();
        let owner = function
            .owner
            .map(|def| format!("{}.", checked.defs[def.0 as usize].name))
            .unwrap_or_default();
        match function.kind {
            FnKind::Constructor => format!("{owner}{}({})", function.name, params.join(", ")),
            _ => format!(
                "{} {owner}{}({})",
                types.display(function.ret),
                function.name,
                params.join(", ")
            ),
        }
    }
}
