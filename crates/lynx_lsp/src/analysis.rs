//! What the server knows about one open file: the front end's results for its current
//! text, and the queries the editor asks (T22.4).

use std::panic::AssertUnwindSafe;
use std::path::Path;

use lynx_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use lynx_sema::types::TyKind;
use lynx_sema::{BuiltinMethod, Checked, FnKind, Resolution};
use lynx_syntax::Keyword;
use lynx_syntax::ast::{Decl, ExprKind, Item, Member, Module, TypeKind};

pub struct Analysis {
    pub sources: SourceMap,
    /// The open file.
    pub file: FileId,
    pub module: Module,
    /// The type checker's results; also after syntax errors, which the parser recovers from.
    pub checked: Option<Checked>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks `text`, the open file at `path`, with the modules it imports read from disk,
/// and the `packages` its project can import.
pub fn analyze(path: &Path, text: &str, packages: &lynx_driver::Packages) -> Analysis {
    let loaded = lynx_driver::load_program_from(path, text.as_bytes().to_vec(), packages);
    let mut diagnostics = loaded.parsed.diagnostics;
    let parsed_cleanly = !diagnostics.iter().any(Diagnostic::is_error);
    diagnostics.extend(loaded.unresolved);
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
        module,
        checked,
        diagnostics,
    }
}

/// A completion: what to insert, and what it is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    /// The type or signature, when known.
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompletionKind {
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
}

impl Analysis {
    pub fn text(&self) -> &str {
        self.sources.file(self.file).text()
    }

    fn here(&self, span: Span, offset: u32) -> bool {
        span.file == self.file && span.start <= offset && offset <= span.end
    }

    /// The span of the name an expression with a resolution stands for.
    fn name_span(&self, expr: lynx_syntax::ast::ExprId) -> Span {
        let node = &self.module.ast[expr];
        match &node.kind {
            ExprKind::Name { name, .. } | ExprKind::Member { name, .. } => name.span,
            ExprKind::New { ty, .. } => self.module.ast[*ty].span,
            _ => node.span,
        }
    }

    /// Where the name at `offset` is declared.
    pub fn definition(&self, offset: u32) -> Option<Span> {
        let checked = self.checked.as_ref()?;
        let mut best: Option<(u32, Span)> = None;
        let mut consider = |span: Span, target: Option<Span>| {
            if let Some(target) = target
                && self.here(span, offset)
                && best.is_none_or(|(len, _)| span.end - span.start < len)
            {
                best = Some((span.end - span.start, target));
            }
        };
        for (&expr, resolution) in &checked.resolutions {
            consider(
                self.name_span(expr),
                self.resolution_span(checked, resolution),
            );
        }
        for (&ty, &resolved) in &checked.resolved_types {
            let node = &self.module.ast[ty];
            if matches!(node.kind, TypeKind::Named { .. }) {
                let target = self.type_span(checked, resolved);
                let name = match &node.kind {
                    TypeKind::Named { name, .. } => name.span,
                    _ => node.span,
                };
                consider(name, target);
            }
        }
        best.map(|(_, target)| target)
    }

