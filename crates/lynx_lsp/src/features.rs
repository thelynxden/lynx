//! The language server's features beyond hover, definition, and plain completion:
//! imports, signature help, references and rename, symbols, folding, semantic tokens,
//! inlay hints, and auto-import from the standard library.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lynx_diagnostics::{FileId, Span};
use lynx_sema::types::TyKind;
use lynx_sema::{Checked, FnKind, Resolution};
use lynx_syntax::ast::{Decl, Export, ImportKind, Item, Member, TypeKind, Unit};
use lynx_syntax::{Keyword, TokenKind};

use crate::analysis::{Analysis, Completion, CompletionKind};

/// A declaration that a file could import, for auto-import.
#[derive(Clone, Debug)]
pub struct StdlibExport {
    /// `lynx:collections`.
    pub module: String,
    pub name: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub documentation: Option<String>,
}

/// What every `lynx:` module but lynx:core (whose names need no import) exports.
pub fn stdlib_exports() -> Vec<StdlibExport> {
    let dir = lynx_driver::stdlib_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut modules: Vec<String> = entries
        .filter_map(|e| {
            let path = e.ok()?.path();
            (path.extension()? == "lynx")
                .then(|| path.file_stem().unwrap().to_string_lossy().into_owned())
        })
        .filter(|m| m != "core")
        .collect();
    modules.sort();
    let entry: String = modules
        .iter()
        .map(|m| format!("import \"lynx:{m}\";\n"))
        .collect();
    let loaded = lynx_driver::load_program_from(
        &dir.join("__index.lynx"),
        entry.into_bytes(),
        &lynx_driver::Packages::default(),
    );
    let module = &loaded.parsed.module;
    let mut out = Vec::new();
    for unit in &module.units {
        if !module.library.contains(&unit.file) || module.core == Some(unit.file) {
            continue;
        }
        let path = Path::new(loaded.sources.file(unit.file).name());
        let name = format!(
            "lynx:{}",
            path.file_stem().unwrap_or_default().to_string_lossy()
        );
        for item in &module.items[unit.items.clone()] {
            let Item::Decl { export, decl } = item else {
                continue;
            };
            if *export == Export::None {
                continue;
            }
            let (decl_name, kind, doc) = declared(decl);
            if decl_name.starts_with("__") {
                continue;
            }
            out.push(StdlibExport {
                module: name.clone(),
                name: decl_name.to_string(),
                kind,
                detail: lynx_syntax::print_signature(module, item).replace('\n', " "),
                documentation: doc
                    .and_then(|span| module.docs.get(&span))
                    .map(|d| d.to_markdown())
                    .filter(|d| !d.is_empty()),
            });
        }
    }
    out
}

/// What a Den project's packages export, each under the package's name.
pub fn package_exports(project: &Path, packages: &lynx_driver::Packages) -> Vec<StdlibExport> {
    let entry: String = packages
        .0
        .keys()
        .map(|name| format!("import \"{name}\";\n"))
        .collect();
    let analysis = crate::analysis::analyze(&project.join("__packages.lynx"), &entry, packages);
    let Some(unit) = analysis.own_unit() else {
        return Vec::new();
    };
    unit.imports
        .iter()
        .filter_map(|import| Some((&import.source.value, analysis.link(&import.source)?)))
        .flat_map(|(name, file)| analysis.exported(file, name))
        .collect()
}

/// What a project's own files export, as the file at `from` would import it.
pub fn project_exports(analysis: &Analysis, from: &Path) -> Vec<StdlibExport> {
    let own = lynx_driver::canonical(from);
    let Some(directory) = own.parent() else {
        return Vec::new();
    };
    let Some(entry) = analysis.own_unit() else {
        return Vec::new();
    };
    entry
        .imports
        .iter()
        .filter_map(|import| analysis.link(&import.source))
        .filter_map(|file| {
            let path = lynx_driver::canonical(Path::new(analysis.sources.file(file).name()));
            let is_test = path
                .to_string_lossy()
                .ends_with(lynx_driver::TEST_FILE_SUFFIX);
            (path != own && !is_test).then(|| (file, relative(directory, &path)))
        })
        .flat_map(|(file, specifier)| analysis.exported(file, &specifier))
        .collect()
}

/// `path` as a module specifier from a file in `directory`: `./a.lynx` or `../b/c.lynx`.
fn relative(directory: &Path, path: &Path) -> String {
    let (from, to): (Vec<_>, Vec<_>) = (
        directory.components().collect(),
        path.components().collect(),
    );
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = "../".repeat(from.len() - shared);
    let down: Vec<String> = to[shared..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    format!(
        "{}{}",
        if up.is_empty() { "./" } else { &up },
        down.join("/")
    )
}

/// A declaration's name, completion kind, and documentation comment.
pub(crate) fn declared(decl: &Decl) -> (&str, CompletionKind, Option<Span>) {
    match decl {
        Decl::Function(f) => (&f.name.name, CompletionKind::Function, f.modifiers.doc),
        Decl::Class(d) => (&d.name.name, CompletionKind::Class, d.modifiers.doc),
        Decl::Interface(d) => (&d.name.name, CompletionKind::Interface, d.modifiers.doc),
        Decl::Struct(d) => (&d.name.name, CompletionKind::Struct, d.modifiers.doc),
        Decl::Enum(e) => (&e.name.name, CompletionKind::Enum, e.modifiers.doc),
        Decl::Annotation(a) => (&a.name.name, CompletionKind::Class, a.modifiers.doc),
        Decl::Variable(v) => (&v.name.name, CompletionKind::Variable, v.modifiers.doc),
    }
}

pub(crate) fn decl_name_span(decl: &Decl) -> Span {
    match decl {
        Decl::Function(f) => f.name.span,
        Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => d.name.span,
        Decl::Enum(e) => e.name.span,
        Decl::Annotation(a) => a.name.span,
        Decl::Variable(v) => v.name.span,
    }
}

/// A symbol for the outline and workspace search.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: lsp_types::SymbolKind,
    /// The whole declaration.
    pub span: Span,
    /// Its name.
    pub name_span: Span,
    pub children: Vec<Symbol>,
}

