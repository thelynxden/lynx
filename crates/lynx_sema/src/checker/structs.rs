//! Structs and enums (Specification §13, §14): declarations and members, `this`, field and
//! method access, struct literals, and constructors.

use super::*;

/// A struct member with a body to check after every signature is known.
pub(super) enum MemberBody<'a> {
    Method(&'a Function, FnId),
    Constructor(&'a Constructor, FnId),
}

/// Why a field cannot be assigned through some place.
struct PlaceProblem {
    code: ErrorCode,
    reason: String,
    note: Option<&'static str>,
}

const METHODS_CANNOT_CHANGE_THIS: &str = "methods that change a struct are an open design \
     question (Specification §13.3); return a changed copy instead, or use a constructor";

impl Checker<'_> {
    // ===== declarations ==========================================================

    pub(super) fn type_ref_span(&self, found: TypeRef) -> Span {
        match found {
            TypeRef::Struct(s) => self.out.structs[s.0 as usize].span,
            TypeRef::Enum(e) => self.out.enums[e.0 as usize].span,
        }
    }

    fn type_modifiers(&mut self, modifiers: &Modifiers, what: &str) {
        for &(modifier, span) in &modifiers.list {
            let mut diagnostic =
                Diagnostic::error(format!("`{}` is not allowed on {what}", modifier.as_str()))
                    .with_code(codes::E0122)
                    .with_primary(span, "remove this");
            if matches!(
                modifier,
                Modifier::Public | Modifier::Private | Modifier::Protected
            ) {
                diagnostic = diagnostic
                    .with_help("top-level declarations are shared with other modules by `export`");
            }
            self.push(diagnostic);
        }
    }

    pub(super) fn declare_struct(&mut self, decl: &TypeDecl) -> Option<StructId> {
        self.type_modifiers(&decl.modifiers, "a struct");
        if let Some(param) = decl.type_params.first() {
            self.unsupported(param.span, "generic structs", "Phase 13");
        }
        if let Some(&parent) = decl.extends.first() {
            self.error(
                codes::E0131,
                self.ast[parent].span,
                "structs cannot extend other types",
                "remove this",
            );
        }
        if let Some(&interface) = decl.implements.first() {
            self.unsupported(self.ast[interface].span, "interfaces", "Phase 8");
        }
        let id = StructId(self.out.structs.len() as u32);
        let ty = self.out.types.intern(TyKind::Struct {
            id: id.0,
            name: decl.name.name.clone(),
        });
        self.out.structs.push(StructInfo {
            name: decl.name.name.clone(),
            span: decl.name.span,
            ty,
            fields: Vec::new(),
            methods: HashMap::new(),
            constructors: Vec::new(),
            statics: HashMap::new(),
            to_string: None,
        });
        self.type_decls
            .insert(decl.name.name.clone(), TypeRef::Struct(id));
        Some(id)
    }

    pub(super) fn declare_enum(&mut self, decl: &EnumDecl) {
        self.type_modifiers(&decl.modifiers, "an enum");
        let id = EnumId(self.out.enums.len() as u32);
        let ty = self.out.types.intern(TyKind::Enum {
            id: id.0,
            name: decl.name.name.clone(),
        });
        let mut constants: Vec<&Ident> = Vec::new();
        for constant in &decl.constants {
            match constants.iter().find(|c| c.name == constant.name) {
                Some(first) => {
                    let first = first.span;
                    self.already_declared(constant, first);
                }
                None => constants.push(constant),
            }
        }
        self.out.enums.push(EnumInfo {
            name: decl.name.name.clone(),
            span: decl.name.span,
            ty,
            constants: constants.iter().map(|c| c.name.clone()).collect(),
        });
        self.type_decls
            .insert(decl.name.name.clone(), TypeRef::Enum(id));
    }

    /// Reports modifiers a struct member cannot have; returns (is_private, is_static, is_final).
    fn member_modifiers(
        &mut self,
        modifiers: &Modifiers,
        allowed: &[Modifier],
        what: &str,
    ) -> (bool, bool, bool) {
        for &(modifier, span) in &modifiers.list {
            if allowed.contains(&modifier) {
                continue;
            }
            match modifier {
                Modifier::Async => self.unsupported(span, "async methods", "Phase 19"),
                Modifier::Protected => self.push(
                    Diagnostic::error(format!("`protected` is not allowed on {what}"))
                        .with_code(codes::E0122)
                        .with_primary(span, "remove this")
                        .with_note(
                            "structs cannot be extended, so there are no subclasses to see it",
                        ),
                ),
                _ => self.error(
                    codes::E0122,
                    span,
                    format!("`{}` is not allowed on {what}", modifier.as_str()),
                    "remove this",
                ),
            }
        }
        (
            modifiers.has(Modifier::Private),
            modifiers.has(Modifier::Static),
            modifiers.has(Modifier::Final),
        )
    }

    /// The span of a member already named `name`, for duplicate checks. Methods may share a
    /// name with each other (overloads), but not with fields.
    fn member_named(&self, id: StructId, name: &str) -> Option<Span> {
        let info = &self.out.structs[id.0 as usize];
        if let Some(field) = info.field(name) {
            return Some(info.fields[field as usize].span);
        }
        if let Some(&global) = info.statics.get(name) {
            return Some(self.out.globals[global.0 as usize].span);
        }
        info.methods
            .get(name)
            .map(|overloads| self.out.functions[overloads[0].0 as usize].span)
    }

    pub(super) fn declare_members<'a>(
        &mut self,
        decl: &'a TypeDecl,
        id: StructId,
    ) -> Vec<MemberBody<'a>> {
        let mut bodies = Vec::new();
        let struct_ty = self.out.structs[id.0 as usize].ty;
        let struct_name = self.out.structs[id.0 as usize].name.clone();
        for member in &decl.members {
            match member {
                Member::Field(field) => self.declare_field(field, id, &struct_name),
                Member::Method(method) => {
                    if let Some(fid) = self.declare_method(method, id) {
                        bodies.push(MemberBody::Method(method, fid));
                    }
                }
                // The parser already checked the constructor's name.
                Member::Constructor(constructor) => {
                    let (is_private, _, _) = self.member_modifiers(
                        &constructor.modifiers,
                        &[Modifier::Public, Modifier::Private],
                        "a constructor",
                    );
                    let params: Vec<Ty> = constructor
                        .params
                        .iter()
                        .map(|param| self.resolve_type(param.ty))
                        .collect();
                    let existing = self.out.structs[id.0 as usize].constructors.clone();
                    if let Some(&other) = existing
                        .iter()
                        .find(|&&other| self.out.functions[other.0 as usize].params == params)
                    {
                        let first = self.out.functions[other.0 as usize].span;
                        self.push(
                            Diagnostic::error(format!(
                                "`{struct_name}` already has a constructor with the same parameter types"
                            ))
                            .with_code(codes::E0101)
                            .with_primary(constructor.name.span, "declared again here")
                            .with_secondary(first, "first declared here"),
                        );
                        continue;
                    }
                    let fid = FnId(self.out.functions.len() as u32);
                    self.out.functions.push(FnSig {
                        name: struct_name.clone(),
                        params,
                        ret: struct_ty,
                        span: constructor.name.span,
                        kind: FnKind::Constructor,
                        owner: Some(id),
                        is_private,
                        this: None,
                    });
                    self.out.structs[id.0 as usize].constructors.push(fid);
                    bodies.push(MemberBody::Constructor(constructor, fid));
                }
            }
        }
        bodies
    }

    fn declare_field(&mut self, field: &VarDecl, id: StructId, struct_name: &str) {
        let (is_private, is_static, is_final) = self.member_modifiers(
            &field.modifiers,
            &[
                Modifier::Public,
                Modifier::Private,
                Modifier::Static,
                Modifier::Final,
            ],
            "a field",
        );
        let ty = match field.ty {
            Some(ty) => {
                let ty = self.resolve_type(ty);
                if self.out.types.is(ty, P::Void) {
                    self.error(
                        codes::E0103,
                        field.name.span,
                        "fields cannot have type `void`",
                        "`void` has no values to store",
                    );
                }
                ty
            }
            None => {
                self.error(
                    codes::E0113,
                    field.name.span,
                    "`var` is only for local variables",
                    "write the type of this field",
                );
                self.error_ty()
            }
        };
        if let Some(previous) = self.member_named(id, &field.name.name) {
            self.already_declared(&field.name, previous);
            return;
        }
        if is_static {
            let global = GlobalId(self.out.globals.len() as u32);
            self.out.globals.push(GlobalVar {
                name: format!("{struct_name}.{}", field.name.name),
                ty,
                is_final,
                span: field.name.span,
                constant: None,
                init: field.init,
                owner: Some(id),
                is_private,
            });
            self.out.structs[id.0 as usize]
                .statics
                .insert(field.name.name.clone(), global);
        } else {
            self.out.structs[id.0 as usize].fields.push(Field {
                name: field.name.name.clone(),
                ty,
                span: field.name.span,
                is_private,
                is_final,
                init: field.init,
            });
        }
    }

    fn declare_method(&mut self, method: &Function, id: StructId) -> Option<FnId> {
        let (is_private, is_static, _) = self.member_modifiers(
            &method.modifiers,
            &[Modifier::Public, Modifier::Private, Modifier::Static],
            "a struct method",
        );
        if method.body.is_none() {
            self.push(
                Diagnostic::error(format!("method `{}` has no body", method.name.name))
                    .with_code(codes::E0123)
                    .with_primary(method.name.span, "add a body in `{ }`"),
            );
        }
        if let Some(param) = method.type_params.first() {
            self.unsupported(param.span, "generic methods", "Phase 13");
        }
        let params: Vec<Ty> = method
            .params
            .iter()
            .map(|param| self.resolve_type(param.ty))
            .collect();
        let ret = self.resolve_type(method.return_type);
        let name = &method.name.name;
        let info = &self.out.structs[id.0 as usize];
        let is_field = info.field(name).is_some() || info.statics.contains_key(name);
        let overloads = info.methods.get(name).cloned().unwrap_or_default();
        if is_field {
            let previous = self.member_named(id, name).expect("field exists");
            self.already_declared(&method.name, previous);
            return None;
        }
        if let Some(&other) = overloads
            .iter()
            .find(|&&other| self.out.functions[other.0 as usize].params == params)
        {
            let first = self.out.functions[other.0 as usize].span;
            self.push(
                Diagnostic::error(format!(
                    "`{name}` is already declared with the same parameter types"
                ))
                .with_code(codes::E0101)
                .with_primary(method.name.span, "declared again here")
                .with_secondary(first, "first declared here")
                .with_note("overloads must differ in the number or types of their parameters"),
            );
            return None;
        }
        let fid = FnId(self.out.functions.len() as u32);
        self.out.functions.push(FnSig {
            name: name.clone(),
            params: params.clone(),
            ret,
            span: method.name.span,
            kind: if is_static {
                FnKind::Static
            } else {
                FnKind::Method
            },
            owner: Some(id),
            is_private,
            this: None,
        });
        // A declared `string toString()` replaces the generated text (Specification §13.2).
        if name == "toString" && params.is_empty() && !is_static {
            let string = self.prim(P::String);
            if ret == string {
                self.out.structs[id.0 as usize].to_string = Some(fid);
            } else if !self.is_error(ret) {
                self.error(
                    codes::E0103,
                    self.ast[method.return_type].span,
                    "`toString()` must return `string`",
                    "change this to `string`",
                );
            }
        }
        self.out.structs[id.0 as usize]
            .methods
            .entry(name.clone())
            .or_default()
            .push(fid);
        Some(fid)
    }

    /// Specification §13.2: a struct cannot contain itself by value.
    pub(super) fn check_recursive_structs(&mut self) {
        for start in 0..self.out.structs.len() as u32 {
            let start = StructId(start);
            if self.recursive.contains(&start) {
                continue;
            }
            let Some(path) = self.containment_cycle(start) else {
                continue;
            };
            let mut chain: Vec<String> = Vec::new();
            for &(owner, field) in &path {
                let info = &self.out.structs[owner.0 as usize];
                chain.push(format!(
                    "{}.{}",
                    info.name, info.fields[field as usize].name
                ));
                self.recursive.insert(owner);
            }
            let info = &self.out.structs[start.0 as usize];
            chain.push(info.name.clone());
            self.push(
                Diagnostic::error(format!("struct `{}` contains itself", info.name))
                    .with_code(codes::E0125)
                    .with_primary(info.span, "a value of this struct would never end")
                    .with_note(format!("through {}", chain.join(" -> ")))
                    .with_help("structs are stored inline; a class (Phase 8) can refer to itself"),
            );
        }
    }

    /// Fields leading from `start` back to itself, if any.
    fn containment_cycle(&self, start: StructId) -> Option<Vec<(StructId, u32)>> {
        let mut stack: Vec<(StructId, Vec<(StructId, u32)>)> = vec![(start, Vec::new())];
        let mut seen = HashSet::new();
        while let Some((current, path)) = stack.pop() {
            for (index, field) in self.out.structs[current.0 as usize]
                .fields
                .iter()
                .enumerate()
            {
                let TyKind::Struct { id, .. } = self.out.types.kind(field.ty) else {
                    continue;
                };
                let next = StructId(*id);
                let mut path = path.clone();
                path.push((current, index as u32));
                if next == start {
                    return Some(path);
                }
                if seen.insert(next) {
                    stack.push((next, path));
                }
            }
        }
        None
    }

    /// Field initializers run wherever a value is created, so they cannot use `this`.
    pub(super) fn check_field_initializers(&mut self, id: StructId) {
        let fields: Vec<(ExprId, Ty)> = self.out.structs[id.0 as usize]
            .fields
            .iter()
            .filter_map(|f| f.init.map(|init| (init, f.ty)))
            .collect();
        for (init, ty) in fields {
            self.flow = Flow::start();
            self.scopes = vec![Vec::new()];
            self.context = Some(StructContext {
                id,
                this: None,
                is_constructor: false,
                pending_fields: Vec::new(),
            });
            self.check_expr(init, Some(ty));
            self.coerce(init, ty, "the field's type");
        }
        self.context = None;
        self.scopes.clear();
    }

    pub(super) fn check_constructor(&mut self, constructor: &Constructor, id: FnId) {
        let (params, owner) = {
            let sig = &self.out.functions[id.0 as usize];
            (
                sig.params.clone(),
                sig.owner.expect("constructors have an owner"),
            )
        };
        let void = self.prim(P::Void);
        self.return_type = Some(void);
        self.flow = Flow::start();
        self.loops.clear();
        self.scopes = vec![Vec::new()];
        self.context = Some(StructContext {
            id: owner,
            this: None,
            is_constructor: true,
            pending_fields: Vec::new(),
        });
        let this = self.declare_this(id, constructor.name.span, false);
        // Fields without any default must be assigned before `this` is complete. Hidden locals
        // (their names are not identifiers) let definite assignment track them.
        let fields: Vec<(String, Ty, Span, bool)> = self.out.structs[owner.0 as usize]
            .fields
            .iter()
            .map(|f| (f.name.clone(), f.ty, f.span, f.init.is_some()))
            .collect();
        let mut pending = Vec::new();
        for (name, ty, span, has_init) in fields {
            pending.push(if has_init || self.has_default(ty) {
                None
            } else {
                let hidden = Ident {
                    name: format!("this.{name}"),
                    span,
                };
                self.declare_local(&hidden, ty, false, false)
            });
        }
        if let Some(context) = &mut self.context {
            context.this = this;
            context.pending_fields = pending;
        }
        for (param, ty) in constructor.params.iter().zip(params) {
            if let Some(local) = self.declare_local(&param.name, ty, param.is_final, true) {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        self.block(&constructor.body);
        let body = constructor.body.span;
        self.check_fields_assigned(Span::new(body.file, body.end.saturating_sub(1), body.end));
        self.scopes.clear();
        self.return_type = None;
        self.context = None;
    }

    /// Fields of `this` that a constructor has not assigned yet.
    fn unassigned_fields(&self) -> Vec<String> {
        let Some(context) = self.context.as_ref().filter(|c| c.is_constructor) else {
            return Vec::new();
        };
        let info = &self.out.structs[context.id.0 as usize];
        context
            .pending_fields
            .iter()
            .enumerate()
            .filter(|(_, local)| local.is_some_and(|l| !self.flow.is_assigned(l)))
            .map(|(i, _)| format!("`{}`", info.fields[i].name))
            .collect()
    }

    /// At the end of a constructor (or a `return` in one), every field must have a value.
    pub(super) fn check_fields_assigned(&mut self, span: Span) {
        let missing = self.unassigned_fields();
        if missing.is_empty() || !self.flow.reachable {
            return;
        }
        self.push(
            Diagnostic::error(format!(
                "field{} {} {} not assigned on every path through this constructor",
                if missing.len() == 1 { "" } else { "s" },
                missing.join(", "),
                if missing.len() == 1 { "is" } else { "are" }
            ))
            .with_code(codes::E0111)
            .with_primary(span, "the constructor can finish here")
            .with_note(
                "a field needs a value here when its type has no default (Specification §4.6)",
            ),
        );
    }

    // ===== `this` ================================================================

    /// The `this` local, or `None` after reporting that there is none here.
    fn this_local(&mut self, span: Span, what: &str) -> Option<(LocalId, Ty)> {
        match &self.context {
            Some(StructContext {
                this: Some(local), ..
            }) => {
                let local = *local;
                Some((local, self.out.locals[local.0 as usize].ty))
            }
            Some(_) => {
                self.push(
                    Diagnostic::error(format!("{what} needs `this`, which is not available here"))
                        .with_code(codes::E0131)
                        .with_primary(span, "no `this` here")
                        .with_note("static methods and field initializers have no `this`"),
                );
                None
            }
            None => {
                self.push(
                    Diagnostic::error(
                        "`this` can only be used inside a struct's methods and constructors",
                    )
                    .with_code(codes::E0131)
                    .with_primary(span, "not inside a struct"),
                );
                None
            }
        }
    }

    /// Uses of the whole `this` in a constructor need every field assigned first.
    fn check_this_complete(&mut self, span: Span, what: &str) {
        let missing = self.unassigned_fields();
        if missing.is_empty() {
            return;
        }
        self.push(
            Diagnostic::error(format!("{what} before every field of `this` has a value"))
                .with_code(codes::E0111)
                .with_primary(span, format!("{} not assigned yet", missing.join(", "))),
        );
    }

    /// `this` as a value.
    pub(super) fn this_value(&mut self, id: ExprId, span: Span) -> Ty {
        let Some((local, ty)) = self.this_local(span, "`this`") else {
            return self.error_ty();
        };
        self.out.resolutions.insert(id, Resolution::Local(local));
        self.check_this_complete(span, "`this` is used");
        ty
    }

    /// `this` as the object of a field access, which does not need the whole value.
    fn this_object(&mut self, object: ExprId) -> Option<Ty> {
        let (local, ty) = self.this_local(self.ast[object].span, "`this`")?;
        self.out
            .resolutions
            .insert(object, Resolution::Local(local));
        self.out.expr_types.insert(object, ty);
        Some(ty)
    }

    /// A field read through `this`, written as `field` or `this.field`.
    fn check_field_read(&mut self, field: u32, span: Span) {
        let Some(context) = self.context.as_ref().filter(|c| c.is_constructor) else {
            return;
        };
        if let Some(Some(local)) = context.pending_fields.get(field as usize).copied() {
            if !self.flow.is_assigned(local) {
                let name = &self.out.structs[context.id.0 as usize].fields[field as usize].name;
                self.push(
                    Diagnostic::error(format!("field `{name}` is used before it is assigned"))
                        .with_code(codes::E0111)
                        .with_primary(span, "may not have a value here"),
                );
                Flow::set(&mut self.flow.assigned, local); // report once
            }
        }
    }

    /// A plain name that means `this.field`.
    pub(super) fn this_field(&mut self, owner: StructId, field: u32, span: Span) -> Ty {
        let name = self.out.structs[owner.0 as usize].fields[field as usize]
            .name
            .clone();
        if self.this_local(span, &format!("field `{name}`")).is_none() {
            return self.error_ty();
        }
        self.check_field_read(field, span);
        self.out.structs[owner.0 as usize].fields[field as usize].ty
    }

    /// A method called by its plain name, on `this`.
    pub(super) fn implicit_this(&mut self, name: &Ident) {
        if self
            .this_local(name.span, &format!("method `{}`", name.name))
            .is_some()
        {
            self.check_this_complete(name.span, &format!("`{}` is called", name.name));
        }
    }

    fn is_this(&self, expr: ExprId) -> bool {
        matches!(self.ast[expr].kind, ExprKind::This)
    }

    // ===== member access =========================================================

    /// The struct or enum a member access goes through, for `Type.member`. A variable with
    /// the same name wins.
    fn type_object(&self, object: ExprId) -> Option<TypeRef> {
        match &self.ast[object].kind {
            ExprKind::Name { name, type_args } if type_args.is_empty() => {
                if self.lookup(&name.name).is_some() {
                    return None;
                }
                self.type_decls.get(&name.name).copied()
            }
            _ => None,
        }
    }

    fn check_access(&mut self, owner: StructId, is_private: bool, span: Span, what: &str) {
        if is_private && self.context.as_ref().map(|c| c.id) != Some(owner) {
            let struct_name = &self.out.structs[owner.0 as usize].name;
            let label = format!("only code inside `{struct_name}` can use it");
            self.error(codes::E0130, span, format!("{what} is private"), label);
        }
    }

    fn check_args(&mut self, args: &[ExprId]) {
        for &arg in args {
            self.check_expr(arg, None);
        }
    }

    /// `value.name` outside a call.
    pub(super) fn member_value(
        &mut self,
        id: ExprId,
        object: ExprId,
        name: &Ident,
        null_safe: bool,
        span: Span,
    ) -> Ty {
        if null_safe {
            self.unsupported(span, "`?.`", "Phase 10");
            return self.error_ty();
        }
        if let Some(found) = self.type_object(object) {
            return self.static_member(id, found, name);
        }
        let ty = if self.is_this(object) {
            match self.this_object(object) {
                Some(ty) => ty,
                None => return self.error_ty(),
            }
        } else {
            self.check_expr(object, None)
        };
        if self.is_error(ty) {
            return ty;
        }
        match self.out.types.kind(ty).clone() {
            TyKind::Struct { id: s, .. } => {
                let s = StructId(s);
                let info = &self.out.structs[s.0 as usize];
                if let Some(field) = info.field(&name.name) {
                    let (field_ty, is_private) = {
                        let f = &info.fields[field as usize];
                        (f.ty, f.is_private)
                    };
                    self.check_access(s, is_private, name.span, &format!("field `{}`", name.name));
                    if self.is_this(object) {
                        self.check_field_read(field, name.span);
                    }
                    self.out.resolutions.insert(id, Resolution::Field(s, field));
                    return field_ty;
                }
                if info.methods.contains_key(&name.name) || name.name == "toString" {
                    self.method_not_field(name);
                } else {
                    let candidates: Vec<&str> =
                        info.fields.iter().map(|f| f.name.as_str()).collect();
                    let message = format!("struct `{}` has no field `{}`", info.name, name.name);
                    let suggestion =
                        suggest(&name.name, candidates.into_iter()).map(str::to_string);
                    self.unknown_member(message, name.span, suggestion);
                }
            }
            TyKind::Enum {
                name: enum_name, ..
            } => {
                if BuiltinMethod::ENUM.iter().any(|(n, _)| *n == name.name) {
                    self.method_not_field(name);
                } else {
                    self.unknown_member(
                        format!("enum `{enum_name}` values have no field `{}`", name.name),
                        name.span,
                        None,
                    );
                }
            }
            TyKind::Primitive(p) => {
                if BuiltinMethod::of(p).iter().any(|(n, _)| *n == name.name) {
                    self.method_not_field(name);
                } else {
                    self.unknown_method(p, name);
                }
            }
            _ => self.unsupported(
                span,
                "members of arrays and nullable values",
                "Phases 9 and 10",
            ),
        }
        self.error_ty()
    }

    fn method_not_field(&mut self, name: &Ident) {
        self.push(
            Diagnostic::error(format!("`{}` is a method, not a field", name.name))
                .with_code(codes::E0118)
                .with_primary(name.span, "methods must be called")
                .with_help(format!("call it: `{}()`", name.name)),
        );
    }

    fn unknown_member(&mut self, message: String, span: Span, suggestion: Option<String>) {
        let mut diagnostic = Diagnostic::error(message)
            .with_code(codes::E0126)
            .with_primary(span, "unknown name");
        if let Some(suggestion) = suggestion {
            diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
        }
        self.push(diagnostic);
    }

    /// `Struct.staticField` or `Enum.CONSTANT`.
    fn static_member(&mut self, id: ExprId, found: TypeRef, name: &Ident) -> Ty {
        match found {
            TypeRef::Struct(s) => {
                let info = &self.out.structs[s.0 as usize];
                if let Some(&global) = info.statics.get(&name.name) {
                    let g = &self.out.globals[global.0 as usize];
                    let (ty, is_private) = (g.ty, g.is_private);
                    self.check_access(s, is_private, name.span, &format!("`{}`", name.name));
                    self.out.resolutions.insert(id, Resolution::Global(global));
                    return ty;
                }
                if info.methods.contains_key(&name.name) {
                    self.method_not_field(name);
                } else if info.field(&name.name).is_some() {
                    let struct_name = info.name.clone();
                    self.push(
                        Diagnostic::error(format!("`{}` is not a static field", name.name))
                            .with_code(codes::E0131)
                            .with_primary(name.span, "each value has its own")
                            .with_help(format!("read it from a value of type `{struct_name}`")),
                    );
                } else {
                    let message = format!(
                        "struct `{}` has no static member `{}`",
                        info.name, name.name
                    );
                    let candidates: Vec<&str> = info.statics.keys().map(String::as_str).collect();
                    let suggestion =
                        suggest(&name.name, candidates.into_iter()).map(str::to_string);
                    self.unknown_member(message, name.span, suggestion);
                }
            }
            TypeRef::Enum(e) => {
                let info = &self.out.enums[e.0 as usize];
                if let Some(ordinal) = info.constants.iter().position(|c| *c == name.name) {
                    let ty = info.ty;
                    self.out
                        .resolutions
                        .insert(id, Resolution::EnumConstant(e, ordinal as u32));
                    return ty;
                }
                if name.name == "values" {
                    self.method_not_field(name);
                } else {
                    let message = format!("enum `{}` has no constant `{}`", info.name, name.name);
                    let suggestion = suggest(&name.name, info.constants.iter().map(String::as_str))
                        .map(str::to_string);
                    self.unknown_member(message, name.span, suggestion);
                }
            }
        }
        self.error_ty()
    }

    /// `value.method(args)` and `Type.method(args)`.
    pub(super) fn method_call(
        &mut self,
        callee: ExprId,
        object: ExprId,
        name: &Ident,
        null_safe: bool,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        if null_safe {
            self.unsupported(span, "`?.`", "Phase 10");
            self.check_args(args);
            return self.error_ty();
        }
        if let Some(found) = self.type_object(object) {
            return self.static_call(callee, found, name, args, span);
        }
        let ty = if self.is_this(object) {
            self.this_value(object, self.ast[object].span)
        } else {
            self.check_expr(object, None)
        };
        self.out.expr_types.insert(object, ty);
        if self.is_error(ty) {
            self.check_args(args);
            return ty;
        }
        match self.out.types.kind(ty).clone() {
            TyKind::Struct { id: s, .. } => {
                let s = StructId(s);
                let info = &self.out.structs[s.0 as usize];
                match info.methods.get(&name.name).cloned() {
                    Some(overloads) => {
                        let instance: Vec<FnId> = overloads
                            .iter()
                            .copied()
                            .filter(|&f| self.out.functions[f.0 as usize].kind == FnKind::Method)
                            .collect();
                        if instance.is_empty() {
                            let struct_name = info.name.clone();
                            self.push(
                                Diagnostic::error(format!("`{}` is a static method", name.name))
                                    .with_code(codes::E0131)
                                    .with_primary(name.span, "called on a value")
                                    .with_help(format!(
                                        "call it on the struct: `{struct_name}.{}(...)`",
                                        name.name
                                    )),
                            );
                            self.check_args(args);
                            return self.error_ty();
                        }
                        let ret = self.overloaded_call(callee, name, &instance, args, span);
                        self.check_chosen_access(callee, name);
                        ret
                    }
                    None if name.name == "toString" => {
                        self.builtin_call(callee, BuiltinMethod::ToString, name, args, span)
                    }
                    None => {
                        let message =
                            format!("struct `{}` has no method `{}`", info.name, name.name);
                        let candidates: Vec<&str> = info
                            .methods
                            .keys()
                            .map(String::as_str)
                            .chain(["toString"])
                            .collect();
                        let suggestion =
                            suggest(&name.name, candidates.into_iter()).map(str::to_string);
                        self.unknown_method_message(message, name.span, suggestion);
                        self.check_args(args);
                        self.error_ty()
                    }
                }
            }
            TyKind::Enum {
                name: enum_name, ..
            } => match BuiltinMethod::ENUM.iter().find(|(n, _)| *n == name.name) {
                Some(&(_, method)) => self.builtin_call(callee, method, name, args, span),
                None => {
                    let message = format!("enum `{enum_name}` has no method `{}`", name.name);
                    let suggestion =
                        suggest(&name.name, BuiltinMethod::ENUM.iter().map(|(n, _)| *n))
                            .map(str::to_string);
                    self.unknown_method_message(message, name.span, suggestion);
                    self.check_args(args);
                    self.error_ty()
                }
            },
            TyKind::Primitive(p) => {
                match BuiltinMethod::of(p).iter().find(|(n, _)| *n == name.name) {
                    Some(&(_, method)) => self.builtin_call(callee, method, name, args, span),
                    None => {
                        self.unknown_method(p, name);
                        self.check_args(args);
                        self.error_ty()
                    }
                }
            }
            _ => {
                self.unsupported(
                    span,
                    "methods on arrays and nullable values",
                    "Phases 9 and 10",
                );
                self.check_args(args);
                self.error_ty()
            }
        }
    }

    fn unknown_method_message(&mut self, message: String, span: Span, suggestion: Option<String>) {
        let mut diagnostic = Diagnostic::error(message)
            .with_code(codes::E0124)
            .with_primary(span, "unknown method");
        if let Some(suggestion) = suggestion {
            diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
        }
        self.push(diagnostic);
    }

    /// Reports a call to a private method or constructor from outside its struct.
    fn check_chosen_access(&mut self, callee: ExprId, name: &Ident) {
        if let Some(&Resolution::Function(chosen)) = self.out.resolutions.get(&callee) {
            let sig = &self.out.functions[chosen.0 as usize];
            if let Some(owner) = sig.owner {
                let what = if sig.kind == FnKind::Constructor {
                    "this constructor".to_string()
                } else {
                    format!("method `{}`", name.name)
                };
                self.check_access(owner, sig.is_private, name.span, &what);
            }
        }
    }

    /// `Struct.staticMethod(args)` and `Enum.values()`.
    fn static_call(
        &mut self,
        callee: ExprId,
        found: TypeRef,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        match found {
            TypeRef::Struct(s) => {
                let info = &self.out.structs[s.0 as usize];
                let overloads = info.methods.get(&name.name).cloned().unwrap_or_default();
                let statics: Vec<FnId> = overloads
                    .iter()
                    .copied()
                    .filter(|&f| self.out.functions[f.0 as usize].kind == FnKind::Static)
                    .collect();
                if !statics.is_empty() {
                    let ret = self.overloaded_call(callee, name, &statics, args, span);
                    self.check_chosen_access(callee, name);
                    return ret;
                }
                if overloads.is_empty() {
                    let message = format!(
                        "struct `{}` has no static method `{}`",
                        info.name, name.name
                    );
                    let candidates: Vec<&str> = info.methods.keys().map(String::as_str).collect();
                    let suggestion =
                        suggest(&name.name, candidates.into_iter()).map(str::to_string);
                    self.unknown_method_message(message, name.span, suggestion);
                } else {
                    let struct_name = info.name.clone();
                    self.push(
                        Diagnostic::error(format!("`{}` is not a static method", name.name))
                            .with_code(codes::E0131)
                            .with_primary(name.span, "called on the struct itself")
                            .with_help(format!("call it on a value of type `{struct_name}`")),
                    );
                }
            }
            TypeRef::Enum(e) => {
                if name.name == "values" {
                    self.unsupported(span, "`values()`, which returns an array,", "Phase 9");
                } else {
                    let message = format!(
                        "enum `{}` has no static method `{}`",
                        self.out.enums[e.0 as usize].name, name.name
                    );
                    self.unknown_method_message(message, name.span, None);
                }
            }
        }
        self.check_args(args);
        self.error_ty()
    }

    /// A method of a built-in type, or a generated method of a struct or enum.
    fn builtin_call(
        &mut self,
        callee: ExprId,
        method: BuiltinMethod,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        let (string, integer, boolean) = (
            self.prim(P::String),
            self.prim(P::Integer),
            self.prim(P::Boolean),
        );
        let (params, ret): (Vec<Ty>, Ty) = match method {
            BuiltinMethod::ToString
            | BuiltinMethod::Name
            | BuiltinMethod::Trim
            | BuiltinMethod::ToUpperCase
            | BuiltinMethod::ToLowerCase => (vec![], string),
            BuiltinMethod::Length | BuiltinMethod::Ordinal => (vec![], integer),
            BuiltinMethod::IsEmpty => (vec![], boolean),
            BuiltinMethod::Contains | BuiltinMethod::StartsWith | BuiltinMethod::EndsWith => {
                (vec![string], boolean)
            }
            BuiltinMethod::IndexOf => (vec![string], integer),
            BuiltinMethod::Substring => (vec![integer, integer], string),
        };
        if args.len() != params.len() {
            self.error(
                codes::E0106,
                span,
                format!(
                    "`{}` takes {} argument{}, but {} {} given",
                    name.name,
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len(),
                    if args.len() == 1 { "was" } else { "were" }
                ),
                "wrong number of arguments",
            );
            self.check_args(args);
            return self.error_ty();
        }
        for (&arg, &param) in args.iter().zip(&params) {
            self.check_expr(arg, Some(param));
            self.coerce(arg, param, "the parameter's type");
        }
        self.out
            .resolutions
            .insert(callee, Resolution::Method(method));
        ret
    }

    // ===== assignment ============================================================

    /// `object.name = ...`
    pub(super) fn member_target(
        &mut self,
        target: ExprId,
        object: ExprId,
        name: &Ident,
        null_safe: bool,
        reads: bool,
    ) -> Option<Ty> {
        let span = self.ast[target].span;
        if null_safe {
            self.unsupported(span, "`?.`", "Phase 10");
            return None;
        }
        if let Some(found) = self.type_object(object) {
            let ty = self.static_member(target, found, name);
            if self.is_error(ty) {
                return None;
            }
            match self.out.resolutions.get(&target) {
                Some(&Resolution::Global(global)) => {
                    let g = &self.out.globals[global.0 as usize];
                    if g.is_final {
                        let (global_name, declared) = (g.name.clone(), g.span);
                        self.push(
                            Diagnostic::error(format!(
                                "cannot assign to `{global_name}`: it is `final`"
                            ))
                            .with_code(codes::E0112)
                            .with_primary(name.span, "assigned here")
                            .with_secondary(declared, "declared `final` here"),
                        );
                    }
                }
                _ => {
                    self.error(
                        codes::E0117,
                        span,
                        "cannot assign to an enum constant",
                        "enum constants never change",
                    );
                    return None;
                }
            }
            self.out.expr_types.insert(target, ty);
            return Some(ty);
        }
        let ty = if self.is_this(object) {
            self.this_object(object)?
        } else {
            self.check_expr(object, None)
        };
        if self.is_error(ty) {
            return None;
        }
        let TyKind::Struct { id: s, .. } = self.out.types.kind(ty).clone() else {
            self.error(
                codes::E0117,
                span,
                "cannot assign to this expression",
                format!("{} has no fields", self.show(ty)),
            );
            return None;
        };
        let s = StructId(s);
        let Some(field) = self.out.structs[s.0 as usize].field(&name.name) else {
            let info = &self.out.structs[s.0 as usize];
            let message = format!("struct `{}` has no field `{}`", info.name, name.name);
            let candidates: Vec<&str> = info.fields.iter().map(|f| f.name.as_str()).collect();
            let suggestion = suggest(&name.name, candidates.into_iter()).map(str::to_string);
            self.unknown_member(message, name.span, suggestion);
            return None;
        };
        self.field_target(target, Some(object), s, field, name, reads)
    }

    /// Assignment to a field: `object.field`, or a plain `field` (on `this`) when `object` is
    /// `None`.
    pub(super) fn field_target(
        &mut self,
        target: ExprId,
        object: Option<ExprId>,
        owner: StructId,
        field: u32,
        name: &Ident,
        reads: bool,
    ) -> Option<Ty> {
        let through_this = object.is_none_or(|o| self.is_this(o));
        if object.is_none() {
            self.this_local(name.span, &format!("field `{}`", name.name))?;
        }
        let (ty, is_private, is_final) = {
            let f = &self.out.structs[owner.0 as usize].fields[field as usize];
            (f.ty, f.is_private, f.is_final)
        };
        self.check_access(
            owner,
            is_private,
            name.span,
            &format!("field `{}`", name.name),
        );
        let in_constructor = self
            .context
            .as_ref()
            .is_some_and(|c| c.is_constructor && c.id == owner);
        let problem = if is_final && !(in_constructor && through_this) {
            Some(PlaceProblem {
                code: codes::E0112,
                reason: "it is a `final` field".to_string(),
                note: None,
            })
        } else {
            self.place_problem(object)
        };
        if let Some(problem) = problem {
            let mut diagnostic = Diagnostic::error(format!(
                "cannot assign to `{}`: {}",
                name.name, problem.reason
            ))
            .with_code(problem.code)
            .with_primary(name.span, "assigned here");
            if let Some(note) = problem.note {
                diagnostic = diagnostic.with_note(note);
            }
            self.push(diagnostic);
        }
        if through_this && in_constructor {
            let pending = self
                .context
                .as_ref()
                .and_then(|c| c.pending_fields.get(field as usize).copied().flatten());
            if let Some(local) = pending {
                if reads {
                    self.check_field_read(field, name.span);
                }
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        self.out
            .resolutions
            .insert(target, Resolution::Field(owner, field));
        self.out.expr_types.insert(target, ty);
        Some(ty)
    }

    /// Why fields of `object` (already checked) cannot change, if they cannot: a struct is a
    /// value, so a field changes only through a variable that holds it.
    fn place_problem(&self, object: Option<ExprId>) -> Option<PlaceProblem> {
        let this_problem = || {
            let context = self.context.as_ref()?;
            (!context.is_constructor && context.this.is_some()).then(|| PlaceProblem {
                code: codes::E0112,
                reason: "struct methods cannot change `this`".to_string(),
                note: Some(METHODS_CANNOT_CHANGE_THIS),
            })
        };
        let Some(object) = object else {
            return this_problem();
        };
        let final_variable = |name: &str| PlaceProblem {
            code: codes::E0112,
            reason: format!("`{name}` is `final`"),
            note: Some(
                "fields of a `final` struct variable cannot be assigned (Specification §13.2)",
            ),
        };
        match &self.ast[object].kind {
            ExprKind::This => this_problem(),
            ExprKind::Name { name, .. } => match self.out.resolutions.get(&object)? {
                Resolution::Local(local) => self.out.locals[local.0 as usize]
                    .is_final
                    .then(|| final_variable(&name.name)),
                Resolution::Global(global) => self.out.globals[global.0 as usize]
                    .is_final
                    .then(|| final_variable(&name.name)),
                Resolution::Field(owner, field) => {
                    let f = &self.out.structs[owner.0 as usize].fields[*field as usize];
                    let in_constructor = self.context.as_ref().is_some_and(|c| c.is_constructor);
                    if f.is_final && !in_constructor {
                        Some(final_variable(&name.name))
                    } else {
                        this_problem()
                    }
                }
                _ => None,
            },
            ExprKind::Member {
                object: inner,
                name,
                ..
            } => match self.out.resolutions.get(&object)? {
                Resolution::Field(owner, field) => {
                    let f = &self.out.structs[owner.0 as usize].fields[*field as usize];
                    let in_constructor = self.context.as_ref().is_some_and(|c| c.is_constructor);
                    if f.is_final && !in_constructor {
                        Some(final_variable(&name.name))
                    } else {
                        self.place_problem(Some(*inner))
                    }
                }
                Resolution::Global(global) => self.out.globals[global.0 as usize]
                    .is_final
                    .then(|| final_variable(&name.name)),
                _ => None,
            },
            ExprKind::Error => None,
            _ => Some(PlaceProblem {
                code: codes::E0117,
                reason: "the struct here is a temporary copy, so the change would be lost"
                    .to_string(),
                note: Some("store the value in a variable, change the variable, and use that"),
            }),
        }
    }

    // ===== creating values =======================================================

    /// `Name { field: value, ... }`
    pub(super) fn struct_literal(
        &mut self,
        name: &QualifiedName,
        type_args: &[TypeId],
        fields: &[(Ident, ExprId)],
        span: Span,
    ) -> Ty {
        let check_values = |checker: &mut Self| {
            for &(_, value) in fields {
                checker.check_expr(value, None);
            }
        };
        if !type_args.is_empty() {
            self.unsupported(span, "generic structs", "Phase 13");
            check_values(self);
            return self.error_ty();
        }
        if name.parts.len() > 1 {
            self.unsupported(name.span, "types from other modules", "Phase 14");
            check_values(self);
            return self.error_ty();
        }
        let first = &name.parts[0];
        let s = match self.type_decls.get(&first.name).copied() {
            Some(TypeRef::Struct(s)) => s,
            Some(TypeRef::Enum(_)) => {
                self.error(
                    codes::E0131,
                    first.span,
                    format!("`{}` is an enum, not a struct", first.name),
                    "only structs are written with `{ ... }`",
                );
                check_values(self);
                return self.error_ty();
            }
            None => {
                if self.type_names.contains(&first.name) {
                    self.unsupported(first.span, "classes", "Phase 8");
                } else {
                    let names: Vec<String> =
                        self.out.structs.iter().map(|s| s.name.clone()).collect();
                    let mut diagnostic =
                        Diagnostic::error(format!("cannot find struct `{}`", first.name))
                            .with_code(codes::E0119)
                            .with_primary(first.span, "unknown struct");
                    if let Some(suggestion) = suggest(&first.name, names.iter().map(String::as_str))
                    {
                        diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
                    }
                    self.push(diagnostic);
                }
                check_values(self);
                return self.error_ty();
            }
        };
        let struct_ty = self.out.structs[s.0 as usize].ty;
        let struct_name = self.out.structs[s.0 as usize].name.clone();
        let inside = self.context.as_ref().is_some_and(|c| c.id == s);
        if self.out.structs[s.0 as usize].has_private_fields() && !inside {
            self.push(
                Diagnostic::error(format!("struct `{struct_name}` has private fields"))
                    .with_code(codes::E0130)
                    .with_primary(first.span, "cannot be written as a literal here")
                    .with_help("create it with one of its constructors or static methods"),
            );
            check_values(self);
            return struct_ty;
        }

        let count = self.out.structs[s.0 as usize].fields.len();
        let mut given: Vec<Option<Span>> = vec![None; count];
        for (field_name, value) in fields {
            let found = self.out.structs[s.0 as usize].field(&field_name.name);
            let Some(field) = found else {
                let info = &self.out.structs[s.0 as usize];
                let message = format!("struct `{}` has no field `{}`", info.name, field_name.name);
                let candidates: Vec<&str> = info.fields.iter().map(|f| f.name.as_str()).collect();
                let suggestion =
                    suggest(&field_name.name, candidates.into_iter()).map(str::to_string);
                self.unknown_member(message, field_name.span, suggestion);
                self.check_expr(*value, None);
                continue;
            };
            if let Some(first_span) = given[field as usize] {
                self.push(
                    Diagnostic::error(format!("field `{}` is given twice", field_name.name))
                        .with_code(codes::E0127)
                        .with_primary(field_name.span, "given again here")
                        .with_secondary(first_span, "first given here"),
                );
                self.check_expr(*value, None);
                continue;
            }
            given[field as usize] = Some(field_name.span);
            let ty = self.out.structs[s.0 as usize].fields[field as usize].ty;
            self.check_expr(*value, Some(ty));
            self.coerce(*value, ty, "the field's type");
        }

        let missing: Vec<String> = self.out.structs[s.0 as usize]
            .fields
            .iter()
            .zip(&given)
            .filter(|(f, given)| given.is_none() && f.init.is_none() && !self.has_default(f.ty))
            .map(|(f, _)| format!("`{}`", f.name))
            .collect();
        if !missing.is_empty() {
            self.push(
                Diagnostic::error(format!(
                    "missing field{} {} in `{struct_name}`",
                    if missing.len() == 1 { "" } else { "s" },
                    missing.join(", ")
                ))
                .with_code(codes::E0127)
                .with_primary(span, "every field without a default must be given")
                .with_note("a field's default is its initializer, or its type's default value (Specification §4.6)"),
            );
        }
        struct_ty
    }

    /// `new Name(args)`, which calls a struct constructor.
    pub(super) fn new_value(
        &mut self,
        id: ExprId,
        ty: TypeId,
        args: &[ExprId],
        has_body: bool,
        span: Span,
    ) -> Ty {
        if has_body {
            self.unsupported(span, "anonymous classes", "Phase 12");
            self.check_args(args);
            return self.error_ty();
        }
        let target = self.resolve_type(ty);
        if self.is_error(target) {
            self.check_args(args);
            return target;
        }
        let type_span = self.ast[ty].span;
        let TyKind::Struct { id: s, name } = self.out.types.kind(target).clone() else {
            self.error(
                codes::E0131,
                type_span,
                format!("cannot create {} with `new`", self.show(target)),
                "`new` calls a struct's constructor",
            );
            self.check_args(args);
            return self.error_ty();
        };
        let constructors = self.out.structs[s as usize].constructors.clone();
        if constructors.is_empty() {
            self.push(
                Diagnostic::error(format!("struct `{name}` has no constructors"))
                    .with_code(codes::E0131)
                    .with_primary(type_span, "nothing to call")
                    .with_help(format!(
                        "create it with a struct literal: `{name} {{ ... }}`"
                    )),
            );
            self.check_args(args);
            return self.error_ty();
        }
        let ident = Ident {
            name,
            span: type_span,
        };
        self.overloaded_call(id, &ident, &constructors, args, span);
        self.check_chosen_access(id, &ident);
        target
    }
}
