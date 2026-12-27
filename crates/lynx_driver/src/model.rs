//! The declaration model annotation processors read (docs/AnnotationProcessors.md §4 and
//! §6.2, `schemas/processor-model.schema.json`): the annotated declarations and the ones
//! their signatures name, without bodies, as JSON.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use lynx_diagnostics::{FileId, SourceMap, Span};
use lynx_sema::types::TyKind;
use lynx_sema::{Access, Checked, ElementValue};
use lynx_syntax::ast::{
    Decl, Export, Function, Ident, Item, Member, Modifier, Modifiers, Module, Param, TypeId,
    TypeKind, TypeParam, VarDecl,
};
use serde_json::{Map, Value, json};

use crate::Packages;

/// The format's version, in every model.
pub const VERSION: u32 = 1;

/// Declarations that one annotation of one processor marks.
pub struct Request {
    /// The processor's number in the build.
    pub processor: usize,
    pub annotation: String,
    /// The names of the declarations, in source order.
    pub declarations: Vec<Span>,
}

/// A declaration of the model, found by its number.
pub struct Target {
    /// Its name in the source.
    pub span: Span,
    /// `Player`, or `Player.name` for a member.
    pub name: String,
}

pub struct Model {
    pub json: String,
    /// By the `id` of the JSON.
    pub targets: Vec<Target>,
}

/// How modules are named in the model and in generated comments, on every machine alike:
/// relative to the entry's directory or to their package, with `/`.
pub struct ModuleNames<'a> {
    pub sources: &'a SourceMap,
    pub module: &'a Module,
    pub root: PathBuf,
    pub packages: &'a Packages,
}

impl ModuleNames<'_> {
    pub fn of(&self, file: FileId) -> String {
        let file = self.module.home(file);
        let name = self.sources.file(file).name();
        let path = Path::new(name);
        if self.module.library.contains(&file) {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            return format!("lynx:{}", stem.strip_prefix("lynx:").unwrap_or(&stem));
        }
        if let Ok(relative) = path.strip_prefix(&self.root) {
            return slashes(relative);
        }
        for (package, at) in &self.packages.0 {
            if let Ok(relative) = path.strip_prefix(&at.root) {
                return format!("{package}/{}", slashes(relative));
            }
        }
        slashes(path)
    }
}

fn slashes(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

pub fn build(names: &ModuleNames, checked: &Checked, round: u32, requests: &[Request]) -> Model {
    let mut builder = Builder::new(names, checked);
    let mut wanted: Vec<usize> = requests
        .iter()
        .flat_map(|r| &r.declarations)
        .filter_map(|span| builder.item_of.get(span).copied())
        .collect();
    // The declarations their signatures name too, and so on.
    while let Some(index) = wanted.pop() {
        if builder.included.insert(index) {
            wanted.extend(builder.named_in(index));
        }
    }
    let included = builder.included.clone();
    // Numbers first: a type can name a declaration that comes later.
    for &index in &included {
        builder.number(index);
    }
    let declarations: Vec<Value> = included.iter().map(|&i| builder.item(i)).collect();
    let requests: Vec<Value> = requests
        .iter()
        .map(|r| {
            let ids: Vec<usize> = r
                .declarations
                .iter()
                .filter_map(|span| builder.ids.get(span).copied())
                .collect();
            json!({ "processor": r.processor, "annotation": r.annotation, "declarations": ids })
        })
        .collect();
    let json = json!({
        "version": VERSION,
        "round": round,
        "declarations": declarations,
        "requests": requests,
    });
    Model {
        json: json.to_string(),
        targets: builder.targets,
    }
}

struct Builder<'a> {
    names: &'a ModuleNames<'a>,
    module: &'a Module,
    checked: &'a Checked,
    /// The top-level item each declaration, member, and parameter is part of.
    item_of: HashMap<Span, usize>,
    /// Who can use each member.
    access: HashMap<Span, Access>,
    included: BTreeSet<usize>,
    ids: HashMap<Span, usize>,
    targets: Vec<Target>,
}