/// One overload in signature help.
#[derive(Clone, Debug)]
pub struct Signature {
    pub label: String,
    /// Each parameter's byte range in `label`.
    pub params: Vec<(u32, u32)>,
    pub param_docs: Vec<Option<String>>,
    pub documentation: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    pub active_signature: u32,
    pub active_parameter: u32,
}

/// Semantic token types, in the order of the legend.
pub const TOKEN_TYPES: [&str; 13] = [
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "function",
    "method",
];
/// Semantic token modifiers, as bits in the order of the legend.
pub const TOKEN_MODIFIERS: [&str; 4] = ["declaration", "readonly", "static", "defaultLibrary"];
const DECLARATION: u32 = 1;
const READONLY: u32 = 2;
const STATIC: u32 = 4;
const LIBRARY: u32 = 8;

fn token_type(name: &str) -> u32 {
    TOKEN_TYPES.iter().position(|t| *t == name).unwrap() as u32
}

/// A semantic token: where, which type, and which modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemanticToken {
    pub start: u32,
    pub end: u32,
    pub kind: u32,
    pub modifiers: u32,
}

impl Analysis {
    pub(crate) fn own_unit(&self) -> Option<&Unit> {
        self.module.units.iter().find(|u| u.file == self.file)
    }

    pub(crate) fn is_library(&self, file: FileId) -> bool {
        self.module.library.contains(&file) || self.module.core == Some(file)
    }

    /// The file an import's module specifier names.
    pub(crate) fn link(&self, source: &lynx_syntax::ast::StringLit) -> Option<FileId> {
        self.module
            .links
            .get(&(source.span.file, source.span.start))
            .copied()
    }

