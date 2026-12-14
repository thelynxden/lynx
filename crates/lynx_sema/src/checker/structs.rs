//! Structs, classes, and enums (Specification §11, §13, §14): declarations and members,
//! `this`, field and method access, struct literals, and constructors. Inheritance and
//! virtual methods are in classes.rs.

use super::*;

/// A member with a body to check after every signature is known.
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

/// What a member's modifiers say.
struct Mods {
    access: Access,
    is_static: bool,
    is_final: bool,
    is_abstract: bool,
}

const METHODS_CANNOT_CHANGE_THIS: &str = "methods that change a struct are an open design \
     question (Specification §13.3); return a changed copy instead, or use a constructor";

impl Checker<'_> {
    // ===== declarations ==========================================================

    pub(super) fn type_ref_span(&self, found: TypeRef) -> Span {
        match found {
            TypeRef::Def(d) => self.out.defs[d.0 as usize].span,
            TypeRef::Enum(e) => self.out.enums[e.0 as usize].span,
        }
    }

    fn type_modifiers(&mut self, modifiers: &Modifiers, allowed: &[Modifier], what: &str) {
        for &(modifier, span) in &modifiers.list {
            if allowed.contains(&modifier) {
                continue;
            }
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
        if modifiers.has(Modifier::Abstract) && modifiers.has(Modifier::Final) {
            let span = modifiers.list[0].1;
            self.error(
                codes::E0122,
                span,
                format!("{what} cannot be both `abstract` and `final`"),
                "an abstract class must be extended to be used",
            );
        }
        self.misplaced_override(modifiers, what);
    }

    /// Declares the name of a struct or class; its members come later.
    pub(super) fn declare_def(&mut self, decl: &TypeDecl, kind: DefKind) -> DefId {
        let (what, allowed): (&str, &[Modifier]) = match kind {
            DefKind::Struct => ("a struct", &[]),
            DefKind::Class => ("a class", &[Modifier::Abstract, Modifier::Final]),
            DefKind::Interface => ("an interface", &[]),
        };
        self.type_modifiers(&decl.modifiers, allowed, what);
        self.type_scope.clear();
        let type_params = self.declare_type_params(&decl.type_params);
        let mut args = Vec::new();
        for &param in &type_params {
            args.push(self.param_ty(param));
        }
        if kind == DefKind::Struct {
            if let Some(&parent) = decl.extends.first() {
                self.error(
                    codes::E0131,
                    self.ast[parent].span,
                    "structs cannot extend other types",
                    "remove this",
                );
            }
        }
        let id = DefId(self.out.defs.len() as u32);
        let name = decl.name.name.clone();
        let ty = self.out.types.intern(match kind {
            DefKind::Struct => TyKind::Struct {
                id: id.0,
                name: name.clone(),
                args,
            },
            DefKind::Class => TyKind::Class {
                id: id.0,
                name: name.clone(),
                args,
            },
            DefKind::Interface => TyKind::Interface {
                id: id.0,
                name: name.clone(),
                args,
            },
        });
        self.out.defs.push(TypeDef {
            kind,
            name: name.clone(),
            span: decl.name.span,
            ty,
            parent: None,
            parent_ty: None,
            interface_tys: Vec::new(),
            interfaces: Vec::new(),
            is_abstract: decl.modifiers.has(Modifier::Abstract),
            is_final: decl.modifiers.has(Modifier::Final),
            fields: Vec::new(),
            methods: HashMap::new(),
            constructors: Vec::new(),
            statics: HashMap::new(),
            to_string: None,
            vtable: Vec::new(),
            itables: Vec::new(),
            captures: Vec::new(),
            type_params,
            supertypes: Vec::new(),
        });
        self.scope_mut().types.insert(name, TypeRef::Def(id));
        id
    }

    pub(super) fn declare_enum(&mut self, decl: &EnumDecl) {
        self.type_modifiers(&decl.modifiers, &[], "an enum");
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
        self.scope_mut()
            .types
            .insert(decl.name.name.clone(), TypeRef::Enum(id));
    }

    /// Reports modifiers a member cannot have. Struct members are public by default and class
    /// members private (Specification §11.2, §13.1).
    fn member_modifiers(
        &mut self,
        owner: DefId,
        modifiers: &Modifiers,
        allowed: &[Modifier],
        what: &str,
    ) -> Mods {
        // Struct and interface members are public by default and cannot be protected.
        let is_struct = self.out.defs[owner.0 as usize].kind != DefKind::Class;
        for &(modifier, span) in &modifiers.list {
            if allowed.contains(&modifier) && !(is_struct && modifier == Modifier::Protected) {
                continue;
            }
            match modifier {
                Modifier::Protected if is_struct => self.push(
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
        let access = if modifiers.has(Modifier::Public) {
            Access::Public
        } else if modifiers.has(Modifier::Protected) && !is_struct {
            Access::Protected
        } else if modifiers.has(Modifier::Private) || !is_struct {
            Access::Private
        } else {
            Access::Public
        };
        Mods {
            access,
            is_static: modifiers.has(Modifier::Static),
            is_final: modifiers.has(Modifier::Final),
            is_abstract: modifiers.has(Modifier::Abstract),
        }
    }

    /// The span of a member already named `name`, for duplicate checks. Methods may share a
    /// name with each other (overloads), but not with fields.
    fn member_named(&self, id: DefId, name: &str) -> Option<Span> {
        let info = &self.out.defs[id.0 as usize];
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
        members: &'a [Member],
        id: DefId,
    ) -> Vec<MemberBody<'a>> {
        let mut bodies = Vec::new();
        self.enter_def(id);
        let def_ty = self.out.defs[id.0 as usize].ty;
        let def_name = self.out.defs[id.0 as usize].name.clone();
        for member in members {
            match member {
                Member::Field(field) => self.declare_field(field, id, &def_name),
                Member::Method(method) => {
                    if let Some(fid) = self.declare_method(method, id) {
                        bodies.push(MemberBody::Method(method, fid));
                    }
                }
                Member::Constructor(constructor)
                    if self.out.defs[id.0 as usize].kind == DefKind::Interface =>
                {
                    self.error(
                        codes::E0131,
                        constructor.name.span,
                        "interfaces cannot have constructors",
                        "an interface has no objects of its own",
                    );
                }
                // The parser already checked the constructor's name.
                Member::Constructor(constructor) => {
                    let mods = self.member_modifiers(
                        id,
                        &constructor.modifiers,
                        &[Modifier::Public, Modifier::Protected, Modifier::Private],
                        "a constructor",
                    );
                    self.misplaced_override(&constructor.modifiers, "a constructor");
                    let params: Vec<Ty> = constructor
                        .params
                        .iter()
                        .map(|param| self.resolve_type(param.ty))
                        .collect();
                    let existing = self.out.defs[id.0 as usize].constructors.clone();
                    if let Some(&other) = existing
                        .iter()
                        .find(|&&other| self.out.functions[other.0 as usize].params == params)
                    {
                        let first = self.out.functions[other.0 as usize].span;
                        self.push(
                            Diagnostic::error(format!(
                                "`{def_name}` already has a constructor with the same parameter types"
                            ))
                            .with_code(codes::E0101)
                            .with_primary(constructor.name.span, "declared again here")
                            .with_secondary(first, "first declared here"),
                        );
                        continue;
                    }
                    let fid = self.push_constructor(id, params, constructor.name.span, mods.access);
                    bodies.push(MemberBody::Constructor(constructor, fid));
                }
            }
        }
        // A class without constructors gets a public one without parameters (§11.3).
        let info = &self.out.defs[id.0 as usize];
        if info.kind == DefKind::Class && info.constructors.is_empty() {
            let span = info.span;
            let fid = self.push_constructor(id, Vec::new(), span, Access::Public);
            self.out.functions[fid.0 as usize].implicit = true;
        }
        let _ = def_ty;
        bodies
    }

    pub(super) fn push_constructor(
        &mut self,
        owner: DefId,
        params: Vec<Ty>,
        span: Span,
        access: Access,
    ) -> FnId {
        let info = &self.out.defs[owner.0 as usize];
        let fid = FnId(self.out.functions.len() as u32);
        self.out.functions.push(FnSig {
            name: info.name.clone(),
            params,
            ret: info.ty,
            span,
            kind: FnKind::Constructor,
            owner: Some(owner),
            access,
            this: None,
            is_abstract: false,
            is_async: false,
            is_final: false,
            slot: None,
            implicit: false,
            type_params: Vec::new(),
        });
        self.out.defs[owner.0 as usize].constructors.push(fid);
        fid
    }

    fn declare_field(&mut self, field: &VarDecl, id: DefId, def_name: &str) {
        let is_interface = self.out.defs[id.0 as usize].kind == DefKind::Interface;
        if is_interface
            && !(field.modifiers.has(Modifier::Static) && field.modifiers.has(Modifier::Final))
        {
            self.error(
                codes::E0131,
                field.name.span,
                "interfaces can only have `static final` constants",
                "add `static final`",
            );
        }
        let mut mods = self.member_modifiers(
            id,
            &field.modifiers,
            &[
                Modifier::Public,
                Modifier::Protected,
                Modifier::Private,
                Modifier::Static,
                Modifier::Final,
            ],
            "a field",
        );
        self.misplaced_override(&field.modifiers, "a field");
        mods.is_static |= is_interface;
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
        if mods.is_static {
            let global = GlobalId(self.out.globals.len() as u32);
            self.out.globals.push(GlobalVar {
                name: format!("{def_name}.{}", field.name.name),
                ty,
                is_final: mods.is_final,
                span: field.name.span,
                constant: None,
                init: field.init,
                owner: Some(id),
                access: mods.access,
            });
            self.out.defs[id.0 as usize]
                .statics
                .insert(field.name.name.clone(), global);
        } else {
            self.out.defs[id.0 as usize].fields.push(Field {
                name: field.name.name.clone(),
                ty,
                span: field.name.span,
                access: mods.access,
                is_final: mods.is_final,
                init: field.init,
            });
        }
    }

    fn declare_method(&mut self, method: &Function, id: DefId) -> Option<FnId> {
        let kind = self.out.defs[id.0 as usize].kind;
        let is_class = kind == DefKind::Class;
        let allowed: &[Modifier] = if kind == DefKind::Interface {
            &[Modifier::Public, Modifier::Default, Modifier::Static]
        } else if is_class {
            &[
                Modifier::Public,
                Modifier::Protected,
                Modifier::Private,
                Modifier::Static,
                Modifier::Final,
                Modifier::Abstract,
                Modifier::Async,
            ]
        } else if kind == DefKind::Struct {
            &[
                Modifier::Public,
                Modifier::Private,
                Modifier::Static,
                Modifier::Async,
            ]
        } else {
            &[Modifier::Public, Modifier::Private, Modifier::Static]
        };
        let what = match kind {
            DefKind::Class => "a method",
            DefKind::Struct => "a struct method",
            DefKind::Interface => "an interface method",
        };
        let mut mods = self.member_modifiers(id, &method.modifiers, allowed, what);
        if kind == DefKind::Interface {
            // Interface methods are abstract unless `default` or `static` (Specification §12.1).
            let has_body = method.modifiers.has(Modifier::Default) || mods.is_static;
            // A body written without `default` is reported, then counted as a default method
            // so implementing classes are not also told to implement it.
            mods.is_abstract = !has_body && method.body.is_none();
            match (&method.body, has_body) {
                (Some(body), false) => self.push(
                    Diagnostic::error(format!(
                        "interface method `{}` has a body but is not `default` or `static`",
                        method.name.name
                    ))
                    .with_code(codes::E0131)
                    .with_primary(body.span, "only `default` and `static` methods have bodies")
                    .with_help("add `default`, or remove the body"),
                ),
                (None, true) => self.push(
                    Diagnostic::error(format!("method `{}` has no body", method.name.name))
                        .with_code(codes::E0123)
                        .with_primary(method.name.span, "add a body in `{ }`"),
                ),
                _ => {}
            }
        } else if mods.is_abstract {
            self.check_abstract_method(
                method,
                id,
                mods.is_static,
                mods.access == Access::Private,
                mods.is_final,
            );
        } else if method.body.is_none() {
            self.push(
                Diagnostic::error(format!("method `{}` has no body", method.name.name))
                    .with_code(codes::E0123)
                    .with_primary(method.name.span, "add a body in `{ }`")
                    .with_note("only `abstract` methods are declared without a body"),
            );
        }
        // A static method does not see the definition's type parameters.
        let saved_scope = self.type_scope.clone();
        if mods.is_static {
            self.type_scope.clear();
        }
        let own = self.declare_type_params(&method.type_params);
        self.push_type_params(&own);
        self.resolve_bounds(&method.type_params, &own);
        let params: Vec<Ty> = method
            .params
            .iter()
            .map(|param| self.resolve_type(param.ty))
            .collect();
        let ret = self.resolve_type(method.return_type);
        let is_async = method.modifiers.has(Modifier::Async);
        if is_async {
            if mods.is_abstract {
                self.error(
                    codes::E0149,
                    method.name.span,
                    "an `abstract` method cannot be `async`",
                    "`async` describes a body, and this method has none",
                );
            }
            self.async_return(ret, method.name.span);
        }
        self.type_scope = saved_scope;
        let name = &method.name.name;
        let info = &self.out.defs[id.0 as usize];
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
            kind: if mods.is_static {
                FnKind::Static
            } else {
                FnKind::Method
            },
            owner: Some(id),
            access: mods.access,
            this: None,
            is_abstract: mods.is_abstract,
            is_async,
            is_final: mods.is_final,
            slot: None,
            implicit: false,
            type_params: own,
        });
        if let Some(span) = self.override_annotation(&method.modifiers) {
            self.override_marks.insert(fid, span);
        }
        // A struct's declared `string toString()` replaces the generated text (§13.2).
        if !is_class && name == "toString" && params.is_empty() && !mods.is_static {
            let string = self.prim(P::String);
            if ret == string {
                self.out.defs[id.0 as usize].to_string = Some(fid);
            } else if !self.is_error(ret) {
                self.error(
                    codes::E0103,
                    self.ast[method.return_type].span,
                    "`toString()` must return `string`",
                    "change this to `string`",
                );
            }
        }
        self.out.defs[id.0 as usize]
            .methods
            .entry(name.clone())
            .or_default()
            .push(fid);
        Some(fid)
    }

    /// Specification §13.2: a struct cannot contain itself by value.
    pub(super) fn check_recursive_structs(&mut self) {
        for start in 0..self.out.defs.len() as u32 {
            let start = DefId(start);
            if self.recursive.contains(&start) {
                continue;
            }
            let Some(path) = self.containment_cycle(start) else {
                continue;
            };
            let mut chain: Vec<String> = Vec::new();
            for &(owner, field) in &path {
                let info = &self.out.defs[owner.0 as usize];
                chain.push(format!(
                    "{}.{}",
                    info.name, info.fields[field as usize].name
                ));
                self.recursive.insert(owner);
            }
            let info = &self.out.defs[start.0 as usize];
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
    fn containment_cycle(&self, start: DefId) -> Option<Vec<(DefId, u32)>> {
        let mut stack: Vec<(DefId, Vec<(DefId, u32)>)> = vec![(start, Vec::new())];
        let mut seen = HashSet::new();
        while let Some((current, path)) = stack.pop() {
            for (index, field) in self.out.defs[current.0 as usize].fields.iter().enumerate() {
                let TyKind::Struct { id, .. } = self.out.types.kind(field.ty) else {
                    continue;
                };
                let next = DefId(*id);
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
    pub(super) fn check_field_initializers(&mut self, id: DefId) {
        let fields: Vec<(ExprId, Ty)> = self.out.defs[id.0 as usize]
            .fields
            .iter()
            .filter_map(|f| f.init.map(|init| (init, f.ty)))
            .collect();
        self.enter_def(id);
        self.ref_owner = Some(super::init::RefOwner::Fields(id));
        for (init, ty) in fields {
            self.flow = Flow::start();
            self.scopes = vec![Vec::new()];
            self.context = Some(StructContext {
                id,
                this: None,
                is_constructor: false,
                pending_fields: Vec::new(),
                constructor_call: None,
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
        self.enter_function(id);
        self.ref_owner = Some(super::init::RefOwner::Function(id));
        self.return_type = Some(void);
        self.flow = Flow::start();
        self.loops.clear();
        self.scopes = vec![Vec::new()];
        self.context = Some(StructContext {
            id: owner,
            this: None,
            is_constructor: true,
            pending_fields: Vec::new(),
            constructor_call: None,
        });
        let is_class = self.is_class_def(owner);
        let this = self.declare_this(id, constructor.name.span, is_class);
        // Fields without any default must be assigned before `this` is complete. Hidden locals
        // (their names are not identifiers) let definite assignment track them.
        let fields: Vec<(String, Ty, Span, bool)> = self.out.defs[owner.0 as usize]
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
        // A class constructor may start with `this(...)` or `super(...)`; otherwise it
        // calls `super()` implicitly.
        let first_call =
            constructor
                .body
                .stmts
                .first()
                .and_then(|&stmt| match &self.ast[stmt].kind {
                    StmtKind::Expr(expr) => match &self.ast[*expr].kind {
                        ExprKind::Call { callee, .. }
                            if matches!(
                                self.ast[*callee].kind,
                                ExprKind::This | ExprKind::Super
                            ) =>
                        {
                            Some(*callee)
                        }
                        _ => None,
                    },
                    _ => None,
                });
        if let Some(context) = &mut self.context {
            context.this = this;
            context.pending_fields = pending;
            context.constructor_call = first_call;
        }
        if is_class && first_call.is_none() {
            self.implicit_super(owner, constructor.name.span);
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
        let info = &self.out.defs[context.id.0 as usize];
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
    pub(super) fn this_local(&mut self, span: Span, what: &str) -> Option<(LocalId, Ty)> {
        match &self.context {
            Some(StructContext {
                this: Some(local),
                id,
                ..
            }) => {
                let (local, id) = (*local, *id);
                self.note_capture(local);
                let in_constructor = self.context.as_ref().is_some_and(|c| c.is_constructor);
                if self.captured_here(local)
                    && in_constructor
                    && self.out.defs[id.0 as usize].kind == DefKind::Struct
                {
                    // A struct constructor builds `this` in place; methods cannot change it,
                    // so their closures can copy it.
                    self.push(
                        Diagnostic::error(format!(
                            "{what} of a struct cannot be used in a lambda in its constructor"
                        ))
                        .with_code(codes::E0140)
                        .with_primary(span, "uses the struct's `this` before it is complete")
                        .with_help("copy what the lambda needs into a local variable first"),
                    );
                    return None;
                }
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
    pub(super) fn check_this_complete(&mut self, span: Span, what: &str) {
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
    fn check_field_read(&mut self, owner: DefId, field: u32, span: Span) {
        // Only the constructor's own fields can be unassigned; inherited ones are set first.
        let Some(context) = self
            .context
            .as_ref()
            .filter(|c| c.is_constructor && c.id == owner)
        else {
            return;
        };
        if let Some(Some(local)) = context.pending_fields.get(field as usize).copied() {
            if !self.flow.is_assigned(local) && self.reported_reads.insert(local) {
                let name = &self.out.defs[context.id.0 as usize].fields[field as usize].name;
                self.push(
                    Diagnostic::error(format!("field `{name}` is used before it is assigned"))
                        .with_code(codes::E0111)
                        .with_primary(span, "may not have a value here"),
                );
            }
        }
    }

    /// A plain name that means `this.field`.
    pub(super) fn this_field(&mut self, owner: DefId, field: u32, span: Span) -> Ty {
        let name = self.out.defs[owner.0 as usize].fields[field as usize]
            .name
            .clone();
        if self.this_local(span, &format!("field `{name}`")).is_none() {
            return self.error_ty();
        }
        let access = self.out.defs[owner.0 as usize].fields[field as usize].access;
        let declared = self.out.defs[owner.0 as usize].fields[field as usize].span;
        self.note_use(span, declared);
        self.check_access(owner, access, span, &format!("field `{name}`"));
        self.check_field_read(owner, field, span);
        let ty = self.out.defs[owner.0 as usize].fields[field as usize].ty;
        // An inherited field of a generic superclass, as `this` sees it.
        match self.context.as_ref().map(|c| c.id) {
            Some(here) => {
                let this = self.out.defs[here.0 as usize].ty;
                self.member_ty(this, owner, ty)
            }
            None => ty,
        }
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

    // ===== member access =========================================================

    /// The struct or enum a member access goes through, for `Type.member`. A variable with
    /// the same name wins.
    fn type_object(&self, object: ExprId) -> Option<TypeRef> {
        match &self.ast[object].kind {
            ExprKind::Name { name, type_args } if type_args.is_empty() => {
                if self.lookup(&name.name).is_some() {
                    return None;
                }
                self.find_type(&name.name)
            }
            // `Files.Reader.open(...)`: a type through a namespace import.
            ExprKind::Member { object, name, .. } => {
                let module = self.namespace_object(*object)?;
                match self.export_of(module, &name.name)? {
                    modules::Entity::Type(found) => Some(found),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether code here can use a member of `owner` with `access` (Specification §11.2).
    pub(super) fn can_access(&self, owner: DefId, access: Access) -> bool {
        let here = self.context.as_ref().map(|c| c.id);
        match access {
            Access::Public => true,
            Access::Private => here == Some(owner),
            Access::Protected => here.is_some_and(|h| self.is_subclass(h, owner)),
        }
    }

    pub(super) fn check_access(&mut self, owner: DefId, access: Access, span: Span, what: &str) {
        if self.can_access(owner, access) {
            return;
        }
        let owner_name = &self.out.defs[owner.0 as usize].name;
        let (adjective, label) = match access {
            Access::Protected => (
                "protected",
                format!("only `{owner_name}` and its subclasses can use it"),
            ),
            _ => (
                "private",
                format!("only code inside `{owner_name}` can use it"),
            ),
        };
        self.error(codes::E0130, span, format!("{what} is {adjective}"), label);
    }

    pub(super) fn check_args(&mut self, args: &[ExprId]) {
        for &arg in args {
            self.check_expr(arg, None);
        }
    }

    fn kind_word(&self, def: DefId) -> &'static str {
        match self.out.defs[def.0 as usize].kind {
            DefKind::Struct => "struct",
            DefKind::Class => "class",
            DefKind::Interface => "interface",
        }
    }

    fn is_this_or_super(&self, expr: ExprId) -> bool {
        matches!(self.ast[expr].kind, ExprKind::This | ExprKind::Super)
    }

    /// The type of a member access's object, with `this` and `super` handled; also whether
    /// it is `super`. `whole` is false when only a field is read, which a constructor may do
    /// before every field is assigned.
    fn receiver_type(&mut self, object: ExprId, whole: bool) -> Option<(Ty, bool)> {
        let span = self.ast[object].span;
        let null_safe = self.null_safe_receiver;
        match self.ast[object].kind {
            ExprKind::This if whole => Some((self.this_value(object, span), false)),
            ExprKind::This => Some((self.this_object(object)?, false)),
            ExprKind::Super => {
                let (local, _) = self.this_local(span, "`super`")?;
                let class = self.context.as_ref().expect("`this` is in a struct").id;
                let parent = self.out.defs[class.0 as usize]
                    .parent
                    .filter(|_| self.is_class_def(class));
                let Some(parent) = parent else {
                    self.error(
                        codes::E0131,
                        span,
                        "`super` can only be used in a class",
                        "there is no superclass here",
                    );
                    return None;
                };
                // The superclass with the type arguments this class gives it.
                let ty = self.out.defs[class.0 as usize]
                    .parent_ty
                    .unwrap_or(self.out.defs[parent.0 as usize].ty);
                self.out
                    .resolutions
                    .insert(object, Resolution::Local(local));
                self.out.expr_types.insert(object, ty);
                if whole {
                    self.check_this_complete(span, "`super` is used");
                }
                Some((ty, true))
            }
            _ => {
                // With `?.` a nullable object is used as its non-null type; with `.` it is an
                // error (Specification §7.2).
                let ty = self.check_expr(object, None);
                let ty = if null_safe {
                    self.inner_of(ty).unwrap_or(ty)
                } else {
                    self.require_non_null(ty, span)
                };
                Some((ty, false))
            }
        }
    }

    /// Every field name of a definition and its superclasses, for suggestions.
    fn field_names(&self, def: DefId) -> Vec<String> {
        let mut names = Vec::new();
        let mut current = Some(def);
        while let Some(d) = current {
            names.extend(
                self.out.defs[d.0 as usize]
                    .fields
                    .iter()
                    .map(|f| f.name.clone()),
            );
            current = self.out.defs[d.0 as usize].parent;
        }
        names
    }

    fn method_names(&self, def: DefId) -> Vec<String> {
        self.ancestors(def)
            .into_iter()
            .flat_map(|d| self.out.defs[d.0 as usize].methods.keys().cloned())
            .collect()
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
        // `a?.b` is null when `a` is.
        let previous = std::mem::replace(&mut self.null_safe_receiver, null_safe);
        let ty = self.member_value_of(id, object, name, span);
        self.null_safe_receiver = previous;
        if null_safe { self.nullable_of(ty) } else { ty }
    }

    fn member_value_of(&mut self, id: ExprId, object: ExprId, name: &Ident, span: Span) -> Ty {
        if let Some(found) = self.type_object(object) {
            return self.static_member(id, found, name);
        }
        if let Some(module) = self.namespace_object(object) {
            return self.namespace_value(id, module, name);
        }
        let Some((ty, _)) = self.receiver_type(object, false) else {
            return self.error_ty();
        };
        if self.is_error(ty) {
            return ty;
        }
        // A type parameter's members are those of its bounds.
        let ty = self.bound_with_member(ty, &name.name, true);
        if let Some(def) = self.def_of(ty) {
            if let Some((owner, field)) = self.find_field(def, &name.name) {
                let f = &self.out.defs[owner.0 as usize].fields[field as usize];
                let (field_ty, access, declared) = (f.ty, f.access, f.span);
                self.note_use(name.span, declared);
                let field_ty = self.member_ty(ty, owner, field_ty);
                self.check_access(owner, access, name.span, &format!("field `{}`", name.name));
                if self.is_this_or_super(object) {
                    self.check_field_read(owner, field, name.span);
                }
                self.out
                    .resolutions
                    .insert(id, Resolution::Field(owner, field));
                return field_ty;
            }
            let is_struct = self.out.defs[def.0 as usize].kind == DefKind::Struct;
            if !self.find_methods(def, &name.name).is_empty()
                || (is_struct && name.name == "toString")
            {
                self.method_not_field(name);
            } else {
                let message = format!(
                    "{} `{}` has no field `{}`",
                    self.kind_word(def),
                    self.out.defs[def.0 as usize].name,
                    name.name
                );
                let candidates = self.field_names(def);
                let suggestion =
                    suggest(&name.name, candidates.iter().map(String::as_str)).map(str::to_string);
                self.unknown_member(message, name.span, suggestion);
            }
            return self.error_ty();
        }
        match self.out.types.kind(ty).clone() {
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
            TyKind::Array(_) if matches!(name.name.as_str(), "length" | "toString") => {
                self.method_not_field(name);
            }
            TyKind::Array(_) => self.unknown_member(
                format!("arrays have no field `{}`", name.name),
                name.span,
                None,
            ),
            _ => self.error(
                codes::E0126,
                span,
                format!("{} has no members", self.show(ty)),
                "no fields or methods",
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

    /// `Type.staticField` or `Enum.CONSTANT`.
    fn static_member(&mut self, id: ExprId, found: TypeRef, name: &Ident) -> Ty {
        match found {
            TypeRef::Def(s) => {
                if let Some(global) = self.find_static(s, &name.name) {
                    let g = &self.out.globals[global.0 as usize];
                    let (ty, access, owner) = (g.ty, g.access, g.owner.unwrap_or(s));
                    self.check_access(owner, access, name.span, &format!("`{}`", name.name));
                    self.out.resolutions.insert(id, Resolution::Global(global));
                    self.note_global(global);
                    let declared = self.out.globals[global.0 as usize].span;
                    self.note_use(name.span, declared);
                    return ty;
                }
                let info_name = self.out.defs[s.0 as usize].name.clone();
                if !self.find_methods(s, &name.name).is_empty() {
                    self.method_not_field(name);
                } else if self.find_field(s, &name.name).is_some() {
                    self.push(
                        Diagnostic::error(format!("`{}` is not a static field", name.name))
                            .with_code(codes::E0131)
                            .with_primary(name.span, "each value has its own")
                            .with_help(format!("read it from a value of type `{info_name}`")),
                    );
                } else {
                    let message = format!(
                        "{} `{info_name}` has no static member `{}`",
                        self.kind_word(s),
                        name.name
                    );
                    let candidates: Vec<String> = self.out.defs[s.0 as usize]
                        .statics
                        .keys()
                        .cloned()
                        .collect();
                    let suggestion = suggest(&name.name, candidates.iter().map(String::as_str))
                        .map(str::to_string);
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

    /// `value.method(args)`, `super.method(args)`, and `Type.method(args)`.
    pub(super) fn method_call(
        &mut self,
        callee: ExprId,
        object: ExprId,
        name: &Ident,
        null_safe: bool,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        // `a?.m()` is null when `a` is, and then does not evaluate the arguments.
        let previous = std::mem::replace(&mut self.null_safe_receiver, null_safe);
        let ty = self.method_call_of(callee, object, name, args, span);
        self.null_safe_receiver = previous;
        if null_safe { self.nullable_of(ty) } else { ty }
    }

    fn method_call_of(
        &mut self,
        callee: ExprId,
        object: ExprId,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        if let Some(found) = self.type_object(object) {
            return self.static_call(callee, found, name, args, span);
        }
        if let Some(module) = self.namespace_object(object) {
            return self.namespace_call(callee, module, name, args, span);
        }
        let Some((ty, via_super)) = self.receiver_type(object, true) else {
            self.check_args(args);
            return self.error_ty();
        };
        // `this` and `super` are not typed elsewhere; other objects keep their own type,
        // which `?.` must not replace with the non-null one.
        self.out.expr_types.entry(object).or_insert(ty);
        if self.is_error(ty) {
            self.check_args(args);
            return ty;
        }
        // Every value has `toString`, `hashCode`, and `equals`; for a type parameter they are
        // its type argument's own.
        if matches!(self.out.types.kind(ty), TyKind::Param { .. }) {
            if let Some(&(_, method)) = BuiltinMethod::VALUE.iter().find(|(n, _)| *n == name.name) {
                return self.builtin_call(callee, method, name, args, span);
            }
        }
        let ty = self.bound_with_member(ty, &name.name, false);
        if let TyKind::Param { name: param, .. } = self.out.types.kind(ty).clone() {
            self.unknown_method_message(
                format!("type parameter `{param}` has no method `{}`", name.name),
                name.span,
                None,
            );
            self.check_args(args);
            return self.error_ty();
        }
        if let Some(def) = self.def_of(ty) {
            let overloads = self.find_methods(def, &name.name);
            let def_name = self.out.defs[def.0 as usize].name.clone();
            if overloads.is_empty() {
                if self.out.defs[def.0 as usize].kind == DefKind::Struct {
                    if let Some(&(_, method)) =
                        BuiltinMethod::VALUE.iter().find(|(n, _)| *n == name.name)
                    {
                        return self.builtin_call(callee, method, name, args, span);
                    }
                }
                let message = format!(
                    "{} `{def_name}` has no method `{}`",
                    self.kind_word(def),
                    name.name
                );
                let mut candidates = self.method_names(def);
                candidates.push("toString".to_string());
                let suggestion =
                    suggest(&name.name, candidates.iter().map(String::as_str)).map(str::to_string);
                self.unknown_method_message(message, name.span, suggestion);
                self.check_args(args);
                return self.error_ty();
            }
            let instance: Vec<FnId> = overloads
                .iter()
                .copied()
                .filter(|&f| self.out.functions[f.0 as usize].kind == FnKind::Method)
                .collect();
            if instance.is_empty() {
                self.push(
                    Diagnostic::error(format!("`{}` is a static method", name.name))
                        .with_code(codes::E0131)
                        .with_primary(name.span, "called on a value")
                        .with_help(format!(
                            "call it on the type: `{def_name}.{}(...)`",
                            name.name
                        )),
                );
                self.check_args(args);
                return self.error_ty();
            }
            let explicit = match &self.ast[callee].kind {
                ExprKind::Member { type_args, .. } => type_args.clone(),
                _ => Vec::new(),
            };
            let ret =
                self.overloaded_call(callee, name, &instance, args, span, Some(ty), &explicit);
            self.check_chosen_access(callee, name);
            if via_super {
                if let Some(&Resolution::Function(chosen)) = self.out.resolutions.get(&callee) {
                    if self.out.functions[chosen.0 as usize].is_abstract {
                        self.error(
                            codes::E0134,
                            name.span,
                            format!(
                                "`super.{}` is abstract, so there is nothing to call",
                                name.name
                            ),
                            "abstract method",
                        );
                    }
                }
            }
            return ret;
        }
        match self.out.types.kind(ty).clone() {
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
            TyKind::Array(_) => {
                let method = match name.name.as_str() {
                    "length" => BuiltinMethod::Length,
                    "toString" => BuiltinMethod::ToString,
                    "hashCode" => BuiltinMethod::HashCode,
                    "equals" => BuiltinMethod::Equals,
                    _ => {
                        let message = format!("arrays have no method `{}`", name.name);
                        let suggestion = suggest(
                            &name.name,
                            ["length", "toString", "hashCode", "equals"].into_iter(),
                        )
                        .map(str::to_string);
                        self.unknown_method_message(message, name.span, suggestion);
                        self.check_args(args);
                        return self.error_ty();
                    }
                };
                self.builtin_call(callee, method, name, args, span)
            }
            _ => {
                self.error(
                    codes::E0124,
                    span,
                    format!("{} has no methods", self.show(ty)),
                    "no methods to call",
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

    /// Reports a call to a method or constructor this code cannot see.
    pub(super) fn check_chosen_access(&mut self, callee: ExprId, name: &Ident) {
        if let Some(&Resolution::Function(chosen)) = self.out.resolutions.get(&callee) {
            let sig = &self.out.functions[chosen.0 as usize];
            if let Some(owner) = sig.owner {
                let what = if sig.kind == FnKind::Constructor {
                    "this constructor".to_string()
                } else {
                    format!("method `{}`", name.name)
                };
                self.check_access(owner, sig.access, name.span, &what);
            }
        }
    }

    /// `Type.staticMethod(args)` and `Enum.values()`.
    fn static_call(
        &mut self,
        callee: ExprId,
        found: TypeRef,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        match found {
            TypeRef::Def(s) => {
                let overloads = self.find_methods(s, &name.name);
                let statics: Vec<FnId> = overloads
                    .iter()
                    .copied()
                    .filter(|&f| self.out.functions[f.0 as usize].kind == FnKind::Static)
                    .collect();
                if !statics.is_empty() {
                    let explicit = match &self.ast[callee].kind {
                        ExprKind::Member { type_args, .. } => type_args.clone(),
                        _ => Vec::new(),
                    };
                    let ret =
                        self.overloaded_call(callee, name, &statics, args, span, None, &explicit);
                    self.check_chosen_access(callee, name);
                    return ret;
                }
                let info_name = self.out.defs[s.0 as usize].name.clone();
                if overloads.is_empty() {
                    let message = format!(
                        "{} `{info_name}` has no static method `{}`",
                        self.kind_word(s),
                        name.name
                    );
                    let candidates = self.method_names(s);
                    let suggestion = suggest(&name.name, candidates.iter().map(String::as_str))
                        .map(str::to_string);
                    self.unknown_method_message(message, name.span, suggestion);
                } else {
                    self.push(
                        Diagnostic::error(format!("`{}` is not a static method", name.name))
                            .with_code(codes::E0131)
                            .with_primary(name.span, "called on the type itself")
                            .with_help(format!("call it on a value of type `{info_name}`")),
                    );
                }
            }
            TypeRef::Enum(e) => {
                if name.name == "values" {
                    if !args.is_empty() {
                        self.error(
                            codes::E0106,
                            span,
                            "`values` takes no arguments",
                            "wrong number of arguments",
                        );
                        self.check_args(args);
                        return self.error_ty();
                    }
                    self.out
                        .resolutions
                        .insert(callee, Resolution::Method(BuiltinMethod::Values));
                    let ty = self.out.enums[e.0 as usize].ty;
                    return self.out.types.array(ty);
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
            BuiltinMethod::Values => unreachable!("checked by static_call"),
            BuiltinMethod::HashCode => (vec![], integer),
            BuiltinMethod::Chars => {
                let character = self.prim(P::Character);
                (vec![], self.out.types.array(character))
            }
            // The receiver's own type: `a.compareTo(b)` needs `b` of the same type.
            BuiltinMethod::CompareTo
            | BuiltinMethod::Equals
            | BuiltinMethod::Wrapping(_)
            | BuiltinMethod::Checked(_)
            | BuiltinMethod::Saturating(_) => {
                let receiver = match &self.ast[callee].kind {
                    ExprKind::Member { object, .. } => self.out.expr_types.get(object).copied(),
                    _ => None,
                };
                let receiver = receiver
                    .map(|r| self.inner_of(r).unwrap_or(r))
                    .unwrap_or(integer);
                match method {
                    BuiltinMethod::CompareTo => (vec![receiver], integer),
                    BuiltinMethod::Equals => (vec![receiver], boolean),
                    BuiltinMethod::Checked(_) => (vec![receiver], self.nullable_of(receiver)),
                    _ => (vec![receiver], receiver),
                }
            }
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
            self.error(
                codes::E0117,
                span,
                "cannot assign through `?.`",
                "check the object with `!= null` first",
            );
            return None;
        }
        if let Some(module) = self.namespace_object(object) {
            let ty = self.namespace_value(target, module, name);
            if !self.is_error(ty) {
                self.error(
                    codes::E0112,
                    span,
                    format!("cannot assign to `{}`: it is imported", name.name),
                    "only the module that declares a variable can assign it",
                );
            }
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
        let (ty, _) = self.receiver_type(object, false)?;
        if self.is_error(ty) {
            return None;
        }
        let ty = self.bound_with_member(ty, &name.name, true);
        let Some(def) = self
            .def_of(ty)
            .filter(|&d| self.out.defs[d.0 as usize].kind != DefKind::Interface)
        else {
            self.error(
                codes::E0117,
                span,
                "cannot assign to this expression",
                format!("{} has no fields", self.show(ty)),
            );
            return None;
        };
        let Some((owner, field)) = self.find_field(def, &name.name) else {
            let message = format!(
                "{} `{}` has no field `{}`",
                self.kind_word(def),
                self.out.defs[def.0 as usize].name,
                name.name
            );
            let candidates = self.field_names(def);
            let suggestion =
                suggest(&name.name, candidates.iter().map(String::as_str)).map(str::to_string);
            self.unknown_member(message, name.span, suggestion);
            return None;
        };
        self.field_target(target, Some(object), owner, field, name, reads)
    }

    /// Assignment to a field: `object.field`, or a plain `field` (on `this`) when `object` is
    /// `None`.
    pub(super) fn field_target(
        &mut self,
        target: ExprId,
        object: Option<ExprId>,
        owner: DefId,
        field: u32,
        name: &Ident,
        reads: bool,
    ) -> Option<Ty> {
        let through_this = object.is_none_or(|o| self.is_this_or_super(o));
        if object.is_none() {
            self.this_local(name.span, &format!("field `{}`", name.name))?;
        }
        let (ty, access, is_final) = {
            let f = &self.out.defs[owner.0 as usize].fields[field as usize];
            (f.ty, f.access, f.is_final)
        };
        let declared = self.out.defs[owner.0 as usize].fields[field as usize].span;
        self.note_use(name.span, declared);
        // Through a generic object, the field's type has the object's type arguments.
        let receiver = match object {
            Some(o) => self.out.expr_types.get(&o).copied(),
            None => None,
        };
        let receiver = match receiver {
            Some(receiver) => Some(receiver),
            None => self
                .context
                .as_ref()
                .map(|c| self.out.defs[c.id.0 as usize].ty),
        };
        let ty = match receiver {
            Some(receiver) => {
                let receiver = self.inner_of(receiver).unwrap_or(receiver);
                let receiver = self.bound_with_member(receiver, &name.name, true);
                self.member_ty(receiver, owner, ty)
            }
            None => ty,
        };
        self.check_access(owner, access, name.span, &format!("field `{}`", name.name));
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
        // A struct is a value: changing its field changes the variable that holds it.
        if let Some(local) = object.and_then(|o| self.struct_root(o)) {
            self.note_capture(local);
            self.out.mutated.insert(local);
        }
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
                    self.check_field_read(owner, field, name.span);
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

    /// The local variable holding the struct value `object` is part of, as in `a.b` for `a`.
    fn struct_root(&self, object: ExprId) -> Option<LocalId> {
        let ty = *self.out.expr_types.get(&object)?;
        if self.is_reference(ty) {
            return None;
        }
        match &self.ast[object].kind {
            ExprKind::Name { .. } => match self.out.resolutions.get(&object)? {
                Resolution::Local(local) => Some(*local),
                _ => None,
            },
            ExprKind::Member { object: inner, .. } => self.struct_root(*inner),
            _ => None,
        }
    }

    /// Why fields of `object` (already checked) cannot change, if they cannot: a struct is a
    /// value, so a field changes only through a variable that holds it.
    fn place_problem(&self, object: Option<ExprId>) -> Option<PlaceProblem> {
        // Objects are references, so their fields change wherever the reference came from.
        if object.is_some_and(|o| {
            self.out
                .expr_types
                .get(&o)
                .is_some_and(|&t| self.is_reference(t))
        }) {
            return None;
        }
        let this_problem = || {
            let context = self.context.as_ref()?;
            let is_class = self.is_class_def(context.id);
            (!is_class && !context.is_constructor && context.this.is_some()).then(|| PlaceProblem {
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
            ExprKind::This | ExprKind::Super => this_problem(),
            ExprKind::Name { name, .. } => match self.out.resolutions.get(&object)? {
                Resolution::Local(local) => self.out.locals[local.0 as usize]
                    .is_final
                    .then(|| final_variable(&name.name)),
                Resolution::Global(global) => self.out.globals[global.0 as usize]
                    .is_final
                    .then(|| final_variable(&name.name)),
                Resolution::Field(owner, field) => {
                    let f = &self.out.defs[owner.0 as usize].fields[*field as usize];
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
                    let f = &self.out.defs[owner.0 as usize].fields[*field as usize];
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
            // An array element is a place of its own: the array is a reference.
            ExprKind::Error | ExprKind::Index { .. } => None,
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
        expected: Option<Ty>,
    ) -> Ty {
        let check_values = |checker: &mut Self| {
            for &(_, value) in fields {
                checker.check_expr(value, None);
            }
        };
        let found = if name.parts.len() > 1 {
            let found = self.qualified_type(name);
            if found.is_none() {
                check_values(self);
                return self.error_ty();
            }
            found
        } else {
            self.find_type(&name.parts[0].name)
        };
        let first = name.parts.last().expect("a name");
        if let Some(found) = found {
            let declared = self.type_ref_span(found);
            self.note_use(first.span, declared);
        }
        let s = match found {
            Some(TypeRef::Def(s)) if self.out.defs[s.0 as usize].kind == DefKind::Struct => s,
            Some(TypeRef::Def(s)) => {
                let kind = self.kind_word(s);
                self.error(
                    codes::E0131,
                    first.span,
                    format!("`{}` is a {kind}, not a struct", first.name),
                    format!("create objects with `new {}(...)`", first.name),
                );
                check_values(self);
                return self.error_ty();
            }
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
                    let names: Vec<String> = self.out.defs.iter().map(|s| s.name.clone()).collect();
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
        let mut struct_ty = self.out.defs[s.0 as usize].ty;
        // Values checked on their own, to infer the type arguments.
        let mut checked_values: HashMap<ExprId, Ty> = HashMap::new();
        let params = self.out.defs[s.0 as usize].type_params.clone();
        if !params.is_empty() || !type_args.is_empty() {
            let expected = expected.map(|e| self.inner_of(e).unwrap_or(e));
            if !type_args.is_empty() {
                struct_ty = self.apply_type_args(s, &Some(type_args.to_vec()), name.span);
            } else if let Some(e) = expected.filter(|&e| self.def_of(e) == Some(s)) {
                struct_ty = e;
            } else {
                let mut found: TypeMap = Vec::new();
                for (field_name, value) in fields {
                    let ty = self.check_expr(*value, None);
                    checked_values.insert(*value, ty);
                    if let Some(field) = self.out.defs[s.0 as usize].field(&field_name.name) {
                        let field_ty = self.out.defs[s.0 as usize].fields[field as usize].ty;
                        self.unify(field_ty, ty, &params, &mut found);
                    }
                }
                let mut args = Vec::new();
                for &param in &params {
                    match found.iter().find(|(p, _)| *p == param) {
                        Some(&(_, t)) => args.push(t),
                        None => {
                            let param_name = self.out.type_params[param as usize].name.clone();
                            self.push(
                                Diagnostic::error(format!(
                                    "cannot infer the type arguments of `{}`",
                                    first.name
                                ))
                                .with_code(codes::E0142)
                                .with_primary(
                                    span,
                                    format!("nothing here says what `{param_name}` is"),
                                )
                                .with_help(format!("write them: `{}<...> {{ ... }}`", first.name)),
                            );
                            return self.error_ty();
                        }
                    }
                }
                struct_ty = self.out.types.with_args(struct_ty, args);
                self.bound_checks.push((struct_ty, span));
            }
            if self.is_error(struct_ty) {
                for &(_, value) in fields {
                    if !checked_values.contains_key(&value) {
                        self.check_expr(value, None);
                    }
                }
                return struct_ty;
            }
        }
        let map = self.def_map(s, struct_ty);
        let struct_name = self.out.defs[s.0 as usize].name.clone();
        let inside = self.context.as_ref().is_some_and(|c| c.id == s);
        if self.out.defs[s.0 as usize].has_private_fields() && !inside {
            self.push(
                Diagnostic::error(format!("struct `{struct_name}` has private fields"))
                    .with_code(codes::E0130)
                    .with_primary(first.span, "cannot be written as a literal here")
                    .with_help("create it with one of its constructors or static methods"),
            );
            check_values(self);
            return struct_ty;
        }

        let count = self.out.defs[s.0 as usize].fields.len();
        let mut given: Vec<Option<Span>> = vec![None; count];
        for (field_name, value) in fields {
            let found = self.out.defs[s.0 as usize].field(&field_name.name);
            let Some(field) = found else {
                let info = &self.out.defs[s.0 as usize];
                let message = format!("struct `{}` has no field `{}`", info.name, field_name.name);
                let candidates: Vec<&str> = info.fields.iter().map(|f| f.name.as_str()).collect();
                let suggestion =
                    suggest(&field_name.name, candidates.into_iter()).map(str::to_string);
                self.unknown_member(message, field_name.span, suggestion);
                if !checked_values.contains_key(value) {
                    self.check_expr(*value, None);
                }
                continue;
            };
            if let Some(first_span) = given[field as usize] {
                self.push(
                    Diagnostic::error(format!("field `{}` is given twice", field_name.name))
                        .with_code(codes::E0127)
                        .with_primary(field_name.span, "given again here")
                        .with_secondary(first_span, "first given here"),
                );
                if !checked_values.contains_key(value) {
                    self.check_expr(*value, None);
                }
                continue;
            }
            given[field as usize] = Some(field_name.span);
            let ty = self.out.defs[s.0 as usize].fields[field as usize].ty;
            let ty = self.subst(ty, &map);
            if !checked_values.contains_key(value) {
                self.check_expr(*value, Some(ty));
            }
            self.coerce(*value, ty, "the field's type");
        }

        let missing: Vec<String> = self.out.defs[s.0 as usize]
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
        body: Option<&[Member]>,
        span: Span,
        expected: Option<Ty>,
    ) -> Ty {
        if let Some(members) = body {
            return self.anonymous_class(id, ty, args, members, span);
        }
        let target = self.resolve_type(ty);
        if self.is_error(target) {
            self.check_args(args);
            return target;
        }
        let type_span = self.ast[ty].span;
        let (TyKind::Struct { id: s, name, .. } | TyKind::Class { id: s, name, .. }) =
            self.out.types.kind(target).clone()
        else {
            self.error(
                codes::E0131,
                type_span,
                format!("cannot create {} with `new`", self.show(target)),
                "`new` calls a struct's constructor",
            );
            self.check_args(args);
            return self.error_ty();
        };
        if self.out.defs[s as usize].is_abstract {
            self.push(
                Diagnostic::error(format!(
                    "cannot create an object of abstract class `{name}`"
                ))
                .with_code(codes::E0134)
                .with_primary(type_span, "abstract class")
                .with_help("create one of its concrete subclasses instead"),
            );
            self.check_args(args);
            return self.error_ty();
        }
        let constructors = self.out.defs[s as usize].constructors.clone();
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
        // `new Box<>(...)`: the type arguments come from the target, or else the arguments.
        let mut target = target;
        let diamond = matches!(&self.ast[ty].kind, TypeKind::Named { args: Some(list), .. } if list.is_empty())
            && !self.out.defs[s as usize].type_params.is_empty();
        if diamond {
            match expected
                .and_then(|e| self.inner_of(e).or(Some(e)))
                .filter(|&e| self.def_of(e) == Some(DefId(s)))
            {
                Some(e) => target = e,
                None => self.infer_owner = true,
            }
        }
        self.overloaded_call(id, &ident, &constructors, args, span, Some(target), &[]);
        self.infer_owner = false;
        self.check_chosen_access(id, &ident);
        if diamond
            && self.def_of(target) == Some(DefId(s))
            && target == self.out.defs[s as usize].ty
        {
            let count = self.out.defs[s as usize].type_params.len();
            match self.out.type_args.get(&id) {
                Some(found) if found.len() >= count => {
                    let found = found[..count].to_vec();
                    target = self.out.types.with_args(target, found);
                    self.bound_checks.push((target, type_span));
                }
                _ => return self.error_ty(),
            }
        }
        target
    }
}