    fn resolution_span(&self, checked: &Checked, resolution: &Resolution) -> Option<Span> {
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

    fn enum_constant_span(&self, enum_name: Span, ordinal: u32) -> Option<Span> {
        self.module.items.iter().find_map(|item| match item {
            Item::Decl {
                decl: Decl::Enum(e),
                ..
            } if e.name.span == enum_name => e.constants.get(ordinal as usize).map(|c| c.span),
            _ => None,
        })
    }

    fn type_span(&self, checked: &Checked, ty: lynx_sema::types::Ty) -> Option<Span> {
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

    /// What to show for the name or expression at `offset`, as Lynx code.
    pub fn hover(&self, offset: u32) -> Option<(Span, String)> {
        let checked = self.checked.as_ref()?;
        let types = &checked.types;
        let mut best: Option<(Span, String)> = None;
        let mut consider = |span: Span, text: String| {
            if self.here(span, offset)
                && best
                    .as_ref()
                    .is_none_or(|(b, _)| span.end - span.start < b.end - b.start)
            {
                best = Some((span, text));
            }
        };
        // Declarations, by their names.
        for local in &checked.locals {
            consider(
                local.span,
                format!("{} {}", types.display(local.ty), local.name),
            );
        }
        for global in &checked.globals {
            consider(
                global.span,
                format!("{} {}", types.display(global.ty), global.name),
            );
        }
        for (index, function) in checked.functions.iter().enumerate() {
            if !function.implicit {
                consider(function.span, self.signature(checked, index));
            }
        }
        for def in &checked.defs {
            consider(def.span, self.describe_type(checked, def.ty));
            for field in &def.fields {
                consider(
                    field.span,
                    format!("{} {}", types.display(field.ty), field.name),
                );
            }
        }
        for info in &checked.enums {
            consider(info.span, format!("enum {}", info.name));
        }
        // Uses of names: what they refer to.
        for (&expr, resolution) in &checked.resolutions {
            if let Some(text) = self.describe(checked, resolution) {
                consider(self.name_span(expr), text);
            }
        }
        // Other expressions: their types.
        for (&expr, &ty) in &checked.expr_types {
            consider(self.module.ast[expr].span, types.display(ty));
        }
        for (&ty, &resolved) in &checked.resolved_types {
            consider(
                self.module.ast[ty].span,
                self.describe_type(checked, resolved),
            );
        }
        best
    }

    /// What a resolved name is, as a declaration would say it.
    fn describe(&self, checked: &Checked, resolution: &Resolution) -> Option<String> {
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
    fn describe_type(&self, checked: &Checked, ty: lynx_sema::types::Ty) -> String {
        let shown = checked.types.display(ty);
        match checked.types.kind(ty) {
            TyKind::Class { .. } => format!("class {shown}"),
            TyKind::Struct { .. } => format!("struct {shown}"),
            TyKind::Interface { .. } => format!("interface {shown}"),
            TyKind::Enum { .. } => format!("enum {shown}"),
            _ => shown,
        }
    }

    fn signature(&self, checked: &Checked, index: usize) -> String {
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

    /// Completions at `offset`: members after a `.`, else the names in scope and keywords.
    pub fn completions(&self, offset: u32) -> Vec<Completion> {
        let text = self.text();
        let offset = (offset as usize).min(text.len());
        let word_start = text[..offset]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .map_or(0, |at| at + 1);
        let before = text[..word_start].trim_end();
        let mut items = match before.strip_suffix('.') {
            Some(receiver) => self.member_completions(receiver.trim_end().len() as u32),
            None => self.scope_completions(word_start as u32),
        };
        items.sort();
        items.dedup_by(|a, b| a.label == b.label);
        items
    }

    fn member_completions(&self, receiver_end: u32) -> Vec<Completion> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        // The outermost expression that ends right before the dot.
        let receiver = checked
            .expr_types
            .iter()
            .filter(|(expr, _)| {
                let span = self.module.ast[**expr].span;
                span.file == self.file && span.end == receiver_end
            })
            .min_by_key(|(expr, _)| self.module.ast[**expr].span.start);
        if let Some((_, &ty)) = receiver {
            return self.members(checked, ty);
        }
        // `Name.` where the name is a type: its static members, or an enum's constants.
        let text = self.text();
        let name_start = text[..receiver_end as usize]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .map_or(0, |at| at + 1);
        let name = &text[name_start..receiver_end as usize];
        let mut items = Vec::new();
        if let Some(info) = checked.enums.iter().find(|e| e.name == name) {
            items.extend(info.constants.iter().map(|constant| Completion {
                label: constant.clone(),
                kind: CompletionKind::EnumMember,
                detail: Some(info.name.clone()),
            }));
        }
        if let Some(def) = checked.defs.iter().find(|d| d.name == name) {
            for (field, &global) in &def.statics {
                items.push(Completion {
                    label: field.clone(),
                    kind: CompletionKind::Field,
                    detail: Some(checked.types.display(checked.globals[global.0 as usize].ty)),
                });
            }
            for (method, overloads) in &def.methods {
                if let Some(&id) = overloads
                    .iter()
                    .find(|id| checked.functions[id.0 as usize].kind == FnKind::Static)
                {
                    items.push(Completion {
                        label: method.clone(),
                        kind: CompletionKind::Method,
                        detail: Some(self.signature(checked, id.0 as usize)),
                    });
                }
            }
        }
        items
    }

    /// The fields and methods of a value of type `ty`.
    fn members(&self, checked: &Checked, ty: lynx_sema::types::Ty) -> Vec<Completion> {
        let builtin = |names: &[(&'static str, BuiltinMethod)]| {
            names
                .iter()
                .map(|(name, _)| Completion {
                    label: name.to_string(),
                    kind: CompletionKind::Method,
                    detail: None,
                })
                .collect()
        };
        match checked.types.kind(ty) {
            TyKind::Primitive(p) => builtin(BuiltinMethod::of(*p)),
            TyKind::Enum { .. } => builtin(&BuiltinMethod::ENUM),
            TyKind::Nullable(inner) => self.members(checked, *inner),
            TyKind::Class { id, .. } | TyKind::Struct { id, .. } | TyKind::Interface { id, .. } => {
                let mut items = Vec::new();
                let mut pending = vec![*id as usize];
                let mut seen = Vec::new();
                while let Some(def) = pending.pop() {
                    if seen.contains(&def) {
                        continue;
                    }
                    seen.push(def);
                    let info = &checked.defs[def];
                    for field in &info.fields {
                        items.push(Completion {
                            label: field.name.clone(),
                            kind: CompletionKind::Field,
                            detail: Some(checked.types.display(field.ty)),
                        });
                    }
                    for (name, overloads) in &info.methods {
                        if let Some(&id) = overloads
                            .iter()
                            .find(|id| checked.functions[id.0 as usize].kind != FnKind::Static)
                        {
                            items.push(Completion {
                                label: name.clone(),
                                kind: CompletionKind::Method,
                                detail: Some(self.signature(checked, id.0 as usize)),
                            });
                        }
                    }
                    pending.extend(info.parent.map(|p| p.0 as usize));
                    pending.extend(info.interfaces.iter().map(|i| i.0 as usize));
                }
                items
            }
            _ => Vec::new(),
        }
    }

    fn scope_completions(&self, offset: u32) -> Vec<Completion> {
        let mut items: Vec<Completion> = Keyword::ALL
            .iter()
            .map(|keyword| Completion {
                label: keyword.as_str().to_string(),
                kind: CompletionKind::Keyword,
                detail: None,
            })
            .collect();
        let Some(checked) = &self.checked else {
            return items;
        };
        let types = &checked.types;
        // What this file declares, and what every program sees from lynx:core, without
        // the core library's internals (`__eventLoop`, the `lynx_*` natives).
        let core = self.module.core;
        let visible = |span: Span, name: &str| {
            span.file == self.file
                || (Some(span.file) == core
                    && !name.starts_with("__")
                    && !name.starts_with("lynx_"))
        };
        // Locals of the function around `offset`, declared before it.
        if let Some(body) = self.enclosing_function(offset) {
            for local in &checked.locals {
                if local.span.file == self.file
                    && body.start <= local.span.start
                    && local.span.end <= offset
                    && local.name != "this"
                {
                    items.push(Completion {
                        label: local.name.clone(),
                        kind: CompletionKind::Variable,
                        detail: Some(types.display(local.ty)),
                    });
                }
            }
        }
        for global in &checked.globals {
            if global.owner.is_none() && visible(global.span, &global.name) {
                items.push(Completion {
                    label: global.name.clone(),
                    kind: CompletionKind::Variable,
                    detail: Some(types.display(global.ty)),
                });
            }
        }
        for (index, function) in checked.functions.iter().enumerate() {
            if function.kind == FnKind::Function
                && !function.implicit
                && visible(function.span, &function.name)
            {
                items.push(Completion {
                    label: function.name.clone(),
                    kind: CompletionKind::Function,
                    detail: Some(self.signature(checked, index)),
                });
            }
        }
        for def in &checked.defs {
            if visible(def.span, &def.name) && !def.name.contains('$') {
                items.push(Completion {
                    label: def.name.clone(),
                    kind: match def.kind {
                        lynx_sema::DefKind::Struct => CompletionKind::Struct,
                        lynx_sema::DefKind::Class => CompletionKind::Class,
                        lynx_sema::DefKind::Interface => CompletionKind::Interface,
                    },
                    detail: None,
                });
            }
        }
        for info in &checked.enums {
            if visible(info.span, &info.name) {
                items.push(Completion {
                    label: info.name.clone(),
                    kind: CompletionKind::Enum,
                    detail: None,
                });
            }
        }
        // Names imported into this file.
        for import in &self.module.imports {
            if let lynx_syntax::ast::ImportKind::Named(specs) = &import.kind {
                for spec in specs {
                    let name = spec.alias.as_ref().unwrap_or(&spec.name);
                    if !items.iter().any(|item| item.label == name.name) {
                        items.push(Completion {
                            label: name.name.clone(),
                            kind: CompletionKind::Class,
                            detail: None,
                        });
                    }
                }
            }
        }
        items
    }

    /// The span of the function, method, or constructor of this file around `offset`.
    fn enclosing_function(&self, offset: u32) -> Option<Span> {
        let inside =
            |span: Span| span.file == self.file && span.start <= offset && offset <= span.end;
        for item in &self.module.items {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            match decl {
                Decl::Function(function) if inside(function.span) => return Some(function.span),
                Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d) if inside(d.span) => {
                    return d
                        .members
                        .iter()
                        .map(Member::span)
                        .find(|span| inside(*span));
                }
                _ => {}
            }
        }
        None
    }
}
