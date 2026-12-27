//! Annotations (Specification §22): declarations, uses, `@Target` and `@Retention`, and
//! `@Deprecated` warnings.
//!
//! Annotations never change what a program does. The checker validates them, records
//! what each declaration carries (`Checked::applied`), and acts on the built-in ones.

use super::*;
use lynx_diagnostics::FileId;

/// An `annotation` declaration.
#[derive(Debug)]
pub struct AnnotationInfo {
    pub name: String,
    pub span: Span,
    pub elements: Vec<ElementInfo>,
    /// The kinds of declaration it may be used on, from `@Target`; `None` for all.
    pub targets: Option<Vec<String>>,
    /// `SOURCE` or `METADATA`, from `@Retention`.
    pub retention: String,
}

#[derive(Debug)]
pub struct ElementInfo {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
    pub default: Option<ExprId>,
}

/// One annotation on one declaration.
#[derive(Clone, Debug)]
pub struct Applied {
    pub annotation: u32,
    pub span: Span,
    /// Each element given or defaulted, with its value when it is a simple constant.
    pub values: Vec<(String, Option<Const>)>,
    /// The same elements with their full values, for annotation processors: only in an
    /// outline (`check_outline`).
    pub elements: Vec<(String, Option<ElementValue>)>,
}

/// The value of an annotation element.
#[derive(Clone, Debug, PartialEq)]
pub enum ElementValue {
    /// A primitive or string, with the element's type.
    Constant(P, Const),
    /// `float` and `double`.
    Float(f64),
    /// An enum's name and the constant's.
    Enum(String, String),
    Array(Vec<ElementValue>),
}

/// A declaration marked `@Deprecated`.
pub(super) struct Deprecation {
    name: String,
    /// The whole declaration: uses inside it are not warned about.
    item: Span,
    message: String,
    since: String,
}

/// The kinds of declaration of `ElementType` (Specification §22.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Class,
    Interface,
    Struct,
    Enum,
    Annotation,
    Function,
    Method,
    Constructor,
    Field,
    Parameter,
    Variable,
}

impl Kind {
    fn constant(self) -> &'static str {
        match self {
            Kind::Class => "CLASS",
            Kind::Interface => "INTERFACE",
            Kind::Struct => "STRUCT",
            Kind::Enum => "ENUM",
            Kind::Annotation => "ANNOTATION",
            Kind::Function => "FUNCTION",
            Kind::Method => "METHOD",
            Kind::Constructor => "CONSTRUCTOR",
            Kind::Field => "FIELD",
            Kind::Parameter => "PARAMETER",
            Kind::Variable => "VARIABLE",
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Kind::Class => "a class",
            Kind::Interface => "an interface",
            Kind::Struct => "a struct",
            Kind::Enum => "an enum",
            Kind::Annotation => "an annotation declaration",
            Kind::Function => "a function",
            Kind::Method => "a method",
            Kind::Constructor => "a constructor",
            Kind::Field => "a field",
            Kind::Parameter => "a parameter",
            Kind::Variable => "a variable",
        }
    }
}

