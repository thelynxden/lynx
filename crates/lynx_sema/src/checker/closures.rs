//! Lambdas, closures, and anonymous classes (Specification §12.3, §18).
//!
//! A lambda is an anonymous class: the checker makes a class that implements the lambda's
//! functional interface with one method, whose body is the lambda's. Lambda bodies and
//! anonymous class methods are checked where they are written, inside the enclosing
//! function's scopes, so the enclosing locals they use are found and recorded as captures.

use super::*;

/// A lambda body or anonymous class method being checked.
pub(super) struct ClosureFrame {
    /// `scopes.len()` when it started: locals in scopes below are the enclosing function's.
    depth: usize,
    captures: Vec<LocalId>,
}

/// What a closure body replaces while it is checked, and gets back afterwards.
struct Saved {
    flow: Flow,
    loops: Vec<LoopContext>,
    return_type: Option<Ty>,
    context: Option<StructContext>,
    finally_depth: u32,
    in_async: bool,
}

impl Checker<'_> {
    /// The single abstract method of a functional interface (§12.3), or the abstract
    /// methods it has instead. Default and static methods do not count, nor methods a
    /// more specific interface gives a default for.
    pub(super) fn functional_method(&self, interface: DefId) -> Result<FnId, Vec<String>> {
        let mut family = vec![interface];
        family.extend(self.interface_closure(interface));
        let mut abstracts: Vec<FnId> = Vec::new();
        for &d in &family {
            for &f in &self.out.defs[d.0 as usize].vtable {
                let sig = &self.out.functions[f.0 as usize];
                let has_default = family.iter().any(|&other| {
                    self.out.defs[other.0 as usize].vtable.iter().any(|&g| {
                        let candidate = &self.out.functions[g.0 as usize];
                        !candidate.is_abstract
                            && candidate.name == sig.name
                            && candidate.params == sig.params
                    })
                });
                let duplicate = abstracts.iter().any(|&g| {
                    let seen = &self.out.functions[g.0 as usize];
                    seen.name == sig.name && seen.params == sig.params
                });
                if sig.is_abstract && !has_default && !duplicate {
                    abstracts.push(f);
                }
            }
        }
        match abstracts.as_slice() {
            [single] => Ok(*single),
            many => Err(many
                .iter()
                .map(|&f| format!("`{}`", self.out.functions[f.0 as usize].name))
                .collect()),
        }
    }

    /// A class for a lambda or anonymous class, implementing `interfaces` and extending
    /// `parent`.
    fn closure_class(
        &mut self,
        label: &str,
        parent: DefId,
        parent_ty: Ty,
        interfaces: Vec<Ty>,
        span: Span,
    ) -> DefId {
        self.closure_count += 1;
        let id = DefId(self.out.defs.len() as u32);
        // `#` keeps the name apart from every name a program can write.
        let name = format!("{label}#{}", self.closure_count);
        // The class is generic over the type parameters of the code around it.
        let params: Vec<(String, Ty)> = self.type_scope.clone();
        let type_params: Vec<u32> = params
            .iter()
            .filter_map(|&(_, t)| match self.out.types.kind(t) {
                TyKind::Param { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let ty = self.out.types.intern(TyKind::Class {
            id: id.0,
            name: name.clone(),
            args: params.iter().map(|&(_, t)| t).collect(),
        });
        self.out.defs.push(TypeDef {
            kind: DefKind::Class,
            name,
            span,
            ty,
            parent: Some(parent),
            parent_ty: Some(parent_ty),
            interface_tys: interfaces.clone(),
            interfaces: interfaces.iter().filter_map(|&i| self.def_of(i)).collect(),
            is_abstract: false,
            is_final: true,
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
        self.compute_supertypes(id);
        id
    }

    /// Starts checking a closure body where it is written.
    fn enter_closure(&mut self, return_type: Ty) -> Saved {
        let saved = Saved {
            flow: self.flow.clone(),
            loops: std::mem::take(&mut self.loops),
            return_type: self.return_type.replace(return_type),
            context: self.context.clone(),
            finally_depth: std::mem::replace(&mut self.finally_depth, 0),
            // A lambda's body is not `async`, even inside an `async` function.
            in_async: std::mem::replace(&mut self.in_async, false),
        };
        // The body may run later, after the enclosing code changed its locals, so none of
        // them stays narrowed inside it.
        self.flow.reachable = true;
        self.flow.dead_reported = false;
        self.flow.nonnull.clear();
        self.closures.push(ClosureFrame {
            depth: self.scopes.len(),
            captures: Vec::new(),
        });
        saved
    }

    fn leave_closure(&mut self, saved: Saved) -> Vec<LocalId> {
        let frame = self.closures.pop().expect("a closure frame");
        self.flow = saved.flow;
        self.loops = saved.loops;
        self.return_type = saved.return_type;
        self.context = saved.context;
        self.finally_depth = saved.finally_depth;
        self.in_async = saved.in_async;
        frame.captures
    }

    /// Records a use of `local` by the closures being checked that it is outside of.
    pub(super) fn note_capture(&mut self, local: LocalId) {
        let Some(index) = self.scopes.iter().position(|scope| scope.contains(&local)) else {
            return;
        };
        for frame in &mut self.closures {
            if index < frame.depth && !frame.captures.contains(&local) {
                frame.captures.push(local);
                self.out.captured.insert(local);
            }
        }
    }

    /// Whether the closure being checked captures `local`.
    pub(super) fn captured_here(&self, local: LocalId) -> bool {
        self.closures
            .last()
            .is_some_and(|frame| frame.captures.contains(&local))
    }

    fn not_functional(&mut self, span: Span, target: Option<Ty>, what: &str) {
        let mut diagnostic = Diagnostic::error(format!("{what} needs a functional interface type"))
            .with_code(codes::E0140)
            .with_primary(span, "no functional interface here");
        match target {
            Some(ty) => {
                diagnostic = diagnostic.with_note(format!(
                    "{} is not an interface with exactly one abstract method (Specification §12.3)",
                    self.show(ty)
                ));
            }
            None => {
                diagnostic = diagnostic.with_help(
                    "give it a type from its context, such as `Action run = () -> ...;`",
                );
            }
        }
        self.push(diagnostic);
    }

    /// `(params) -> body`, typed by its target (Specification §18.1).
    /// `unknowns` are type parameters of a generic call that the lambda's target still
    /// mentions; an expression body's type can decide them, as in `box.map(s -> s.length())`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lambda(
        &mut self,
        id: ExprId,
        params: &[LambdaParam],
        body: &LambdaBody,
        span: Span,
        unknowns: &[u32],
        expected: Option<Ty>,
    ) -> Ty {
        // A lambda is never null, so a nullable target means its inner type.
        let target = expected
            .filter(|&ty| !self.is_error(ty))
            .map(|ty| self.inner_of(ty).unwrap_or(ty));
        let interface = target.and_then(|ty| match self.out.types.kind(ty) {
            TyKind::Interface { id, .. } => Some(DefId(*id)),
            _ => None,
        });
        let method = interface.map(|i| (i, self.functional_method(i)));
        let (interface, method) = match method {
            Some((interface, Ok(method))) => (interface, method),
            Some((_, Err(abstracts))) => {
                let mut diagnostic = Diagnostic::error(format!(
                    "a lambda needs a functional interface type, and {} has {} abstract methods",
                    self.show(target.expect("an interface")),
                    abstracts.len()
                ))
                .with_code(codes::E0140)
                .with_primary(span, "not a functional interface");
                if !abstracts.is_empty() {
                    diagnostic =
                        diagnostic.with_note(format!("abstract methods: {}", abstracts.join(", ")));
                }
                diagnostic = diagnostic.with_help("implement it with an anonymous class instead");
                self.push(diagnostic);
                return self.error_ty();
            }
            None => {
                if expected.is_some_and(|ty| self.is_error(ty)) {
                    return self.error_ty();
                }
                self.not_functional(span, target, "a lambda");
                return self.error_ty();
            }
        };
        let sig = &self.out.functions[method.0 as usize];
        let (method_name, method_params, ret, method_owner) =
            (sig.name.clone(), sig.params.clone(), sig.ret, sig.owner);
        // `Function<string, integer>` makes `apply(T)` an `apply(string)`.
        let target_ty = target.expect("an interface type");
        let map = match method_owner {
            Some(owner) => self.owner_map(target_ty, owner),
            None => Vec::new(),
        };
        let method_params: Vec<Ty> = method_params.iter().map(|&p| self.subst(p, &map)).collect();
        let ret = self.subst(ret, &map);
        let _ = interface;
        if params.len() != method_params.len() {
            self.error(
                codes::E0140,
                span,
                format!(
                    "this lambda takes {} parameter{}, but `{method_name}` takes {}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    method_params.len()
                ),
                "wrong number of parameters",
            );
            return self.error_ty();
        }
        for (param, &expected_ty) in params.iter().zip(&method_params) {
            if let Some(written) = param.ty {
                let ty = self.resolve_type(written);
                if ty != expected_ty && !self.is_error(ty) {
                    self.push(
                        Diagnostic::error(format!(
                            "parameter `{}` must have type {}",
                            param.name.name,
                            self.show(expected_ty)
                        ))
                        .with_code(codes::E0103)
                        .with_primary(
                            self.ast[written].span,
                            format!("`{method_name}` takes {} here", self.show(expected_ty)),
                        ),
                    );
                }
            }
        }

        // The body first: it can decide type arguments that the class needs.
        let mut ret = ret;
        let mut target_ty = target.expect("an interface type");
        let saved = self.enter_closure(ret);
        self.scopes.push(Vec::new());
        for (param, &ty) in params.iter().zip(&method_params) {
            if let Some(local) = self.declare_local(&param.name, ty, false, true) {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        let void = self.prim(P::Void);
        let infers = !unknowns.is_empty()
            && self.mentions(ret, unknowns)
            && !method_params.iter().any(|&p| self.mentions(p, unknowns));
        match body {
            LambdaBody::Expr(expr) if infers => {
                let body_ty = self.check_expr(*expr, None);
                let mut found: TypeMap = Vec::new();
                self.unify(ret, body_ty, unknowns, &mut found);
                ret = self.subst(ret, &found);
                target_ty = self.subst(target_ty, &found);
                self.return_type = Some(ret);
                self.coerce(*expr, ret, "the method's return type");
            }
            LambdaBody::Expr(expr) => {
                if ret == void {
                    self.check_expr(*expr, None);
                } else {
                    self.check_expr(*expr, Some(ret));
                    self.coerce(*expr, ret, "the method's return type");
                }
            }
            LambdaBody::Block(block) => {
                self.block(block);
                if self.flow.reachable && ret != void && !self.is_error(ret) {
                    let end = Span::new(
                        block.span.file,
                        block.span.end.saturating_sub(1),
                        block.span.end,
                    );
                    self.error(
                        codes::E0108,
                        end,
                        "this lambda does not return a value on every path",
                        format!(
                            "this point can be reached without returning a {}",
                            self.show(ret)
                        ),
                    );
                }
            }
        }
        self.scopes.pop();
        let captures = self.leave_closure(saved);
        if self.mentions(target_ty, unknowns) {
            self.push(
                Diagnostic::error("cannot infer the type arguments this lambda needs")
                    .with_code(codes::E0142)
                    .with_primary(span, format!("its type would be {}", self.show(target_ty)))
                    .with_help(
                        "write the call's type arguments, or give the lambda an expression body",
                    ),
            );
            return self.error_ty();
        }

        // The class: Object, implementing the interface with one method.
        let object = classes::OBJECT;
        let object_ty = self.out.defs[object.0 as usize].ty;
        let class = self.closure_class("lambda", object, object_ty, vec![target_ty], span);
        let fid = FnId(self.out.functions.len() as u32);
        self.out.functions.push(FnSig {
            name: method_name.clone(),
            params: method_params.clone(),
            ret,
            span,
            kind: FnKind::Method,
            owner: Some(class),
            access: Access::Public,
            this: None,
            is_abstract: false,
            is_async: false,
            is_final: false,
            slot: None,
            implicit: false,
            type_params: Vec::new(),
        });
        self.out.defs[class.0 as usize]
            .methods
            .insert(method_name, vec![fid]);
        // The lambda implements the method without writing `@Override`.
        self.override_marks.insert(fid, span);
        self.build_vtable(class);
        self.build_itables(class);
        self.out.closures.insert(id, class);
        self.out.defs[class.0 as usize].captures = captures;
        target_ty
    }

    /// Whether a type mentions one of the type parameters `params`.
    pub(super) fn mentions(&self, ty: Ty, params: &[u32]) -> bool {
        match self.out.types.kind(ty) {
            TyKind::Param { id, .. } => params.contains(id),
            TyKind::Nullable(inner) | TyKind::Array(inner) => self.mentions(*inner, params),
            TyKind::Struct { args, .. }
            | TyKind::Class { args, .. }
            | TyKind::Interface { args, .. } => args.iter().any(|&a| self.mentions(a, params)),
            _ => false,
        }
    }

    /// `new T(args) { members }`: a class that extends `T`, or implements it when it is an
    /// interface (Specification §12.3).
    pub(super) fn anonymous_class(
        &mut self,
        id: ExprId,
        ty: TypeId,
        args: &[ExprId],
        members: &[Member],
        span: Span,
    ) -> Ty {
        let target = self.resolve_type(ty);
        if self.is_error(target) {
            self.check_args(args);
            return target;
        }
        let type_span = self.ast[ty].span;
        let object_ty = self.out.defs[classes::OBJECT.0 as usize].ty;
        let (parent, parent_ty, interfaces) = match self.out.types.kind(target).clone() {
            TyKind::Interface { .. } => {
                if !args.is_empty() {
                    self.error(
                        codes::E0106,
                        span,
                        "an anonymous class of an interface takes no arguments",
                        "interfaces have no constructors",
                    );
                    self.check_args(args);
                }
                (classes::OBJECT, object_ty, vec![target])
            }
            TyKind::Class {
                id: class, name, ..
            } if !self.out.defs[class as usize].is_final => {
                let constructors = self.out.defs[class as usize].constructors.clone();
                let ident = Ident {
                    name,
                    span: type_span,
                };
                self.overloaded_call(id, &ident, &constructors, args, span, Some(target), &[]);
                self.check_chosen_access(id, &ident);
                (DefId(class), target, Vec::new())
            }
            _ => {
                self.error(
                    codes::E0131,
                    type_span,
                    format!("cannot make an anonymous class of {}", self.show(target)),
                    "only interfaces and classes that are not `final`",
                );
                self.check_args(args);
                return self.error_ty();
            }
        };
        let base = self.out.types.display(target);
        let class = self.closure_class(&base, parent, parent_ty, interfaces, span);
        for member in members {
            if let Member::Constructor(constructor) = member {
                self.error(
                    codes::E0131,
                    constructor.name.span,
                    "an anonymous class cannot declare a constructor",
                    "it has no name to give one",
                );
            }
        }
        let bodies = self.declare_members(members, class);
        self.member_annotations(members);
        // `declare_members` gives classes without constructors an implicit one; an anonymous
        // class is created by its `new` instead, so that one never runs.
        for constructor in std::mem::take(&mut self.out.defs[class.0 as usize].constructors) {
            self.out.functions[constructor.0 as usize].is_abstract = true;
        }
        self.build_vtable(class);
        self.build_itables(class);
        self.out.closures.insert(id, class);

        // Field initializers run where the object is created, in the enclosing code.
        let saved_context = self.context.replace(StructContext {
            id: class,
            this: None,
            is_constructor: false,
            pending_fields: Vec::new(),
            constructor_call: None,
        });
        let fields: Vec<(ExprId, Ty)> = self.out.defs[class.0 as usize]
            .fields
            .iter()
            .filter_map(|f| f.init.map(|init| (init, f.ty)))
            .collect();
        for (init, field_ty) in fields {
            self.check_expr(init, Some(field_ty));
            self.coerce(init, field_ty, "the field's type");
        }
        self.context = saved_context;

        let mut captures = Vec::new();
        for body in bodies {
            if let structs::MemberBody::Method(method, fid) = body {
                for local in self.closure_method(method, fid, class) {
                    if !captures.contains(&local) {
                        captures.push(local);
                    }
                }
            }
        }
        // Captures of the methods are captures of the object; enclosing closures pass them on.
        for &local in &captures {
            self.note_capture(local);
        }
        self.out.defs[class.0 as usize].captures = captures;
        target
    }

    /// A method of an anonymous class, checked where the class is written.
    fn closure_method(&mut self, method: &Function, fid: FnId, class: DefId) -> Vec<LocalId> {
        let Some(body) = &method.body else {
            return Vec::new();
        };
        let (params, ret, kind) = {
            let sig = &self.out.functions[fid.0 as usize];
            (sig.params.clone(), sig.ret, sig.kind)
        };
        let saved = self.enter_closure(ret);
        self.context = Some(StructContext {
            id: class,
            this: None,
            is_constructor: false,
            pending_fields: Vec::new(),
            constructor_call: None,
        });
        self.scopes.push(Vec::new());
        if kind == FnKind::Method {
            let this = self.declare_this(fid, method.name.span, true);
            if let Some(context) = &mut self.context {
                context.this = this;
            }
        }
        for (param, ty) in method.params.iter().zip(params) {
            if let Some(local) = self.declare_local(&param.name, ty, param.is_final, true) {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        self.block(body);
        let void = self.prim(P::Void);
        if self.flow.reachable && ret != void && !self.is_error(ret) {
            let end = Span::new(
                body.span.file,
                body.span.end.saturating_sub(1),
                body.span.end,
            );
            self.error(
                codes::E0108,
                end,
                format!(
                    "`{}` does not return a value on every path",
                    method.name.name
                ),
                format!(
                    "this point can be reached without returning a {}",
                    self.show(ret)
                ),
            );
        }
        self.scopes.pop();
        self.leave_closure(saved)
    }
}