impl<'a> Builder<'a> {
    fn new(names: &'a ModuleNames<'a>, checked: &'a Checked) -> Self {
        let module = names.module;
        let mut item_of = HashMap::new();
        for (index, item) in module.items.iter().enumerate() {
            if let Item::Decl { decl, .. } = item {
                visit(decl, &mut |name, _| {
                    item_of.insert(name.span, index);
                });
            }
        }
        let functions = checked.functions.iter().map(|f| (f.span, f.access));
        let fields = checked.defs.iter().flat_map(|d| &d.fields);
        let globals = checked.globals.iter().map(|g| (g.span, g.access));
        let access = functions
            .chain(fields.map(|f| (f.span, f.access)))
            .chain(globals)
            .collect();
        Builder {
            names,
            module,
            checked,
            item_of,
            access,
            included: BTreeSet::new(),
            ids: HashMap::new(),
            targets: Vec::new(),
        }
    }

    fn decl(&self, index: usize) -> &'a Decl {
        match &self.module.items[index] {
            Item::Decl { decl, .. } => decl,
            Item::ReExport { .. } => unreachable!("only declarations are in the model"),
        }
    }

    /// The program's own declarations that the signatures of an item name. The standard
    /// library's are left out: they are large, and always the same.
    fn named_in(&self, index: usize) -> Vec<usize> {
        let mut types = Vec::new();
        let params = |list: &[Param], types: &mut Vec<TypeId>| {
            types.extend(list.iter().map(|p| p.ty));
        };
        let function = |f: &Function, types: &mut Vec<TypeId>| {
            types.push(f.return_type);
            params(&f.params, types);
        };
        match self.decl(index) {
            Decl::Function(f) => function(f, &mut types),
            Decl::Variable(v) => types.extend(v.ty),
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                types.extend(d.extends.iter().chain(&d.implements).copied());
                for member in &d.members {
                    match member {
                        Member::Field(f) => types.extend(f.ty),
                        Member::Method(f) => function(f, &mut types),
                        Member::Constructor(c) => params(&c.params, &mut types),
                    }
                }
            }
            Decl::Enum(_) => {}
            Decl::Annotation(a) => types.extend(a.elements.iter().map(|e| e.ty)),
        }
        let mut found = Vec::new();
        while let Some(ty) = types.pop() {
            match &self.module.ast[ty].kind {
                TypeKind::Nullable(inner) | TypeKind::Array(inner) => types.push(*inner),
                TypeKind::Named { args, .. } => {
                    types.extend(args.iter().flatten());
                    found.extend(
                        self.declared(ty)
                            .filter(|span| !self.module.library.contains(&span.file))
                            .and_then(|span| self.item_of.get(&span)),
                    );
                }
                TypeKind::Primitive(_) | TypeKind::Error => {}
            }
        }
        found
    }

    /// The name of the declaration that a written type refers to.
    fn declared(&self, ty: TypeId) -> Option<Span> {
        match self
            .checked
            .types
            .kind(*self.checked.resolved_types.get(&ty)?)
        {
            TyKind::Struct { id, .. } | TyKind::Class { id, .. } | TyKind::Interface { id, .. } => {
                Some(self.checked.defs[*id as usize].span)
            }
            TyKind::Enum { id, .. } => Some(self.checked.enums[*id as usize].span),
            _ => None,
        }
    }

    fn number(&mut self, index: usize) {
        let (ids, targets) = (&mut self.ids, &mut self.targets);
        visit(
            match &self.module.items[index] {
                Item::Decl { decl, .. } => decl,
                Item::ReExport { .. } => return,
            },
            &mut |name, path| {
                ids.insert(name.span, targets.len());
                targets.push(Target {
                    span: name.span,
                    name: path.to_string(),
                });
            },
        );
    }

    fn item(&self, index: usize) -> Value {
        let Item::Decl { export, decl } = &self.module.items[index] else {
            unreachable!("only declarations are in the model")
        };
        let mut out = match decl {
            Decl::Function(f) => self.function(f, "function"),
            Decl::Variable(v) => self.field(v, "variable"),
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                let (kind, extends, interfaces) = match decl {
                    Decl::Class(_) => ("class", d.extends.first(), &d.implements),
                    Decl::Interface(_) => ("interface", None, &d.extends),
                    _ => ("struct", None, &d.implements),
                };
                let mut out = self.start(&d.name, kind, &d.modifiers);
                out.insert("typeParameters".into(), type_parameters(&d.type_params));
                if let Some(&extends) = extends {
                    out.insert("superclass".into(), self.ty(extends));
                }
                out.insert("interfaces".into(), self.types(interfaces));
                let mut fields = Vec::new();
                let mut methods = Vec::new();
                let mut constructors = Vec::new();
                for member in &d.members {
                    match member {
                        Member::Field(f) => fields.push(Value::Object(self.field(f, "field"))),
                        Member::Method(f) => {
                            methods.push(Value::Object(self.function(f, "method")));
                        }
                        Member::Constructor(c) => {
                            let mut made = self.start(&c.name, "constructor", &c.modifiers);
                            self.callable(&mut made, &c.name, &c.modifiers, &c.params);
                            made.insert("type".into(), self.own_type(&d.name, &d.type_params));
                            constructors.push(Value::Object(made));
                        }
                    }
                }
                out.insert("fields".into(), fields.into());
                out.insert("methods".into(), methods.into());
                out.insert("constructors".into(), constructors.into());
                out
            }
            Decl::Enum(e) => {
                let mut out = self.start(&e.name, "enum", &e.modifiers);
                let names: Vec<&str> = e.constants.iter().map(|c| c.name.as_str()).collect();
                out.insert("constants".into(), names.into());
                out
            }
            Decl::Annotation(a) => {
                let mut out = self.start(&a.name, "annotation", &a.modifiers);
                let elements: Vec<Value> = a
                    .elements
                    .iter()
                    .map(|e| {
                        let mut out = self.start(&e.name, "method", &Modifiers::default());
                        out.insert("type".into(), self.ty(e.ty));
                        out.insert("access".into(), "public".into());
                        out.insert("abstract".into(), true.into());
                        Value::Object(out)
                    })
                    .collect();
                out.insert("methods".into(), elements.into());
                out
            }
        };
        if *export != Export::None {
            out.insert("exported".into(), true.into());
        }
        Value::Object(out)
    }

    /// What every declaration has.
    fn start(&self, name: &Ident, kind: &str, modifiers: &Modifiers) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("id".into(), self.ids[&name.span].into());
        out.insert("kind".into(), kind.into());
        out.insert("name".into(), name.name.as_str().into());
        out.insert("module".into(), self.names.of(name.span.file).into());
        let doc = modifiers.doc.and_then(|span| self.module.docs.get(&span));
        if let Some(doc) = doc {
            out.insert("documentation".into(), doc.to_markdown().into());
        }
        let uses = self.annotations(name.span);
        if !uses.is_empty() {
            out.insert("annotations".into(), uses.into());
        }
        out
    }

    fn annotations(&self, declaration: Span) -> Vec<Value> {
        let Some(applied) = self.checked.applied.get(&declaration) else {
            return Vec::new();
        };
        applied
            .iter()
            .map(|used| {
                let info = &self.checked.annotations[used.annotation as usize];
                let values: Vec<Value> = used
                    .elements
                    .iter()
                    .filter_map(|(name, value)| {
                        let mut out = element(value.as_ref()?);
                        out.insert("name".into(), name.as_str().into());
                        Some(Value::Object(out))
                    })
                    .collect();
                json!({
                    "name": info.name,
                    "module": self.names.of(info.span.file),
                    "values": values,
                })
            })
            .collect()
    }

    fn field(&self, field: &VarDecl, kind: &str) -> Map<String, Value> {
        let mut out = self.start(&field.name, kind, &field.modifiers);
        let ty = match field.ty {
            Some(ty) => self.ty(ty),
            // `var`: the inferred type.
            None => {
                let global = self
                    .checked
                    .globals
                    .iter()
                    .find(|g| g.span == field.name.span);
                let text = global.map_or(String::new(), |g| self.checked.types.display(g.ty));
                let known = global.is_some_and(|g| !self.checked.types.is_error(g.ty));
                json!({ "text": text, "name": text, "resolved": known })
            }
        };
        out.insert("type".into(), ty);
        out.insert("access".into(), self.access_of(&field.name).into());
        self.flag(&mut out, "final", field.modifiers.has(Modifier::Final));
        self.flag(&mut out, "static", field.modifiers.has(Modifier::Static));
        self.flag(&mut out, "initializer", field.init.is_some());
        out
    }

    fn function(&self, function: &Function, kind: &str) -> Map<String, Value> {
        let mut out = self.start(&function.name, kind, &function.modifiers);
        self.callable(
            &mut out,
            &function.name,
            &function.modifiers,
            &function.params,
        );
        out.insert(
            "typeParameters".into(),
            type_parameters(&function.type_params),
        );
        out.insert("type".into(), self.ty(function.return_type));
        let native = function.modifiers.has(Modifier::Native);
        self.flag(
            &mut out,
            "abstract",
            kind == "method" && function.body.is_none() && !native,
        );
        out
    }

    fn callable(
        &self,
        out: &mut Map<String, Value>,
        name: &Ident,
        modifiers: &Modifiers,
        params: &[Param],
    ) {
        out.insert("access".into(), self.access_of(name).into());
        self.flag(out, "static", modifiers.has(Modifier::Static));
        self.flag(out, "async", modifiers.has(Modifier::Async));
        let params: Vec<Value> = params
            .iter()
            .map(|p| {
                let mut out = self.start(&p.name, "parameter", &Modifiers::default());
                out.insert("type".into(), self.ty(p.ty));
                Value::Object(out)
            })
            .collect();
        out.insert("parameters".into(), params.into());
    }

    /// Only what is true is written: the model stays small.
    fn flag(&self, out: &mut Map<String, Value>, name: &str, set: bool) {
        if set {
            out.insert(name.into(), true.into());
        }
    }

    fn access_of(&self, name: &Ident) -> &'static str {
        match self.access.get(&name.span) {
            Some(Access::Private) => "private",
            Some(Access::Protected) => "protected",
            Some(Access::Public) | None => "public",
        }
    }

    fn types(&self, types: &[TypeId]) -> Value {
        types.iter().map(|&t| self.ty(t)).collect()
    }

    /// The type a constructor returns: its class, with its type parameters.
    fn own_type(&self, name: &Ident, params: &[TypeParam]) -> Value {
        let names: Vec<&str> = params.iter().map(|p| p.name.name.as_str()).collect();
        let text = if names.is_empty() {
            name.name.clone()
        } else {
            format!("{}<{}>", name.name, names.join(", "))
        };
        json!({ "text": text, "name": name.name, "resolved": true, "declaration": self.ids[&name.span] })
    }

    fn ty(&self, id: TypeId) -> Value {
        match &self.module.ast[id].kind {
            TypeKind::Primitive(p) => {
                json!({ "text": p.as_str(), "name": p.as_str(), "resolved": true })
            }
            TypeKind::Nullable(inner) => {
                let mut out = self.ty(*inner);
                out["text"] = format!("{}?", text(&out)).into();
                out["nullable"] = true.into();
                out
            }
            TypeKind::Array(element) => {
                let element = self.ty(*element);
                json!({
                    "text": format!("{}[]", text(&element)),
                    "name": element["name"],
                    "resolved": element["resolved"],
                    "element": element,
                })
            }
            TypeKind::Named { name, args } => {
                let parts: Vec<&str> = name.parts.iter().map(|p| p.name.as_str()).collect();
                let name = parts.join(".");
                let args: Vec<Value> = args.iter().flatten().map(|&a| self.ty(a)).collect();
                let shown: Vec<&str> = args.iter().map(text).collect();
                let resolved = !self.checked.unresolved_types.contains(&id)
                    && args.iter().all(|a| a["resolved"] == true);
                let mut out = json!({
                    "text": if args.is_empty() { name.clone() } else { format!("{name}<{}>", shown.join(", ")) },
                    "name": name,
                    "resolved": resolved,
                });
                let declaration = self.declared(id).and_then(|span| self.ids.get(&span));
                if let Some(&declaration) = declaration {
                    out["declaration"] = declaration.into();
                }
                if !args.is_empty() {
                    out["arguments"] = args.into();
                }
                out
            }
            TypeKind::Error => json!({ "text": "", "name": "", "resolved": false }),
        }
    }
}

