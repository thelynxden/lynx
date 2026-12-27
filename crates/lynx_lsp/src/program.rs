//! Questions about a whole program: what every name refers to, which methods override
//! each other, what implements a type, and who calls a function.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lynx_diagnostics::{FileId, Span};
use lynx_sema::types::{Ty, TyKind};
use lynx_sema::{Checked, DefKind, FnKind, Resolution};
use lynx_syntax::ast::{
    ArmBody, Decl, ExprId, ExprKind, Function, ImportKind, Item, Member, Pattern, StmtKind, Switch,
    TypeKind,
};

use crate::analysis::Analysis;

/// A function, method, or constructor, for call hierarchies and code lenses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Callable {
    pub name: String,
    /// The class it is in.
    pub owner: Option<String>,
    pub kind: lsp_types::SymbolKind,
    pub name_span: Span,
    /// The whole declaration.
    pub span: Span,
}

impl Analysis {
    /// Every use of a declaration's name in the program, with the span of the name it was
    /// declared with. A constructor's uses name the constructor.
    pub(crate) fn uses(&self) -> &[(Span, Span)] {
        self.uses.get_or_init(|| self.find_uses())
    }

    fn find_uses(&self) -> Vec<(Span, Span)> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&expr, resolution) in &checked.resolutions {
            if let Some(target) = self.resolution_span(checked, resolution) {
                out.push((self.name_span(expr), target));
            }
        }
        for (&ty, &resolved) in &checked.resolved_types {
            if let TypeKind::Named { name, .. } = &self.module.ast[ty].kind
                && let Some(last) = name.parts.last()
                && let Some(target) = self.type_span(checked, resolved)
            {
                out.push((last.span, target));
            }
        }
        // Struct literals name their struct and its fields.
        for (&expr, &ty) in &checked.expr_types {
            let ExprKind::Struct { name, fields, .. } = &self.module.ast[expr].kind else {
                continue;
            };
            let Some(def) = checked.types.def_of(self.not_null(checked, ty)) else {
                continue;
            };
            let def = &checked.defs[def as usize];
            if let Some(last) = name.parts.last() {
                out.push((last.span, def.span));
            }
            for (field, _) in fields {
                if let Some(index) = def.field(&field.name) {
                    out.push((field.span, def.fields[index as usize].span));
                }
            }
        }
        // `case NORTH` names an enum's constant without the enum.
        for switch in self.switches() {
            let Some(&ty) = checked.expr_types.get(&switch.scrutinee) else {
                continue;
            };
            let TyKind::Enum { id, .. } = checked.types.kind(self.not_null(checked, ty)) else {
                continue;
            };
            let info = &checked.enums[*id as usize];
            for pattern in switch.arms.iter().flat_map(|arm| &arm.patterns) {
                if let Pattern::Name(name) = pattern
                    && let Some(ordinal) = info.constants.iter().position(|c| *c == name.name)
                    && let Some(target) = self.enum_constant_span(info.span, ordinal as u32)
                {
                    out.push((name.span, target));
                }
            }
        }
        for unit in &self.module.units {
            for import in &unit.imports {
                let ImportKind::Named(specs) = &import.kind else {
                    continue;
                };
                let Some(file) = self.link(&import.source) else {
                    continue;
                };
                let exports = self.exports_of(file, 0);
                for spec in specs {
                    if let Some((.., span)) =
                        exports.iter().find(|(name, ..)| *name == spec.name.name)
                    {
                        out.push((spec.name.span, *span));
                    }
                }
            }
        }
        out.sort_by_key(|(at, to)| (at.file, at.start, at.end, to.file, to.start));
        out.dedup();
        out
    }

    pub(crate) fn not_null(&self, checked: &Checked, ty: Ty) -> Ty {
        match checked.types.kind(ty) {
            TyKind::Nullable(inner) => *inner,
            _ => ty,
        }
    }

    /// Every `switch`, as a statement or an expression.
    pub(crate) fn switches(&self) -> impl Iterator<Item = &Switch> {
        let ast = &self.module.ast;
        ast.stmts
            .iter()
            .filter_map(|stmt| match &stmt.kind {
                StmtKind::Switch(switch) => Some(switch),
                _ => None,
            })
            .chain(ast.exprs.iter().filter_map(|expr| match &expr.kind {
                ExprKind::Switch(switch) => Some(switch),
                _ => None,
            }))
    }

    /// Methods that are the same one to a caller: `target`, what it overrides or implements,
    /// what overrides or implements that, and so on. Other declarations are alone.
    pub fn family(&self, target: Span) -> Vec<Span> {
        let Some(checked) = &self.checked else {
            return vec![target];
        };
        let mut links: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut link = |a: u32, b: u32| {
            if a != b {
                links.entry(a).or_default().push(b);
                links.entry(b).or_default().push(a);
            }
        };
        for def in &checked.defs {
            if let Some(parent) = def.parent {
                let parent = &checked.defs[parent.0 as usize];
                for (own, inherited) in def.vtable.iter().zip(&parent.vtable) {
                    link(own.0, inherited.0);
                }
            }
            for (interface, row) in &def.itables {
                let slots = &checked.defs[interface.0 as usize].vtable;
                for (slot, found) in slots.iter().zip(row) {
                    if let Some(found) = found {
                        link(slot.0, found.0);
                    }
                }
            }
        }
        let mut pending: Vec<u32> = (0..checked.functions.len() as u32)
            .filter(|&f| checked.functions[f as usize].span == target)
            .collect();
        let mut seen: HashSet<u32> = pending.iter().copied().collect();
        let mut out = vec![target];
        while let Some(function) = pending.pop() {
            for &next in links.get(&function).into_iter().flatten() {
                if seen.insert(next) {
                    pending.push(next);
                    let sig = &checked.functions[next as usize];
                    // `Object`'s methods are the compiler's: they are in no file.
                    out.push(sig.span);
                }
            }
        }
        out.sort_by_key(|s| (s.file, s.start));
        out.dedup();
        out
    }

    /// Whether every name in `family` can be changed: none is the standard library's, or a
    /// method every object has.
    pub fn family_renamable(&self, family: &[Span]) -> bool {
        let Some(checked) = &self.checked else {
            return false;
        };
        family.iter().all(|&span| {
            self.renamable(span)
                && !checked
                    .functions
                    .iter()
                    .any(|f| f.span == span && f.implicit && f.kind == FnKind::Method)
        })
    }

    /// What implements an interface, extends a class, or overrides a method.
    pub fn implementations(&self, target: Span) -> Vec<Span> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut out: Vec<Span> = Vec::new();
        if let Some(base) = checked.defs.iter().position(|d| d.span == target) {
            out.extend(
                self.subtypes(checked, base, false)
                    .into_iter()
                    .map(|d| checked.defs[d].span),
            );
        } else if let Some(method) = checked.functions.iter().find(|f| f.span == target)
            && let Some(owner) = method.owner
        {
            let below: HashSet<usize> = self
                .subtypes(checked, owner.0 as usize, false)
                .into_iter()
                .collect();
            let family = self.family(target);
            out.extend(
                checked
                    .functions
                    .iter()
                    .filter(|f| {
                        !f.is_abstract
                            && f.owner.is_some_and(|o| below.contains(&(o.0 as usize)))
                            && family.contains(&f.span)
                    })
                    .map(|f| f.span),
            );
        }
        out.sort_by_key(|s| (s.file, s.start));
        out.dedup();
        out
    }

    /// The types below `base`, directly or not. Lambdas are left out.
    pub(crate) fn subtypes(&self, checked: &Checked, base: usize, direct: bool) -> Vec<usize> {
        let mut out = Vec::new();
        let mut pending = vec![base];
        while let Some(of) = pending.pop() {
            for (index, def) in checked.defs.iter().enumerate() {
                let above = def.parent.is_some_and(|p| p.0 as usize == of)
                    || def.interfaces.iter().any(|i| i.0 as usize == of);
                if above && !out.contains(&index) && !def.name.contains('$') {
                    out.push(index);
                    if !direct {
                        pending.push(index);
                    }
                }
            }
        }
        out
    }

    /// Every function, method, and constructor of a file, in order.
    pub fn callables(&self, file: FileId) -> Vec<Callable> {
        use lsp_types::SymbolKind as K;
        let Some(unit) = self.module.units.iter().find(|u| u.file == file) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in &self.module.items[unit.items.clone()] {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            match decl {
                Decl::Function(f) => out.push(Callable {
                    name: f.name.name.clone(),
                    owner: None,
                    kind: K::FUNCTION,
                    name_span: f.name.span,
                    span: f.span,
                }),
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    for member in &d.members {
                        let (name, kind) = match member {
                            Member::Method(m) => (&m.name, K::METHOD),
                            Member::Constructor(c) => (&c.name, K::CONSTRUCTOR),
                            Member::Field(_) => continue,
                        };
                        out.push(Callable {
                            name: name.name.clone(),
                            owner: Some(d.name.name.clone()),
                            kind,
                            name_span: name.span,
                            span: member.span(),
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The function around `offset` in `file`.
    pub fn callable_at(&self, file: FileId, offset: u32) -> Option<Callable> {
        self.callables(file)
            .into_iter()
            .find(|c| c.span.start <= offset && offset <= c.span.end)
    }

    /// Who calls `target`: each function, with where it does.
    pub fn callers(&self, target: Span) -> Vec<(Callable, Vec<Span>)> {
        let family = self.family(target);
        let mut out: Vec<(Callable, Vec<Span>)> = Vec::new();
        for (at, to) in self.calls() {
            if !family.contains(&to) {
                continue;
            }
            let Some(caller) = self.callable_at(at.file, at.start) else {
                continue;
            };
            match out.iter_mut().find(|(c, _)| *c == caller) {
                Some((_, spans)) => spans.push(at),
                None => out.push((caller, vec![at])),
            }
        }
        out
    }

    /// What the function declared in `span` calls: each declaration, with where.
    pub fn callees(&self, span: Span) -> Vec<(Span, Vec<Span>)> {
        let mut out: Vec<(Span, Vec<Span>)> = Vec::new();
        for (at, to) in self.calls() {
            if at.file != span.file || at.start < span.start || at.end > span.end {
                continue;
            }
            match out.iter_mut().find(|(target, _)| *target == to) {
                Some((_, spans)) => spans.push(at),
                None => out.push((to, vec![at])),
            }
        }
        out
    }

    /// Names that refer to functions, in order: where, and the function's name span.
    fn calls(&self) -> Vec<(Span, Span)> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut out: Vec<(Span, Span)> = checked
            .resolutions
            .iter()
            .filter_map(|(&expr, resolution)| match resolution {
                Resolution::Function(id) => {
                    Some((self.name_span(expr), checked.functions[id.0 as usize].span))
                }
                _ => None,
            })
            .collect();
        out.sort_by_key(|(at, _)| (at.file, at.start));
        out.dedup();
        out
    }

    /// The function declaration (with parameter names) of a method or function.
    pub(crate) fn function_decl(&self, name: Span) -> Option<&Function> {
        self.module.items.iter().find_map(|item| match item {
            Item::Decl {
                decl: Decl::Function(f),
                ..
            } => (f.name.span == name).then_some(f),
            Item::Decl {
                decl: Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d),
                ..
            } => d.members.iter().find_map(|m| match m {
                Member::Method(m) if m.name.span == name => Some(m),
                _ => None,
            }),
            _ => None,
        })
    }

    /// The methods a class or struct inherits, and could override, by slot: `(function,
    /// what its owner's type parameters are here)`.
    pub(crate) fn inherited_methods(
        &self,
        checked: &Checked,
        def: usize,
    ) -> Vec<(usize, HashMap<u32, Ty>)> {
        let info = &checked.defs[def];
        let mut out: Vec<(usize, HashMap<u32, Ty>)> = Vec::new();
        for &above in &info.supertypes {
            let Some(owner) = checked.types.def_of(above) else {
                continue;
            };
            let owner_def = &checked.defs[owner as usize];
            let map: HashMap<u32, Ty> = owner_def
                .type_params
                .iter()
                .copied()
                .zip(checked.types.args(above).iter().copied())
                .collect();
            let mut own: Vec<usize> = owner_def
                .methods
                .values()
                .flatten()
                .map(|id| id.0 as usize)
                .filter(|&f| {
                    let sig = &checked.functions[f];
                    sig.kind == FnKind::Method
                        && !sig.is_final
                        && sig.type_params.is_empty()
                        && sig.access != lynx_sema::Access::Private
                        && (sig.slot.is_some() || owner_def.kind == DefKind::Interface)
                })
                .collect();
            own.sort_by_key(|&f| checked.functions[f].span.start);
            for function in own {
                let sig = &checked.functions[function];
                let same = |other: usize, theirs: &HashMap<u32, Ty>| {
                    let other = &checked.functions[other];
                    other.name == sig.name
                        && other.params.len() == sig.params.len()
                        && other.params.iter().zip(&sig.params).all(|(&a, &b)| {
                            self.display_with(checked, a, theirs)
                                == self.display_with(checked, b, &map)
                        })
                };
                if !out.iter().any(|(other, theirs)| same(*other, theirs)) {
                    out.push((function, map.clone()));
                }
            }
        }
        out
    }

    /// Whether a class or struct declares its own version of an inherited method.
    pub(crate) fn overrides(
        &self,
        checked: &Checked,
        def: usize,
        method: usize,
        map: &HashMap<u32, Ty>,
    ) -> bool {
        let sig = &checked.functions[method];
        checked.defs[def]
            .methods
            .get(&sig.name)
            .into_iter()
            .flatten()
            .any(|id| {
                let own = &checked.functions[id.0 as usize];
                own.params.len() == sig.params.len()
                    && own.params.iter().zip(&sig.params).all(|(&a, &b)| {
                        self.display_with(checked, a, &HashMap::new())
                            == self.display_with(checked, b, map)
                    })
            })
    }

    /// A type as written where the type parameters in `map` are those types.
    pub(crate) fn display_with(&self, checked: &Checked, ty: Ty, map: &HashMap<u32, Ty>) -> String {
        let types = &checked.types;
        match types.kind(ty) {
            TyKind::Param { id, .. } => match map.get(id) {
                Some(&mapped) if mapped != ty => types.display(mapped),
                _ => types.display(ty),
            },
            TyKind::Nullable(inner) => {
                let inner = self.display_with(checked, *inner, map);
                if inner.ends_with('?') {
                    inner
                } else {
                    format!("{inner}?")
                }
            }
            TyKind::Array(inner) => format!("{}[]", self.display_with(checked, *inner, map)),
            TyKind::Struct { name, args, .. }
            | TyKind::Class { name, args, .. }
            | TyKind::Interface { name, args, .. }
                if !args.is_empty() =>
            {
                let args: Vec<String> = args
                    .iter()
                    .map(|&a| self.display_with(checked, a, map))
                    .collect();
                format!("{name}<{}>", args.join(", "))
            }
            _ => types.display(ty),
        }
    }

    /// The method `function` as a class that inherits it would override it, with a body to
    /// fill in, indented for a member.
    pub(crate) fn override_text(
        &self,
        checked: &Checked,
        function: usize,
        map: &HashMap<u32, Ty>,
        body: &str,
    ) -> String {
        let sig = &checked.functions[function];
        let decl = self.function_decl(sig.span);
        let params: Vec<String> = sig
            .params
            .iter()
            .enumerate()
            .map(|(index, &ty)| {
                let name = decl
                    .and_then(|d| d.params.get(index))
                    .map_or_else(|| format!("p{index}"), |p| p.name.name.clone());
                format!("{} {name}", self.display_with(checked, ty, map))
            })
            .collect();
        let access = if sig.access == lynx_sema::Access::Protected {
            "protected"
        } else {
            "public"
        };
        format!(
            "    @Override\n    {access} {} {}({})\n    {{\n        {body}\n    }}",
            self.display_with(checked, sig.ret, map),
            sig.name,
            params.join(", ")
        )
    }

    /// Parameter names to show before arguments that do not say what they are: where, and
    /// the name.
    pub fn parameter_hints(&self) -> Vec<(u32, String)> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (index, expr) in self.module.ast.exprs.iter().enumerate() {
            if expr.span.file != self.file {
                continue;
            }
            let (callee, args) = match &expr.kind {
                ExprKind::Call { callee, args } => (*callee, args),
                ExprKind::New { args, .. } => (ExprId(index as u32), args),
                _ => continue,
            };
            let Some(Resolution::Function(id)) = checked.resolutions.get(&callee) else {
                continue;
            };
            let names = self.param_names_of(checked.functions[id.0 as usize].span);
            // `max(1, 2)`: one-letter names say nothing.
            for (arg, name) in args.iter().zip(names) {
                if name.len() > 1 && self.says_little(*arg) {
                    out.push((self.module.ast[*arg].span.start, name));
                }
            }
        }
        out.sort();
        out
    }

    /// Whether an argument is a bare value: a literal, `null`, or a negative number.
    fn says_little(&self, expr: ExprId) -> bool {
        match &self.module.ast[expr].kind {
            ExprKind::Literal(_) => true,
            ExprKind::Unary { operand, .. } => self.says_little(*operand),
            _ => false,
        }
    }

    pub(crate) fn param_names_of(&self, function: Span) -> Vec<String> {
        self.module
            .items
            .iter()
            .find_map(|item| {
                let Item::Decl { decl, .. } = item else {
                    return None;
                };
                let params = match decl {
                    Decl::Function(f) if f.name.span == function => &f.params,
                    Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                        d.members.iter().find_map(|m| match m {
                            Member::Method(m) if m.name.span == function => Some(&m.params),
                            Member::Constructor(c) if c.name.span == function => Some(&c.params),
                            _ => None,
                        })?
                    }
                    _ => return None,
                };
                Some(params.iter().map(|p| p.name.name.clone()).collect())
            })
            .unwrap_or_default()
    }

    /// The ranges around `offset`, from the smallest: names, expressions, statements,
    /// blocks, members, and declarations.
    pub fn enclosing_ranges(&self, offset: u32) -> Vec<(u32, u32)> {
        let ast = &self.module.ast;
        let mut spans: Vec<Span> = Vec::new();
        spans.extend(ast.exprs.iter().map(|e| e.span));
        spans.extend(ast.types.iter().map(|t| t.span));
        for stmt in &ast.stmts {
            spans.push(stmt.span);
            if let StmtKind::Switch(switch) = &stmt.kind {
                for arm in &switch.arms {
                    spans.push(arm.span);
                    if let ArmBody::Block(block) = &arm.body {
                        spans.push(block.span);
                    }
                }
            }
        }
        for callable in self.callables(self.file) {
            spans.push(callable.span);
            if let Some(body) = self
                .function_decl(callable.name_span)
                .and_then(|f| f.body.as_ref())
            {
                spans.push(body.span);
            }
        }
        for item in &self.module.items {
            if let Item::Decl { decl, .. } = item {
                spans.push(decl.span());
            }
        }
        let mut out: Vec<(u32, u32)> = spans
            .into_iter()
            .filter(|s| self.here(*s, offset) && s.end > s.start)
            .map(|s| (s.start, s.end))
            .collect();
        out.extend(self.word_at(offset));
        out.push((0, self.text().len() as u32));
        out.sort_by_key(|&(a, b)| (b - a, a));
        out.dedup();
        // Each must be inside the next.
        let mut nested: Vec<(u32, u32)> = Vec::new();
        for (a, b) in out {
            if nested.last().is_none_or(|&(x, y)| a <= x && y <= b) {
                nested.push((a, b));
            }
        }
        nested
    }
}

/// A program made of every file of a project, for questions the open file's own imports
/// cannot answer: who uses this, and who implements it.
pub struct Project {
    pub analysis: Analysis,
    files: HashMap<PathBuf, FileId>,
}

impl Project {
    pub fn new(analysis: Analysis) -> Project {
        let files = analysis
            .module
            .units
            .iter()
            .map(|unit| (key(&analysis, unit.file), unit.file))
            .collect();
        Project { analysis, files }
    }

    /// The same place in this program as `span` in another one.
    pub fn translate(&self, from: &Analysis, span: Span) -> Option<Span> {
        let file = *self.files.get(&key(from, span.file))?;
        let same = self.analysis.sources.file(file).text() == from.sources.file(span.file).text();
        same.then_some(Span { file, ..span })
    }

    pub fn file(&self, path: &Path) -> Option<FileId> {
        self.files.get(&lynx_driver::canonical(path)).copied()
    }
}

/// What identifies a file across programs.
fn key(analysis: &Analysis, file: FileId) -> PathBuf {
    let name = analysis.sources.file(file).name();
    if name == "lynx:core" {
        return PathBuf::from(name);
    }
    lynx_driver::canonical(Path::new(name))
}

/// The `.lynx` files of a project, relative to `root` and with `/`: a Den project's whole
/// directory, or, without one, only the files next to each other.
pub fn project_files(root: &Path, deep: bool) -> Vec<String> {
    fn visit(dir: &Path, prefix: &str, deep: bool, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let own_project = entry.path().join("lynx.yaml").is_file();
                if deep
                    && !name.starts_with('.')
                    && !own_project
                    && !["build", "target", "node_modules"].contains(&name.as_str())
                {
                    visit(&entry.path(), &format!("{prefix}{name}/"), deep, out);
                }
            } else if name.ends_with(".lynx")
                && !name.ends_with(lynx_syntax::REFERENCE_SUFFIX)
                && name != "lynx.build.lynx"
                && out.len() < MAX_FILES
            {
                out.push(format!("{prefix}{name}"));
            }
        }
    }
    let mut out = Vec::new();
    visit(root, "", deep, &mut out);
    out.sort();
    out
}

/// Enough for any project so far, and a stop for a home directory opened by mistake.
const MAX_FILES: usize = 5000;