impl Checker<'_> {
    /// Declares an annotation's name; its elements are checked once types are known.
    pub(super) fn declare_annotation(&mut self, decl: &AnnotationDecl) {
        let id = self.out.annotations.len() as u32;
        self.out.annotations.push(AnnotationInfo {
            name: decl.name.name.clone(),
            span: decl.name.span,
            elements: Vec::new(),
            targets: None,
            retention: "METADATA".to_string(),
        });
        self.scope_mut()
            .annotations
            .insert(decl.name.name.clone(), id);
        self.annotation_decls.insert(id, decl.name.span);
    }

    fn annotation_id(&self, decl: &AnnotationDecl) -> Option<u32> {
        self.annotation_decls
            .iter()
            .find(|&(_, &span)| span == decl.name.span)
            .map(|(&id, _)| id)
    }

    /// The elements of every annotation declaration, then their `@Target` and `@Retention`.
    pub(super) fn check_annotation_decls(&mut self, module: &Module) {
        let decls: Vec<&AnnotationDecl> = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Decl {
                    decl: Decl::Annotation(a),
                    ..
                } => Some(a),
                _ => None,
            })
            .collect();
        for decl in &decls {
            let Some(id) = self.annotation_id(decl) else {
                continue;
            };
            self.enter_file(decl.name.span.file);
            self.type_scope.clear();
            let mut elements: Vec<ElementInfo> = Vec::new();
            for element in &decl.elements {
                if let Some(earlier) = elements.iter().find(|e| e.name == element.name.name) {
                    let span = earlier.span;
                    self.already_declared(&element.name, span);
                    continue;
                }
                let ty = self.element_type(element.ty);
                if let Some(default) = element.default {
                    self.annotation_value(default, ty);
                }
                elements.push(ElementInfo {
                    name: element.name.name.clone(),
                    ty,
                    span: element.name.span,
                    default: element.default,
                });
            }
            self.out.annotations[id as usize].elements = elements;
        }
        // `@Target` and `@Retention` of each declaration, which are annotations themselves.
        for decl in &decls {
            let Some(id) = self.annotation_id(decl) else {
                continue;
            };
            self.enter_file(decl.name.span.file);
            let applied = self.apply_annotations(
                &decl.modifiers.annotations,
                Kind::Annotation,
                decl.name.span,
                decl.span,
            );
            for annotation in applied {
                let name = self.out.annotations[annotation.annotation as usize]
                    .name
                    .clone();
                if !self.is_core_annotation(annotation.annotation) {
                    continue;
                }
                let value = annotation.values.iter().find(|(n, _)| n == "value");
                match name.as_str() {
                    "Target" => {
                        let targets = self.enum_names(decl, "Target");
                        self.out.annotations[id as usize].targets = Some(targets);
                    }
                    "Retention" => {
                        let policy = self.enum_names(decl, "Retention");
                        if let Some(policy) = policy.first() {
                            if policy == "RUNTIME" {
                                self.error(
                                    codes::E0147,
                                    annotation.span,
                                    "`RUNTIME` retention is reserved",
                                    "use `SOURCE` or `METADATA`",
                                );
                            }
                            self.out.annotations[id as usize].retention = policy.clone();
                        }
                        let _ = value;
                    }
                    _ => {}
                }
            }
        }
    }

    /// The enum constants written in a meta-annotation's value: `[ElementType.CLASS]`.
    fn enum_names(&self, decl: &AnnotationDecl, annotation: &str) -> Vec<String> {
        let Some(used) = decl
            .modifiers
            .annotations
            .iter()
            .find(|a| a.name.parts.last().is_some_and(|p| p.name == annotation))
        else {
            return Vec::new();
        };
        let value = match &used.args {
            AnnotationArgs::Value(v) => *v,
            AnnotationArgs::Named(list) => match list.iter().find(|(n, _)| n.name == "value") {
                Some(&(_, v)) => v,
                None => return Vec::new(),
            },
            AnnotationArgs::None => return Vec::new(),
        };
        let values = match &self.ast[value].kind {
            ExprKind::Array(elements) => elements.clone(),
            _ => vec![value],
        };
        values
            .into_iter()
            .filter_map(|v| match self.out.resolutions.get(&v) {
                Some(Resolution::EnumConstant(e, ordinal)) => {
                    Some(self.out.enums[e.0 as usize].constants[*ordinal as usize].clone())
                }
                _ => None,
            })
            .collect()
    }

    /// An element's type: primitives, `string`, enums, and one-dimensional arrays of them
    /// (Specification §22.2).
    fn element_type(&mut self, ty: TypeId) -> Ty {
        // Annotation-typed elements have no way to be written as values yet.
        if let TypeKind::Named { name, .. } = &self.ast[ty].kind {
            if name.parts.len() == 1 && self.find_annotation_named(&name.parts[0].name).is_some() {
                self.unsupported(
                    self.ast[ty].span,
                    "annotation-typed elements",
                    "a later phase",
                );
                return self.error_ty();
            }
        }
        let resolved = self.resolve_type(ty);
        let allowed = |checker: &Self, t: Ty| match checker.out.types.kind(t) {
            TyKind::Primitive(p) => *p != P::Void,
            TyKind::Enum { .. } | TyKind::Error => true,
            _ => false,
        };
        let ok = match self.out.types.kind(resolved) {
            TyKind::Array(element) => allowed(self, *element),
            _ => allowed(self, resolved),
        };
        if !ok {
            self.push(
                Diagnostic::error(format!(
                    "{} cannot be the type of an annotation element",
                    self.show(resolved)
                ))
                .with_code(codes::E0147)
                .with_primary(self.ast[ty].span, "not allowed here")
                .with_note(
                    "elements are primitives, `string`, enums, or one-dimensional arrays of these",
                ),
            );
            return self.error_ty();
        }
        resolved
    }

    /// An annotation's name as the current module sees it.
    fn find_annotation_named(&self, name: &str) -> Option<u32> {
        match self.top_level(name)? {
            modules::Entity::Annotation(id) => Some(id),
            _ => None,
        }
    }

    pub(super) fn is_core_annotation(&self, id: u32) -> bool {
        Some(self.out.annotations[id as usize].span.file) == self.core
    }

    /// Checks a value given to an element (or as its default): it must be a constant of
    /// the element's type. Returns its value when it is a simple constant.
    fn annotation_value(&mut self, value: ExprId, ty: Ty) -> Option<Const> {
        // Values are checked outside any function.
        let saved_scopes = std::mem::replace(&mut self.scopes, vec![Vec::new()]);
        let saved_flow = std::mem::replace(&mut self.flow, Flow::start());
        let saved_context = self.context.take();
        let saved_owner = self.ref_owner.take();
        let found = self.check_expr(value, Some(ty));
        self.coerce(value, ty, "the element's type");
        self.scopes = saved_scopes;
        self.flow = saved_flow;
        self.context = saved_context;
        self.ref_owner = saved_owner;
        if self.is_error(found) || self.is_error(ty) {
            return None;
        }
        if !self.is_constant_value(value) {
            self.error(
                codes::E0147,
                self.ast[value].span,
                "annotation values must be constants",
                "not a constant: use literals, constants, enum constants, or arrays of them",
            );
            return None;
        }
        consts::eval(self.ast, value, &|id| self.lookup_constant(id))?.ok()
    }

    /// Literals, constants, enum constants, and arrays and arithmetic of them.
    fn is_constant_value(&self, expr: ExprId) -> bool {
        match &self.ast[expr].kind {
            ExprKind::Literal(Literal::Null) => false,
            ExprKind::Literal(_) => true,
            ExprKind::Array(elements) => elements.iter().all(|&e| self.is_constant_value(e)),
            ExprKind::Name { .. } | ExprKind::Member { .. } => {
                match self.out.resolutions.get(&expr) {
                    Some(Resolution::EnumConstant(..)) => true,
                    Some(Resolution::Global(g)) => {
                        self.out.globals[g.0 as usize].constant.is_some()
                    }
                    _ => false,
                }
            }
            ExprKind::Unary { operand, .. } => self.is_constant_value(*operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.is_constant_value(*lhs) && self.is_constant_value(*rhs)
            }
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => {
                self.is_constant_value(*cond)
                    && self.is_constant_value(*then)
                    && self.is_constant_value(*otherwise)
            }
            ExprKind::As { expr, .. } => self.is_constant_value(*expr),
            _ => false,
        }
    }

    /// Checks the annotations on one declaration (Specification §22.1) and records them.
    /// `decl` is the declaration's name, `item` the whole declaration.
    pub(super) fn apply_annotations(
        &mut self,
        annotations: &[Annotation],
        kind: Kind,
        decl: Span,
        item: Span,
    ) -> Vec<Applied> {
        let mut applied: Vec<Applied> = Vec::new();
        for annotation in annotations {
            let Some(id) = self.resolve_annotation(&annotation.name) else {
                self.check_annotation_args_alone(annotation);
                continue;
            };
            let info = &self.out.annotations[id as usize];
            let name = info.name.clone();
            if let Some(earlier) = applied.iter().find(|a| a.annotation == id) {
                let span = earlier.span;
                self.push(
                    Diagnostic::error(format!("`@{name}` is used twice on this declaration"))
                        .with_code(codes::E0147)
                        .with_primary(annotation.span, "used again here")
                        .with_secondary(span, "first used here"),
                );
                self.check_annotation_args_alone(annotation);
                continue;
            }
            // `@Override` in the wrong place has its own error (E0132).
            let is_override = name == "Override" && self.is_core_annotation(id);
            if let Some(targets) = info.targets.clone().filter(|_| !is_override) {
                if !targets.iter().any(|t| t == kind.constant()) {
                    let allowed: Vec<String> = targets.iter().map(|t| format!("`{t}`")).collect();
                    self.push(
                        Diagnostic::error(format!(
                            "`@{name}` cannot be used on {}",
                            kind.describe()
                        ))
                        .with_code(codes::E0147)
                        .with_primary(annotation.span, "not allowed here")
                        .with_note(format!(
                            "its `@Target` allows {}",
                            if allowed.is_empty() {
                                "nothing".to_string()
                            } else {
                                allowed.join(", ")
                            }
                        )),
                    );
                }
            }
            let values = self.annotation_args(annotation, id);
            let elements = if self.outline {
                self.element_values(annotation, id)
            } else {
                Vec::new()
            };
            let used = Applied {
                annotation: id,
                span: annotation.span,
                values,
                elements,
            };
            if self.is_core_annotation(id) && name == "Deprecated" {
                let text = |key: &str| match used.values.iter().find(|(n, _)| n == key) {
                    Some((_, Some(Const::Str(s)))) => s.clone(),
                    _ => String::new(),
                };
                self.deprecated.insert(
                    decl,
                    Deprecation {
                        name: self.declaration_name(decl),
                        item,
                        message: text("message"),
                        since: text("since"),
                    },
                );
            }
            applied.push(used);
        }
        if !applied.is_empty() {
            self.out
                .applied
                .entry(decl)
                .or_default()
                .extend(applied.iter().cloned());
        }
        applied
    }

    /// The source text of a declaration's name.
    fn declaration_name(&self, decl: Span) -> String {
        self.out
            .functions
            .iter()
            .find(|f| f.span == decl)
            .map(|f| f.name.clone())
            .or_else(|| {
                self.out
                    .defs
                    .iter()
                    .find(|d| d.span == decl)
                    .map(|d| d.name.clone())
            })
            .or_else(|| {
                self.out
                    .globals
                    .iter()
                    .find(|g| g.span == decl)
                    .map(|g| g.name.clone())
            })
            .or_else(|| {
                self.out
                    .enums
                    .iter()
                    .find(|e| e.span == decl)
                    .map(|e| e.name.clone())
            })
            .or_else(|| {
                self.out
                    .defs
                    .iter()
                    .flat_map(|d| &d.fields)
                    .find(|f| f.span == decl)
                    .map(|f| f.name.clone())
            })
            .unwrap_or_else(|| "this declaration".to_string())
    }

    /// The annotation `@Name` or `@Namespace.Name` refers to, or a reported error.
    fn resolve_annotation(&mut self, name: &QualifiedName) -> Option<u32> {
        let found = match name.parts.as_slice() {
            [single] => self.top_level(&single.name),
            [space, inner] => match self.namespace(&space.name) {
                Some(module) => self.export_of(module, &inner.name),
                None => {
                    self.error(
                        codes::E0119,
                        space.span,
                        format!("cannot find namespace `{}`", space.name),
                        "not imported with `import * as`",
                    );
                    return None;
                }
            },
            _ => None,
        };
        let shown = name
            .parts
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(".");
        match found {
            Some(modules::Entity::Annotation(id)) => Some(id),
            Some(_) => {
                self.error(
                    codes::E0147,
                    name.span,
                    format!("`{shown}` is not an annotation"),
                    "only `annotation` declarations can be used with `@`",
                );
                None
            }
            None => {
                self.error(
                    codes::E0119,
                    name.span,
                    format!("cannot find annotation `{shown}`"),
                    "unknown annotation",
                );
                None
            }
        }
    }

    /// Checks the values of an annotation that could not be resolved, for their own errors.
    fn check_annotation_args_alone(&mut self, _annotation: &Annotation) {}

    /// The elements an annotation use sets: each given value checked against its element,
    /// missing elements taking their defaults.
    fn annotation_args(
        &mut self,
        annotation: &Annotation,
        id: u32,
    ) -> Vec<(String, Option<Const>)> {
        let name = self.out.annotations[id as usize].name.clone();
        let elements: Vec<(String, Ty, Option<ExprId>)> = self.out.annotations[id as usize]
            .elements
            .iter()
            .map(|e| (e.name.clone(), e.ty, e.default))
            .collect();
        let given: Vec<(Option<Ident>, ExprId)> = match &annotation.args {
            AnnotationArgs::None => Vec::new(),
            AnnotationArgs::Value(value) => vec![(None, *value)],
            AnnotationArgs::Named(list) => {
                list.iter().map(|(n, v)| (Some(n.clone()), *v)).collect()
            }
        };
        let mut values: Vec<(String, Option<Const>)> = Vec::new();
        let mut unknown = false;
        for (element_name, value) in given {
            let key = element_name
                .as_ref()
                .map_or("value", |n| n.name.as_str())
                .to_string();
            let span = element_name
                .as_ref()
                .map_or(self.ast[value].span, |n| n.span);
            let Some(&(_, ty, _)) = elements.iter().find(|(n, _, _)| *n == key) else {
                let names: Vec<&str> = elements.iter().map(|(n, _, _)| n.as_str()).collect();
                let mut diagnostic = if element_name.is_none() {
                    Diagnostic::error(format!("`@{name}` has no element `value`"))
                        .with_code(codes::E0147)
                        .with_primary(span, "a value without a name sets `value`")
                } else {
                    Diagnostic::error(format!("`@{name}` has no element `{key}`"))
                        .with_code(codes::E0147)
                        .with_primary(span, "unknown element")
                };
                if names.is_empty() {
                    diagnostic = diagnostic.with_note(format!("`@{name}` has no elements"));
                } else if let Some(suggestion) = suggest(&key, names.iter().copied()) {
                    diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
                }
                self.push(diagnostic);
                unknown = true;
                continue;
            };
            if values.iter().any(|(n, _)| *n == key) {
                self.error(
                    codes::E0147,
                    span,
                    format!("element `{key}` is given twice"),
                    "given again here",
                );
                continue;
            }
            let constant = self.annotation_value(value, ty);
            values.push((key, constant));
        }
        let mut missing = Vec::new();
        for (element, _, default) in &elements {
            if values.iter().any(|(n, _)| n == element) {
                continue;
            }
            match default {
                Some(default) => {
                    let constant = consts::eval(self.ast, *default, &|e| self.lookup_constant(e))
                        .and_then(Result::ok);
                    values.push((element.clone(), constant));
                }
                None => missing.push(format!("`{element}`")),
            }
        }
        // After an unknown element, the missing ones are most likely what was meant.
        if !missing.is_empty() && !unknown {
            self.push(
                Diagnostic::error(format!(
                    "`@{name}` needs {} {}",
                    if missing.len() == 1 {
                        "element"
                    } else {
                        "elements"
                    },
                    missing.join(", ")
                ))
                .with_code(codes::E0147)
                .with_primary(annotation.span, "missing a value")
                .with_note("elements without a `default` must be given at every use"),
            );
        }
        values
    }

    /// The full value of every element of an annotation use, in the order the annotation
    /// declares them. Call it after `annotation_args`, which resolves the values.
    fn element_values(&self, used: &Annotation, id: u32) -> Vec<(String, Option<ElementValue>)> {
        let given = |name: &str| match &used.args {
            AnnotationArgs::None => None,
            AnnotationArgs::Value(value) => (name == "value").then_some(*value),
            AnnotationArgs::Named(list) => list
                .iter()
                .find(|(n, _)| n.name == name)
                .map(|&(_, value)| value),
        };
        self.out.annotations[id as usize]
            .elements
            .iter()
            .map(|element| {
                let value = given(&element.name).or(element.default);
                let value = value.and_then(|v| self.element_value(v, element.ty));
                (element.name.clone(), value)
            })
            .collect()
    }

    fn element_value(&self, value: ExprId, ty: Ty) -> Option<ElementValue> {
        match self.out.types.kind(ty) {
            TyKind::Array(element) => match &self.ast[value].kind {
                ExprKind::Array(values) => values
                    .iter()
                    .map(|&v| self.element_value(v, *element))
                    .collect::<Option<Vec<_>>>()
                    .map(ElementValue::Array),
                _ => None,
            },
            TyKind::Enum { .. } => match self.out.resolutions.get(&value)? {
                Resolution::EnumConstant(e, ordinal) => {
                    let info = &self.out.enums[e.0 as usize];
                    Some(ElementValue::Enum(
                        info.name.clone(),
                        info.constants.get(*ordinal as usize)?.clone(),
                    ))
                }
                _ => None,
            },
            TyKind::Primitive(P::Float) => Some(ElementValue::Float(f64::from(
                self.float_value(value, 0)? as f32,
            ))),
            TyKind::Primitive(P::Double) => Some(ElementValue::Float(self.float_value(value, 0)?)),
            TyKind::Primitive(p) => {
                let constant = consts::eval(self.ast, value, &|e| self.lookup_constant(e))?.ok()?;
                Some(ElementValue::Constant(*p, constant))
            }
            _ => None,
        }
    }

    /// The value of a constant `float` or `double` expression, which `consts` leaves to
    /// run time. `depth` stops at constants defined by each other.
    fn float_value(&self, value: ExprId, depth: u32) -> Option<f64> {
        if depth > 64 {
            return None;
        }
        let of = |e: ExprId| self.float_value(e, depth + 1);
        match &self.ast[value].kind {
            ExprKind::Literal(Literal::Float { text, .. }) => text.parse().ok(),
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Neg => Some(-of(*operand)?),
                UnaryOp::Plus => of(*operand),
                _ => None,
            },
            ExprKind::Binary { op, lhs, rhs } => {
                // Between integers, `/` is integer division.
                if let Some(Ok(Const::Int(v))) =
                    consts::eval(self.ast, value, &|e| self.lookup_constant(e))
                {
                    return Some(v as f64);
                }
                let (a, b) = (of(*lhs)?, of(*rhs)?);
                match op {
                    BinaryOp::Add => Some(a + b),
                    BinaryOp::Sub => Some(a - b),
                    BinaryOp::Mul => Some(a * b),
                    BinaryOp::Div => Some(a / b),
                    BinaryOp::Rem => Some(a % b),
                    _ => None,
                }
            }
            ExprKind::Name { .. } | ExprKind::Member { .. } => {
                match self.out.resolutions.get(&value)? {
                    Resolution::Global(g) => {
                        let global = &self.out.globals[g.0 as usize];
                        match &global.constant {
                            Some(Const::Int(v)) => Some(*v as f64),
                            _ if global.is_final => of(global.init?),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => match consts::eval(self.ast, value, &|e| self.lookup_constant(e))?.ok()? {
                Const::Int(v) => Some(v as f64),
                _ => None,
            },
        }
    }

    /// The annotations on every declaration, member, and parameter of the program.
    pub(super) fn check_all_annotations(&mut self, module: &Module) {
        for item in &module.items {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            self.enter_file(decl.span().file);
            match decl {
                Decl::Function(f) => self.function_annotations(f, Kind::Function),
                Decl::Variable(v) => {
                    self.apply_annotations(
                        &v.modifiers.annotations,
                        Kind::Variable,
                        v.name.span,
                        v.span,
                    );
                }
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    let kind = match decl {
                        Decl::Class(_) => Kind::Class,
                        Decl::Interface(_) => Kind::Interface,
                        _ => Kind::Struct,
                    };
                    self.apply_annotations(&d.modifiers.annotations, kind, d.name.span, d.span);
                    self.member_annotations(&d.members);
                }
                Decl::Enum(e) => {
                    self.apply_annotations(
                        &e.modifiers.annotations,
                        Kind::Enum,
                        e.name.span,
                        e.span,
                    );
                }
                // Checked with the declaration's elements.
                Decl::Annotation(_) => {}
            }
        }
    }

    pub(super) fn member_annotations(&mut self, members: &[Member]) {
        for member in members {
            match member {
                Member::Field(field) => {
                    self.apply_annotations(
                        &field.modifiers.annotations,
                        Kind::Field,
                        field.name.span,
                        field.span,
                    );
                }
                Member::Method(method) => self.function_annotations(method, Kind::Method),
                Member::Constructor(constructor) => {
                    self.apply_annotations(
                        &constructor.modifiers.annotations,
                        Kind::Constructor,
                        constructor.name.span,
                        constructor.span,
                    );
                    for param in &constructor.params {
                        self.apply_annotations(
                            &param.annotations,
                            Kind::Parameter,
                            param.name.span,
                            param.span,
                        );
                    }
                }
            }
        }
    }

    fn function_annotations(&mut self, function: &Function, kind: Kind) {
        let applied = self.apply_annotations(
            &function.modifiers.annotations,
            kind,
            function.name.span,
            function.span,
        );
        for param in &function.params {
            self.apply_annotations(
                &param.annotations,
                Kind::Parameter,
                param.name.span,
                param.span,
            );
        }
        // `@Test` (lynx:testing) marks a function `den test` runs (Specification §22.4).
        for used in applied {
            let info = &self.out.annotations[used.annotation as usize];
            if info.name == "Test" && self.is_testing_module(info.span.file) {
                let fid = self
                    .out
                    .functions
                    .iter()
                    .position(|f| f.span == function.name.span);
                let Some(fid) = fid else { continue };
                let sig = &self.out.functions[fid];
                let void = self.out.types.is(sig.ret, P::Void);
                if !sig.params.is_empty() || !void || sig.kind == FnKind::Static {
                    self.error(
                        codes::E0147,
                        used.span,
                        "a test must be a `void` function or method without parameters",
                        "not a test function",
                    );
                    continue;
                }
                self.out.tests.push(FnId(fid as u32));
            }
        }
    }

    /// Whether `file` is `lynx:testing`, recognized by its name `testing.lynx` and an
    /// `annotation Test` declared in it.
    fn is_testing_module(&self, file: FileId) -> bool {
        self.testing == Some(file)
    }

    /// Warns about each use of a `@Deprecated` declaration (Specification §22.4).
    pub(super) fn deprecation_warnings(&mut self) {
        let uses = std::mem::take(&mut self.uses);
        let mut warned: HashSet<(Span, Span)> = HashSet::new();
        for (used, decl) in uses {
            let Some(deprecation) = self.deprecated.get(&decl) else {
                continue;
            };
            // Deprecated code may use other deprecated code without warnings.
            let inside = self.deprecated.values().any(|d| {
                used.file == d.item.file && used.start >= d.item.start && used.end <= d.item.end
            });
            if inside || !warned.insert((used, decl)) {
                continue;
            }
            let mut diagnostic =
                Diagnostic::warning(format!("`{}` is deprecated", deprecation.name))
                    .with_code(codes::E0148)
                    .with_primary(used, "used here")
                    .with_secondary(decl, "declared `@Deprecated` here");
            if !deprecation.message.is_empty() {
                diagnostic = diagnostic.with_note(deprecation.message.clone());
            }
            if !deprecation.since.is_empty() {
                diagnostic =
                    diagnostic.with_note(format!("deprecated since {}", deprecation.since));
            }
            self.push(diagnostic);
        }
    }

    /// Records a use of the declaration named at `decl`, for `@Deprecated` warnings.
    pub(super) fn note_use(&mut self, used: Span, decl: Span) {
        self.uses.push((used, decl));
    }
}