fn text(ty: &Value) -> &str {
    ty["text"].as_str().unwrap_or_default()
}

fn type_parameters(params: &[TypeParam]) -> Value {
    params.iter().map(|p| p.name.name.as_str()).collect()
}

/// An annotation element's value. Numbers are text, because JSON's lose large ones.
fn element(value: &ElementValue) -> Map<String, Value> {
    let simple = |kind: &str, text: String| {
        Map::from_iter([
            ("kind".to_string(), Value::from(kind)),
            ("text".to_string(), Value::from(text)),
        ])
    };
    match value {
        ElementValue::Constant(ty, constant) => simple(
            ty.as_str(),
            match constant {
                lynx_sema::consts::Const::Int(v) => v.to_string(),
                lynx_sema::consts::Const::Bool(v) => v.to_string(),
                lynx_sema::consts::Const::Char(v) => v.to_string(),
                lynx_sema::consts::Const::Str(v) => v.clone(),
            },
        ),
        ElementValue::Float(v) => simple("double", format!("{v:?}")),
        ElementValue::Enum(_, constant) => simple("enum", constant.clone()),
        ElementValue::Array(values) => {
            let values: Vec<Value> = values.iter().map(|v| Value::Object(element(v))).collect();
            Map::from_iter([
                ("kind".to_string(), Value::from("array")),
                ("elements".to_string(), Value::from(values)),
            ])
        }
    }
}