    /// What the module in `file` exports: names with their declarations' name spans, through
    /// re-exports.
    pub(crate) fn exports_of(
        &self,
        file: FileId,
        depth: u32,
    ) -> Vec<(String, CompletionKind, Span)> {
        let Some(unit) = self.module.units.iter().find(|u| u.file == file) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in &self.module.items[unit.items.clone()] {
            match item {
                Item::Decl { export, decl } if *export != Export::None => {
                    let (name, kind, _) = declared(decl);
                    out.push((name.to_string(), kind, decl_name_span(decl)));
                }
                Item::ReExport { specs, source, .. } if depth < 8 => {
                    let Some(target) = self.link(source) else {
                        continue;
                    };
                    let theirs = self.exports_of(target, depth + 1);
                    for spec in specs {
                        if let Some((_, kind, span)) =
                            theirs.iter().find(|(n, ..)| *n == spec.name.name)
                        {
                            let name = spec.alias.as_ref().unwrap_or(&spec.name).name.clone();
                            out.push((name, *kind, *span));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// What the module in `file` exports, for auto-import from `module`.
    fn exported(&self, file: FileId, module: &str) -> Vec<StdlibExport> {
        self.exports_of(file, 0)
            .into_iter()
            .map(|(name, kind, span)| StdlibExport {
                module: module.to_string(),
                detail: self
                    .checked
                    .as_ref()
                    .and_then(|checked| self.declaration_text(checked, span))
                    .unwrap_or_default(),
                documentation: self.documentation(span),
                name,
                kind,
            })
            .collect()
    }

    /// Whether a name is in an import, not in code.
    pub fn in_import(&self, at: Span) -> bool {
        self.module.units.iter().any(|unit| {
            unit.file == at.file
                && unit
                    .imports
                    .iter()
                    .any(|i| i.span.start <= at.start && at.end <= i.span.end)
        })
    }

    pub fn in_comment(&self, offset: u32) -> bool {
        lynx_syntax::lex(self.file, self.text())
            .comments
            .iter()
            .any(|c| c.start < offset && offset < c.end)
    }

    /// The declaration an imported name in this file stands for.
    pub(crate) fn import_target(&self, offset: u32) -> Option<(Span, Span)> {
        for import in &self.own_unit()?.imports {
            let ImportKind::Named(specs) = &import.kind else {
                continue;
            };
            for spec in specs {
                if self.here(spec.name.span, offset) {
                    let target = self.link(&import.source)?;
                    let (.., span) = self
                        .exports_of(target, 0)
                        .into_iter()
                        .find(|(name, ..)| *name == spec.name.name)?;
                    return Some((spec.name.span, span));
                }
            }
        }
        None
    }

    /// Completions inside `import { ... } from "module"`: what the module exports and is
    /// not imported yet.
    pub fn import_completions(&self, offset: u32) -> Option<Vec<Completion>> {
        let checked = self.checked.as_ref();
        let unit = self.own_unit()?;
        let imports = unit.imports.iter().filter_map(|import| match &import.kind {
            ImportKind::Named(specs) => Some((specs, &import.source, import.span)),
            _ => None,
        });
        // `export { ... } from "module"`
        let exports = self.module.items[unit.items.clone()]
            .iter()
            .filter_map(|item| match item {
                Item::ReExport {
                    specs,
                    source,
                    span,
                } => Some((specs, source, *span)),
                Item::Decl { .. } => None,
            });
        for (specs, source, span) in imports.chain(exports) {
            // Up to the `}`.
            let text = self.text();
            let names = text[span.start as usize..source.span.start as usize]
                .rfind('}')
                .map_or(source.span.start, |at| span.start + at as u32);
            if !(span.start < offset && offset <= names) {
                continue;
            }
            let target = self.link(source)?;
            let listed: HashSet<&str> = specs
                .iter()
                .filter(|s| !self.here(s.name.span, offset))
                .map(|s| s.name.name.as_str())
                .collect();
            let items = self
                .exports_of(target, 0)
                .into_iter()
                .filter(|(name, ..)| !listed.contains(name.as_str()))
                .map(|(name, kind, span)| Completion {
                    detail: checked.and_then(|c| self.declaration_text(c, span)),
                    documentation: self.documentation(span),
                    label: name,
                    kind,
                    replace: None,
                    import: None,
                    ..Completion::default()
                })
                .collect();
            return Some(items);
        }
        None
    }

    /// The code a declaration's hover would show, by its name span.
    pub(crate) fn declaration_text(&self, checked: &Checked, span: Span) -> Option<String> {
        let types = &checked.types;
        // (A class's implicit constructor has the span of its name.)
        if let Some(index) = checked
            .functions
            .iter()
            .position(|f| f.span == span && !f.implicit)
        {
            return Some(self.signature(checked, index));
        }
        if let Some(def) = checked.defs.iter().find(|d| d.span == span) {
            return Some(self.describe_type(checked, def.ty));
        }
        if let Some(info) = checked.enums.iter().find(|e| e.span == span) {
            return Some(format!("enum {}", info.name));
        }
        if let Some(global) = checked.globals.iter().find(|g| g.span == span) {
            return Some(format!("{} {}", types.display(global.ty), global.name));
        }
        for def in &checked.defs {
            if let Some(field) = def.fields.iter().find(|f| f.span == span) {
                return Some(format!(
                    "{} {}.{}",
                    types.display(field.ty),
                    def.name,
                    field.name
                ));
            }
        }
        for info in &checked.enums {
            for (ordinal, constant) in info.constants.iter().enumerate() {
                if self.enum_constant_span(info.span, ordinal as u32) == Some(span) {
                    return Some(format!("{}.{constant}", info.name));
                }
            }
        }
        None
    }

    /// Completions inside the module string of an import: `lynx:` modules, Den packages,
    /// and `.lynx` files near this one.
    pub fn module_completions(
        &self,
        offset: u32,
        stdlib: &[StdlibExport],
        packages: &[String],
    ) -> Option<Vec<Completion>> {
        let text = self.text();
        let offset = (offset as usize).min(text.len());
        let line_start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
        let line = &text[line_start..offset];
        let quote = line.rfind('"')?;
        // An open string: an odd number of quotes, after `import` or `from`.
        if line.matches('"').count() % 2 == 0 {
            return None;
        }
        let before = line[..quote].trim_end();
        if !(before.ends_with("from") || before.ends_with("import")) {
            return None;
        }
        let start = (line_start + quote + 1) as u32;
        let range = Some((start, offset as u32));
        let item = |label: String, kind: CompletionKind, detail: &str| Completion {
            label,
            kind,
            detail: Some(detail.to_string()),
            documentation: None,
            replace: range,
            import: None,
            ..Completion::default()
        };
        let mut items = Vec::new();
        let mut modules: Vec<&str> = stdlib
            .iter()
            .map(|e| e.module.as_str())
            .filter(|m| m.starts_with("lynx:"))
            .collect();
        modules.sort();
        modules.dedup();
        for module in modules {
            items.push(item(
                module.to_string(),
                CompletionKind::Module,
                "standard library",
            ));
        }
        for package in packages {
            items.push(item(package.clone(), CompletionKind::Module, "package"));
        }
        let path = Path::new(self.sources.file(self.file).name());
        if let Some(dir) = path.parent() {
            let mut files = Vec::new();
            relative_modules(dir, dir, path, 0, &mut files);
            files.sort();
            for file in files {
                items.push(item(file, CompletionKind::File, "module"));
            }
        }
        Some(items)
    }

    /// Declarations of other modules that are not visible here, each with the import that
    /// brings it in.
    pub fn auto_import_completions(
        &self,
        importable: &[StdlibExport],
        visible: &HashSet<String>,
    ) -> Vec<Completion> {
        let imported: HashSet<String> = self
            .own_unit()
            .map(|u| {
                u.imports
                    .iter()
                    .filter_map(|i| match &i.kind {
                        ImportKind::Named(specs) => Some(specs),
                        _ => None,
                    })
                    .flatten()
                    .map(|s| s.alias.as_ref().unwrap_or(&s.name).name.clone())
                    .collect()
            })
            .unwrap_or_default();
        importable
            .iter()
            .filter(|e| !visible.contains(&e.name) && !imported.contains(&e.name))
            .map(|e| Completion {
                label: e.name.clone(),
                kind: e.kind,
                detail: Some(format!("{} (import from {})", e.detail, e.module)),
                documentation: e.documentation.clone(),
                replace: None,
                import: Some(self.import_edit(&e.module, &e.name)),
                call: (e.kind == CompletionKind::Function).then(|| !e.detail.ends_with("()")),
                ..Completion::default()
            })
            .collect()
    }

    /// Where and what to insert to import `name` from `module`: into an import from it, or
    /// as a new import after the others.
    pub fn import_edit(&self, module: &str, name: &str) -> (u32, String) {
        let text = self.text();
        let Some(unit) = self.own_unit() else {
            return (0, format!("import {{ {name} }} from \"{module}\";\n"));
        };
        for import in &unit.imports {
            if import.source.value != module {
                continue;
            }
            if let ImportKind::Named(specs) = &import.kind {
                // Before the `}`.
                let close = text[..import.source.span.start as usize].rfind('}');
                if let Some(close) = close {
                    let before = text[..close].trim_end();
                    let separator =
                        if specs.is_empty() || before.ends_with(',') || before.ends_with('{') {
                            " "
                        } else {
                            ", "
                        };
                    let at = before.len() as u32;
                    return (at, format!("{separator}{name}"));
                }
            }
        }
        let line = format!("import {{ {name} }} from \"{module}\";\n");
        match unit.imports.last() {
            Some(last) => {
                let end = last.span.end as usize;
                let at = text[end..].find('\n').map_or(text.len(), |n| end + n + 1);
                (at as u32, line)
            }
            // Apart from the code that follows.
            None if text.trim_start().is_empty() || text.starts_with('\n') => (0, line),
            None => (0, format!("{line}\n")),
        }
    }

    /// Code actions for an unknown name (E0100, E0119): the imports that would declare it.
    pub fn import_fixes(
        &self,
        name: &str,
        stdlib: &[StdlibExport],
    ) -> Vec<(String, (u32, String))> {
        stdlib
            .iter()
            .filter(|e| e.name == name)
            .map(|e| {
                (
                    format!("Import `{name}` from \"{}\"", e.module),
                    self.import_edit(&e.module, name),
                )
            })
            .collect()
    }

    // Signature help.

    /// The call around `offset`: its overloads, and which parameter the cursor is in.
    pub fn signature_help(&self, offset: u32) -> Option<SignatureHelp> {
        let checked = self.checked.as_ref()?;
        let (candidates, commas) = self.call_at(offset)?;
        let params = self.param_names();
        let signatures: Vec<Signature> = candidates
            .iter()
            .map(|&index| self.signature_info(checked, index, &params))
            .collect();
        let active_signature = signatures
            .iter()
            .position(|s| s.params.len() as u32 > commas)
            .unwrap_or(0) as u32;
        Some(SignatureHelp {
            signatures,
            active_signature,
            active_parameter: commas,
        })
    }

    /// The functions that the call around `offset` can mean, and which argument is there.
    pub(crate) fn call_at(&self, offset: u32) -> Option<(Vec<usize>, u32)> {
        let checked = self.checked.as_ref()?;
        let text = self.text();
        let offset = (offset as usize).min(text.len());
        let bytes = text.as_bytes();
        let (mut depth, mut commas) = (0i32, 0u32);
        let mut index = offset;
        let open = loop {
            if index == 0 {
                return None;
            }
            index -= 1;
            match bytes[index] {
                b')' | b']' | b'}' => depth += 1,
                b'(' if depth == 0 => break index,
                b'(' => depth -= 1,
                b'[' | b'{' if depth == 0 => return None,
                b'[' | b'{' => depth -= 1,
                b',' if depth == 0 => commas += 1,
                b';' if depth == 0 => return None,
                _ => {}
            }
        };
        let callee_end = text[..open].trim_end().len() as u32;
        let word_start = word_start(&text[..callee_end as usize]);
        let name = &text[word_start..callee_end as usize];
        if name.is_empty() {
            return None;
        }
        let before = text[..word_start].trim_end();
        let mut candidates: Vec<usize> = Vec::new();
        // The call's own resolution, when the code parses.
        for (&expr, resolution) in &checked.resolutions {
            let span = self.name_span(expr);
            if span.file == self.file
                && span.end == callee_end
                && let Resolution::Function(id) = resolution
            {
                let chosen = &checked.functions[id.0 as usize];
                candidates = checked
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| {
                        f.name == chosen.name
                            && f.owner == chosen.owner
                            && f.kind == chosen.kind
                            && !f.implicit
                    })
                    .map(|(i, _)| i)
                    .collect();
                break;
            }
        }
        if candidates.is_empty() {
            if before.ends_with("new") {
                if let Some(def) = checked.defs.iter().position(|d| d.name == name) {
                    candidates = checked.defs[def]
                        .constructors
                        .iter()
                        .map(|id| id.0 as usize)
                        .collect();
                }
            } else {
                let method = before.ends_with('.');
                candidates = checked
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| {
                        f.name == name
                            && !f.implicit
                            && (f.kind == FnKind::Function) != method
                            && f.kind != FnKind::Constructor
                    })
                    .map(|(i, _)| i)
                    .collect();
            }
        }
        (!candidates.is_empty()).then_some((candidates, commas))
    }

    /// Parameter names of every function, method, and constructor, by its name span.
    pub(crate) fn param_names(&self) -> HashMap<Span, Vec<String>> {
        let mut out = HashMap::new();
        let names = |params: &[lynx_syntax::ast::Param]| {
            params.iter().map(|p| p.name.name.clone()).collect()
        };
        for item in &self.module.items {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            match decl {
                Decl::Function(f) => {
                    out.insert(f.name.span, names(&f.params));
                }
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    for member in &d.members {
                        match member {
                            Member::Method(m) => {
                                out.insert(m.name.span, names(&m.params));
                            }
                            Member::Constructor(c) => {
                                out.insert(c.name.span, names(&c.params));
                            }
                            Member::Field(_) => {}
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn signature_info(
        &self,
        checked: &Checked,
        index: usize,
        names: &HashMap<Span, Vec<String>>,
    ) -> Signature {
        let function = &checked.functions[index];
        let types = &checked.types;
        let owner = function
            .owner
            .map(|def| format!("{}.", checked.defs[def.0 as usize].name))
            .unwrap_or_default();
        let mut label = match function.kind {
            FnKind::Constructor => format!("{}(", function.name),
            _ => format!("{} {owner}{}(", types.display(function.ret), function.name),
        };
        let param_names = names.get(&function.span);
        let doc = self
            .docs
            .get(&function.span)
            .and_then(|span| self.module.docs.get(span));
        let mut params = Vec::new();
        let mut param_docs = Vec::new();
        for (i, &ty) in function.params.iter().enumerate() {
            if i > 0 {
                label.push_str(", ");
            }
            let start = label.len() as u32;
            label.push_str(&types.display(ty));
            if let Some(name) = param_names.and_then(|n| n.get(i)) {
                label.push(' ');
                label.push_str(name);
                param_docs.push(doc.and_then(|d| {
                    d.params
                        .iter()
                        .find(|p| !p.is_type && p.name == *name)
                        .map(|p| lynx_syntax::doc::plain_inline(&p.text))
                }));
            } else {
                param_docs.push(None);
            }
            params.push((start, label.len() as u32));
        }
        label.push(')');
        Signature {
            label,
            params,
            param_docs,
            documentation: doc
                .map(|d| lynx_syntax::doc::plain_inline(&d.description))
                .filter(|d| !d.is_empty()),
        }
    }

    // References and rename.

    /// Every declaration's name span, for finding the one under the cursor.
    fn declared_names(&self, checked: &Checked) -> Vec<Span> {
        let mut out: Vec<Span> = checked.locals.iter().map(|l| l.span).collect();
        out.extend(checked.globals.iter().map(|g| g.span));
        out.extend(
            checked
                .functions
                .iter()
                .filter(|f| !f.implicit)
                .map(|f| f.span),
        );
        out.extend(checked.defs.iter().map(|d| d.span));
        out.extend(
            checked
                .defs
                .iter()
                .flat_map(|d| d.fields.iter().map(|f| f.span)),
        );
        out.extend(checked.enums.iter().map(|e| e.span));
        out.extend(checked.type_params.iter().map(|p| p.span));
        for item in &self.module.items {
            if let Item::Decl {
                decl: Decl::Enum(e),
                ..
            } = item
            {
                out.extend(e.constants.iter().map(|c| c.span));
            }
        }
        out
    }

    /// The declaration the name at `offset` is or refers to. A constructor stands for its
    /// class.
    pub fn target_at(&self, offset: u32) -> Option<Span> {
        let checked = self.checked.as_ref()?;
        let target = self
            .import_target(offset)
            .map(|(_, target)| target)
            .or_else(|| self.definition(offset))
            .or_else(|| {
                self.declared_names(checked)
                    .into_iter()
                    .filter(|span| self.here(*span, offset))
                    .min_by_key(|span| span.end - span.start)
            })?;
        Some(self.normalize(checked, target))
    }

    /// A constructor's name stands for its class.
    pub(crate) fn normalize(&self, checked: &Checked, target: Span) -> Span {
        checked
            .functions
            .iter()
            .find(|f| f.span == target && f.kind == FnKind::Constructor)
            .and_then(|f| f.owner)
            .map_or(target, |def| checked.defs[def.0 as usize].span)
    }

    /// Every name that refers to `target`, and its declaration, in every file the program
    /// loaded.
    pub fn references(&self, target: Span) -> Vec<Span> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut out = vec![target];
        for &(at, to) in self.uses() {
            if self.normalize(checked, to) == target {
                out.push(at);
            }
        }
        // A class's constructors carry its name.
        if let Some(def) = checked.defs.iter().position(|d| d.span == target) {
            for f in &checked.functions {
                if f.kind == FnKind::Constructor
                    && f.owner.map(|o| o.0 as usize) == Some(def)
                    && !f.implicit
                {
                    out.push(f.span);
                }
            }
        }
        out.sort_by_key(|s| (s.file, s.start));
        out.dedup();
        // Only spans that are the name itself (a `new T<A>()` spans its type arguments).
        let name = self.sources.file(target.file).slice(target);
        out.retain(|&s| self.sources.file(s.file).slice(s) == name);
        out
    }

    /// Whether the declaration at `target` may be renamed: not the standard library's.
    pub fn renamable(&self, target: Span) -> bool {
        !self.is_library(target.file)
    }

    /// The part of a name typed before `offset`.
    pub fn prefix_at(&self, offset: u32) -> &str {
        let text = self.text();
        let offset = (offset as usize).min(text.len());
        let start = word_start(&text[..offset]);
        &text[start..offset]
    }

    /// The identifier at `offset`.
    pub fn word_at(&self, offset: u32) -> Option<(u32, u32)> {
        word_at(self.text(), offset)
    }

    // Symbols.

    /// The outline of this file.
    pub fn document_symbols(&self) -> Vec<Symbol> {
        self.own_unit()
            .map(|unit| self.unit_symbols(unit))
            .unwrap_or_default()
    }

    /// The declarations of every file of the program that is not the standard library's.
    pub fn program_symbols(&self) -> Vec<Symbol> {
        self.module
            .units
            .iter()
            .filter(|u| !self.is_library(u.file))
            .flat_map(|u| self.unit_symbols(u))
            .collect()
    }

    pub(crate) fn unit_symbols(&self, unit: &Unit) -> Vec<Symbol> {
        use lsp_types::SymbolKind as K;
        let mut out = Vec::new();
        for item in &self.module.items[unit.items.clone()] {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            let symbol = |name: &str, kind, span, name_span, children| Symbol {
                name: name.to_string(),
                detail: None,
                kind,
                span,
                name_span,
                children,
            };
            out.push(match decl {
                Decl::Function(f) => {
                    symbol(&f.name.name, K::FUNCTION, f.span, f.name.span, Vec::new())
                }
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    let kind = match decl {
                        Decl::Class(_) => K::CLASS,
                        Decl::Interface(_) => K::INTERFACE,
                        _ => K::STRUCT,
                    };
                    let children = d
                        .members
                        .iter()
                        .map(|m| match m {
                            Member::Field(f) => {
                                symbol(&f.name.name, K::FIELD, f.span, f.name.span, Vec::new())
                            }
                            Member::Method(m) => {
                                symbol(&m.name.name, K::METHOD, m.span, m.name.span, Vec::new())
                            }
                            Member::Constructor(c) => symbol(
                                &c.name.name,
                                K::CONSTRUCTOR,
                                c.span,
                                c.name.span,
                                Vec::new(),
                            ),
                        })
                        .collect();
                    symbol(&d.name.name, kind, d.span, d.name.span, children)
                }
                Decl::Enum(e) => {
                    let children = e
                        .constants
                        .iter()
                        .map(|c| symbol(&c.name, K::ENUM_MEMBER, c.span, c.span, Vec::new()))
                        .collect();
                    symbol(&e.name.name, K::ENUM, e.span, e.name.span, children)
                }
                Decl::Annotation(a) => {
                    symbol(&a.name.name, K::INTERFACE, a.span, a.name.span, Vec::new())
                }
                Decl::Variable(v) => {
                    let kind = if v.modifiers.has(lynx_syntax::ast::Modifier::Final) {
                        K::CONSTANT
                    } else {
                        K::VARIABLE
                    };
                    symbol(&v.name.name, kind, v.span, v.name.span, Vec::new())
                }
            });
        }
        out
    }

    // Folding, semantic tokens, inlay hints.

    /// Semantic tokens of this file, in order.
    pub fn semantic_tokens(&self) -> Vec<SemanticToken> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut found: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        let mut add = |span: Span, kind: &str, modifiers: u32| {
            if span.file == self.file && span.end > span.start {
                found
                    .entry((span.start, span.end))
                    .and_modify(|e| e.1 |= modifiers)
                    .or_insert((token_type(kind), modifiers));
            }
        };
        let library = |span: Span| {
            if self.is_library(span.file) {
                LIBRARY
            } else {
                0
            }
        };
        // Declarations: types, members, and functions first, so a local never claims
        // their names.
        for global in &checked.globals {
            let readonly = if global.is_final { READONLY } else { 0 };
            let statik = if global.owner.is_some() { STATIC } else { 0 };
            add(
                global.span,
                if global.owner.is_some() {
                    "property"
                } else {
                    "variable"
                },
                DECLARATION | readonly | statik,
            );
        }
        for f in checked.functions.iter().filter(|f| !f.implicit) {
            let (kind, statik) = match f.kind {
                FnKind::Function => ("function", 0),
                FnKind::Static => ("method", STATIC),
                FnKind::Constructor => (self.def_kind(checked, f.owner.map(|o| o.0 as usize)), 0),
                _ => ("method", 0),
            };
            add(f.span, kind, DECLARATION | statik);
        }
        for (index, def) in checked.defs.iter().enumerate() {
            add(def.span, self.def_kind(checked, Some(index)), DECLARATION);
            for field in &def.fields {
                let readonly = if field.is_final { READONLY } else { 0 };
                add(field.span, "property", DECLARATION | readonly);
            }
        }
        for info in &checked.enums {
            add(info.span, "enum", DECLARATION);
        }
        for param in &checked.type_params {
            add(param.span, "typeParameter", DECLARATION);
        }
        for item in &self.module.items {
            if let Item::Decl {
                decl: Decl::Enum(e),
                ..
            } = item
            {
                for constant in &e.constants {
                    add(constant.span, "enumMember", DECLARATION | READONLY);
                }
            }
        }
        for local in &checked.locals {
            let kind = if local.is_param {
                "parameter"
            } else {
                "variable"
            };
            let readonly = if local.is_final { READONLY } else { 0 };
            if local.name != "this" {
                add(local.span, kind, DECLARATION | readonly);
            }
        }
        // Uses.
        let text = self.text();
        for (&expr, resolution) in &checked.resolutions {
            let span = self.name_span(expr);
            // `this` is a keyword, not a parameter.
            if span.file == self.file && &text[span.start as usize..span.end as usize] == "this" {
                continue;
            }
            match *resolution {
                Resolution::Local(id) => {
                    let local = &checked.locals[id.0 as usize];
                    let readonly = if local.is_final { READONLY } else { 0 };
                    add(
                        span,
                        if local.is_param {
                            "parameter"
                        } else {
                            "variable"
                        },
                        readonly,
                    );
                }
                Resolution::Global(id) => {
                    let global = &checked.globals[id.0 as usize];
                    let readonly = if global.is_final { READONLY } else { 0 };
                    let kind = if global.owner.is_some() {
                        "property"
                    } else {
                        "variable"
                    };
                    add(span, kind, readonly | library(global.span));
                }
                Resolution::Function(id) => {
                    let f = &checked.functions[id.0 as usize];
                    let (kind, statik) = match f.kind {
                        FnKind::Function => ("function", 0),
                        FnKind::Static => ("method", STATIC),
                        FnKind::Constructor => {
                            (self.def_kind(checked, f.owner.map(|o| o.0 as usize)), 0)
                        }
                        _ => ("method", 0),
                    };
                    add(span, kind, statik | library(f.span));
                }
                Resolution::Field(def, index) => {
                    let field = &checked.defs[def.0 as usize].fields[index as usize];
                    let readonly = if field.is_final { READONLY } else { 0 };
                    add(span, "property", readonly | library(field.span));
                }
                Resolution::EnumConstant(id, _) => {
                    add(
                        span,
                        "enumMember",
                        READONLY | library(checked.enums[id.0 as usize].span),
                    );
                }
                Resolution::Method(_) => add(span, "method", LIBRARY),
                Resolution::Intrinsic(_) => add(span, "function", LIBRARY),
            }
        }
        for (&ty, &resolved) in &checked.resolved_types {
            let TypeKind::Named { name, .. } = &self.module.ast[ty].kind else {
                continue;
            };
            let Some(last) = name.parts.last() else {
                continue;
            };
            let kind = match checked.types.kind(resolved) {
                TyKind::Class { id, .. }
                | TyKind::Struct { id, .. }
                | TyKind::Interface { id, .. } => self.def_kind(checked, Some(*id as usize)),
                TyKind::Enum { .. } => "enum",
                TyKind::Param { .. } => "typeParameter",
                TyKind::Nullable(_) | TyKind::Array(_) => continue,
                _ => "type",
            };
            let library = self.type_span(checked, resolved).map_or(0, library);
            add(last.span, kind, library);
        }
        for &(at, to) in self.uses().iter().filter(|(at, _)| at.file == self.file) {
            if let Some(def) = checked.defs.iter().position(|d| d.span == to) {
                add(at, self.def_kind(checked, Some(def)), library(to));
            } else if checked
                .defs
                .iter()
                .any(|d| d.fields.iter().any(|f| f.span == to))
            {
                add(at, "property", library(to));
            } else if checked.enums.iter().any(|e| {
                (0..e.constants.len() as u32)
                    .any(|n| self.enum_constant_span(e.span, n) == Some(to))
            }) {
                add(at, "enumMember", READONLY | library(to));
            }
        }
        let mut tokens: Vec<SemanticToken> = found
            .into_iter()
            .map(|((start, end), (kind, modifiers))| SemanticToken {
                start,
                end,
                kind,
                modifiers,
            })
            .collect();
        tokens.sort();
        // Overlapping tokens (a name inside a longer span) keep the first.
        let mut out: Vec<SemanticToken> = Vec::new();
        for token in tokens {
            if out.last().is_none_or(|last| token.start >= last.end) {
                out.push(token);
            }
        }
        out
    }

    fn def_kind(&self, checked: &Checked, def: Option<usize>) -> &'static str {
        match def.map(|d| checked.defs[d].kind) {
            Some(lynx_sema::DefKind::Struct) => "struct",
            Some(lynx_sema::DefKind::Interface) => "interface",
            _ => "class",
        }
    }

    /// Type hints after the names of `var` declarations: where, and the label.
    pub fn inlay_hints(&self) -> Vec<(u32, String)> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let text = self.text();
        let mut out = Vec::new();
        for local in &checked.locals {
            if local.span.file != self.file {
                continue;
            }
            let before = text[..local.span.start as usize].trim_end();
            let is_var = before.ends_with("var")
                && before[..before.len() - 3]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
            if is_var && !checked.types.is_error(local.ty) {
                out.push((
                    local.span.end,
                    format!(": {}", checked.types.display(local.ty)),
                ));
            }
        }
        out.sort();
        out
    }

    /// The type of the expression at `offset`, as its declaration.
    pub fn type_definition(&self, offset: u32) -> Option<Span> {
        let checked = self.checked.as_ref()?;
        let (_, ty) = checked
            .expr_types
            .iter()
            .filter(|(expr, _)| self.here(self.module.ast[**expr].span, offset))
            .min_by_key(|(expr, _)| {
                let span = self.module.ast[**expr].span;
                span.end - span.start
            })?;
        self.type_span(checked, *ty)
    }
}

/// Where the word that `text` ends with starts; its end when it ends with none.
pub(crate) fn word_start(text: &str) -> usize {
    text.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
        .len()
}

/// The identifier at `offset` in `text`.
pub fn word_at(text: &str, offset: u32) -> Option<(u32, u32)> {
    let offset = (offset as usize).min(text.len());
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let start = word_start(&text[..offset]);
    let end = text[offset..]
        .find(|c: char| !is_word(c))
        .map_or(text.len(), |n| offset + n);
    (start < end).then_some((start as u32, end as u32))
}

/// Ranges of a file that can fold: braces over several lines, imports, and long comments.
pub fn folding_ranges(text: &str) -> Vec<(u32, u32, bool)> {
    let file = lynx_diagnostics::SourceMap::new().add("", text);
    let lexed = lynx_syntax::lex(file, text);
    let line = |offset: u32| text[..offset as usize].matches('\n').count() as u32;
    let mut out = Vec::new();
    let mut open = Vec::new();
    let mut imports: Option<(u32, u32)> = None;
    let mut statement = None;
    for token in &lexed.tokens {
        match token.kind {
            TokenKind::LBrace => open.push(token.span.start),
            TokenKind::RBrace => {
                if let Some(start) = open.pop() {
                    let (a, b) = (line(start), line(token.span.start));
                    if b > a + 1 {
                        out.push((a, b - 1, false));
                    }
                }
            }
            TokenKind::Keyword(Keyword::Import) if open.is_empty() => {
                statement = Some(token.span.start);
            }
            TokenKind::Semi => {
                if let Some(start) = statement.take() {
                    let first = imports.map_or(start, |(first, _)| first);
                    imports = Some((first, token.span.end));
                }
            }
            _ => {}
        }
    }
    for comment in &lexed.comments {
        let (a, b) = (line(comment.start), line(comment.end));
        if b > a {
            out.push((a, b, true));
        }
    }
    if let Some((first, last)) = imports {
        let (a, b) = (line(first), line(last));
        if b > a {
            out.push((a, b, false));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `.lynx` files under `dir`, as relative module specifiers, two directories deep.
fn relative_modules(root: &Path, dir: &Path, own: &Path, depth: u32, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if depth < 2 && !name.starts_with('.') && name != "build" && name != "target" {
                relative_modules(root, &path, own, depth + 1, out);
            }
        } else if name.ends_with(".lynx")
            && !name.ends_with(lynx_syntax::REFERENCE_SUFFIX)
            && path != own
            && name != "lynx.build.lynx"
        {
            if let Ok(relative) = path.strip_prefix(root) {
                out.push(format!(
                    "./{}",
                    relative.to_string_lossy().replace('\\', "/")
                ));
            }
        }
    }
}

/// Whether `label` starts with the first letter of `prefix` (lowercase) and has the rest in
/// order, ignoring case: `prln` finds `println`, but `lis` does not find `TcpListener`.
pub fn fuzzy_match(prefix: &str, label: &str) -> bool {
    let mut letters = label.chars().flat_map(char::to_lowercase);
    let mut wanted = prefix.chars();
    match wanted.next() {
        None => true,
        Some(first) => letters.next() == Some(first) && wanted.all(|p| letters.any(|c| c == p)),
    }
}

/// Like [`fuzzy_match`], from the start of any word in `label`: `case` finds `toUpperCase`.
pub fn word_match(prefix: &str, label: &str) -> bool {
    let mut before = ' ';
    label.char_indices().any(|(at, c)| {
        let starts = !before.is_alphanumeric() || c.is_uppercase() && before.is_lowercase();
        before = c;
        starts && fuzzy_match(prefix, &label[at..])
    })
}

/// Whether `name` can be a new name: an identifier, and not a keyword.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && Keyword::from_ident(name).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_after_characters_of_several_bytes() {
        assert_eq!(word_start("é"), 2);
        assert_eq!(word_start("éab"), 2);
        assert_eq!(word_start("ab"), 0);
        assert_eq!(word_at("é𝄞ab_1é", 7), Some((6, 10)));
        assert_eq!(word_at("é", 2), None);
    }
}