/// Every declaration in a top-level one that can carry annotations, itself first: its name
/// and the path to it, such as `Player.name`.
pub fn visit(decl: &Decl, found: &mut dyn FnMut(&Ident, &str)) {
    fn params(list: &[Param], path: &str, found: &mut dyn FnMut(&Ident, &str)) {
        for param in list {
            found(&param.name, &format!("{path}.{}", param.name.name));
        }
    }
    match decl {
        Decl::Function(f) => {
            found(&f.name, &f.name.name);
            params(&f.params, &f.name.name, found);
        }
        Decl::Variable(v) => found(&v.name, &v.name.name),
        Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
            found(&d.name, &d.name.name);
            for member in &d.members {
                let (name, list): (&Ident, &[Param]) = match member {
                    Member::Field(f) => (&f.name, &[]),
                    Member::Method(f) => (&f.name, &f.params),
                    Member::Constructor(c) => (&c.name, &c.params),
                };
                let path = match member {
                    Member::Constructor(_) => format!("{}.new", d.name.name),
                    _ => format!("{}.{}", d.name.name, name.name),
                };
                found(name, &path);
                params(list, &path, found);
            }
        }
        Decl::Enum(e) => found(&e.name, &e.name.name),
        Decl::Annotation(a) => {
            found(&a.name, &a.name.name);
            for element in &a.elements {
                found(
                    &element.name,
                    &format!("{}.{}", a.name.name, element.name.name),
                );
            }
        }
    }
}
