//! Generics (Specification §15): type parameters, type arguments, bounds, and inference.
//!
//! Generic code is checked once, with each type parameter standing for any type that
//! satisfies its bounds. The IR lowering makes a copy for each set of type arguments.

use super::*;

/// The type arguments of each type parameter: `(parameter id, type)`.
pub(super) type TypeMap = Vec<(u32, Ty)>;

impl Checker<'_> {
    /// Declares type parameters; their bounds are resolved later.
    pub(super) fn declare_type_params(&mut self, params: &[TypeParam]) -> Vec<u32> {
        let mut ids: Vec<u32> = Vec::new();
        for param in params {
            if let Some(&earlier) = ids
                .iter()
                .find(|&&id| self.out.type_params[id as usize].name == param.name.name)
            {
                let span = self.out.type_params[earlier as usize].span;
                self.already_declared(&param.name, span);
                continue;
            }
            if self
                .type_scope
                .iter()
                .any(|(name, _)| *name == param.name.name)
            {
                self.error(
                    codes::E0101,
                    param.name.span,
                    format!("type parameter `{}` is already declared", param.name.name),
                    "an enclosing declaration has one with this name",
                );
            }
            ids.push(self.out.type_params.len() as u32);
            self.out.type_params.push(TypeParamDef {
                name: param.name.name.clone(),
                span: param.name.span,
                bounds: Vec::new(),
            });
        }
        ids
    }

    pub(super) fn param_ty(&mut self, id: u32) -> Ty {
        let name = self.out.type_params[id as usize].name.clone();
        self.out.types.intern(TyKind::Param { id, name })
    }

    /// Puts type parameters in scope, after those already there.
    pub(super) fn push_type_params(&mut self, ids: &[u32]) {
        for &id in ids {
            let ty = self.param_ty(id);
            let name = self.out.type_params[id as usize].name.clone();
            self.type_scope.push((name, ty));
        }
    }

    /// The type parameters in scope inside a definition's members (not its static ones).
    pub(super) fn enter_def(&mut self, def: DefId) {
        let file = self.out.defs[def.0 as usize].span.file;
        self.enter_file(file);
        self.type_scope.clear();
        let ids = self.out.defs[def.0 as usize].type_params.clone();
        self.push_type_params(&ids);
    }

    /// The type parameters in scope inside a function or method.
    pub(super) fn enter_function(&mut self, function: FnId) {
        let sig = &self.out.functions[function.0 as usize];
        let (owner, kind, own) = (sig.owner, sig.kind, sig.type_params.clone());
        self.enter_file(sig.span.file);
        self.type_scope.clear();
        if let Some(owner) = owner.filter(|_| kind != FnKind::Static) {
            let ids = self.out.defs[owner.0 as usize].type_params.clone();
            self.push_type_params(&ids);
        }
        self.push_type_params(&own);
    }

    /// Resolves the bounds of type parameters, with them in scope.
    pub(super) fn resolve_bounds(&mut self, params: &[TypeParam], ids: &[u32]) {
        for (param, &id) in params.iter().zip(ids) {
            let mut bounds = Vec::new();
            let mut has_class = false;
            for &bound in &param.bounds {
                let ty = self.resolve_type(bound);
                let span = self.ast[bound].span;
                match self.out.types.kind(ty) {
                    TyKind::Error => {}
                    TyKind::Interface { .. } => bounds.push(ty),
                    TyKind::Class { .. } if !has_class && bounds.is_empty() => {
                        has_class = true;
                        bounds.push(ty);
                    }
                    TyKind::Class { .. } => self.error(
                        codes::E0141,
                        span,
                        "a class bound must come first, and there can be only one",
                        "a type argument extends one class",
                    ),
                    _ => self.error(
                        codes::E0141,
                        span,
                        format!("{} cannot be a bound", self.show(ty)),
                        "bounds are classes and interfaces",
                    ),
                }
            }
            self.out.type_params[id as usize].bounds = bounds;
        }
    }

    /// `T` in `T`'s own scope, or `None` when no type parameter has this name.
    pub(super) fn find_type_param(&self, name: &str) -> Option<Ty> {
        self.type_scope
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|&(_, ty)| ty)
    }

    /// `Name<args>` for a generic definition, checking the number of arguments. The diamond
    /// `<>` gives the definition's own parameters, for `new` to infer.
    pub(super) fn apply_type_args(
        &mut self,
        def: DefId,
        args: &Option<Vec<TypeId>>,
        span: Span,
    ) -> Ty {
        let info = &self.out.defs[def.0 as usize];
        let (base, count, name) = (info.ty, info.type_params.len(), info.name.clone());
        let written = match args {
            Some(list) if list.is_empty() && count > 0 => return base,
            Some(list) => list.clone(),
            None if count == 0 => return base,
            None => {
                self.push(
                    Diagnostic::error(format!("`{name}` needs type arguments"))
                        .with_code(codes::E0141)
                        .with_primary(span, format!("`{name}` takes {count}"))
                        .with_help(format!("write them, such as `{name}<integer>`")),
                );
                return self.error_ty();
            }
        };
        let resolved: Vec<Ty> = written.iter().map(|&t| self.resolve_type(t)).collect();
        if resolved.len() != count {
            self.error(
                codes::E0141,
                span,
                format!(
                    "`{name}` takes {count} type argument{}, but {} {} given",
                    if count == 1 { "" } else { "s" },
                    resolved.len(),
                    if resolved.len() == 1 { "was" } else { "were" }
                ),
                "wrong number of type arguments",
            );
            return self.error_ty();
        }
        if resolved.iter().any(|&t| self.is_error(t)) {
            return self.error_ty();
        }
        let mut resolved = resolved;
        // `Task<void>`: a task without a value, which holds lynx:core's `__Void`.
        if self.is_task_def(def)
            && self.out.types.is(resolved[0], P::Void)
            && let Some(void) = self.void_struct()
        {
            resolved[0] = void;
        }
        for (&arg, &written) in resolved.iter().zip(&written) {
            if self.out.types.is(arg, P::Void) {
                self.error(
                    codes::E0141,
                    self.ast[written].span,
                    "`void` cannot be a type argument",
                    "not a type of values",
                );
                return self.error_ty();
            }
        }
        let ty = self.out.types.with_args(base, resolved);
        self.bound_checks.push((ty, span));
        ty
    }

    /// The supertypes of every definition, in its own type parameters. Parents and
    /// interfaces must be resolved.
    pub(super) fn compute_supertypes(&mut self, def: DefId) {
        let mut found: Vec<Ty> = Vec::new();
        let info = &self.out.defs[def.0 as usize];
        let mut queue: std::collections::VecDeque<Ty> = info.parent_types().collect();
        while let Some(ty) = queue.pop_front() {
            if found.contains(&ty) || self.def_of(ty) == Some(def) {
                continue;
            }
            found.push(ty);
            let Some(d) = self.def_of(ty) else { continue };
            let map = self.def_map(d, ty);
            let parents: Vec<Ty> = self.out.defs[d.0 as usize].parent_types().collect();
            for parent in parents {
                let parent = self.subst(parent, &map);
                queue.push_back(parent);
            }
        }
        self.out.defs[def.0 as usize].supertypes = found;
    }

    /// Each type parameter of `def` with its argument in `ty`, an instance of `def`.
    pub(super) fn def_map(&self, def: DefId, ty: Ty) -> TypeMap {
        let params = &self.out.defs[def.0 as usize].type_params;
        params
            .iter()
            .copied()
            .zip(self.out.types.args(ty).iter().copied())
            .collect()
    }

    pub(super) fn subst(&mut self, ty: Ty, map: &[(u32, Ty)]) -> Ty {
        if map.is_empty() {
            return ty;
        }
        self.out.types.substitute(ty, &|id| {
            map.iter().find(|(p, _)| *p == id).map(|&(_, t)| t)
        })
    }

    /// `ty` (or a supertype of it) as an instance of `def`: `ArrayList<string>` as `List`
    /// is `List<string>`.
    pub(super) fn instance_of(&mut self, ty: Ty, def: DefId) -> Option<Ty> {
        let own = self.def_of(ty)?;
        if own == def {
            return Some(ty);
        }
        let map = self.def_map(own, ty);
        let found = self.out.defs[own.0 as usize]
            .supertypes
            .iter()
            .copied()
            .find(|&s| self.def_of(s) == Some(def))?;
        Some(self.subst(found, &map))
    }

    /// The type arguments a member of `owner` sees through `receiver`.
    pub(super) fn owner_map(&mut self, receiver: Ty, owner: DefId) -> TypeMap {
        if self.out.defs[owner.0 as usize].type_params.is_empty() {
            return Vec::new();
        }
        match self.instance_of(receiver, owner) {
            Some(instance) => self.def_map(owner, instance),
            None => Vec::new(),
        }
    }

    /// A method's parameter and return types as seen from inside `def`, which inherits it:
    /// `compareTo(T)` of `Comparable<string>` is `compareTo(string)`.
    pub(super) fn signature_in(&mut self, def: DefId, f: FnId) -> (Vec<Ty>, Ty) {
        let sig = &self.out.functions[f.0 as usize];
        let (owner, params, ret) = (sig.owner, sig.params.clone(), sig.ret);
        let Some(owner) = owner else {
            return (params, ret);
        };
        let this = self.out.defs[def.0 as usize].ty;
        let map = self.owner_map(this, owner);
        let params = params.iter().map(|&p| self.subst(p, &map)).collect();
        let ret = self.subst(ret, &map);
        (params, ret)
    }

    /// For a type parameter, the first bound with a field (or method) called `name`, whose
    /// members the parameter has; other types are returned as they are.
    pub(super) fn bound_with_member(&self, ty: Ty, name: &str, field: bool) -> Ty {
        let TyKind::Param { id, .. } = self.out.types.kind(ty) else {
            return ty;
        };
        self.out.type_params[*id as usize]
            .bounds
            .iter()
            .copied()
            .find(|&b| {
                self.def_of(b).is_some_and(|d| {
                    if field {
                        self.find_field(d, name).is_some()
                    } else {
                        !self.find_methods(d, name).is_empty()
                    }
                })
            })
            .unwrap_or(ty)
    }

    /// The type of a member declared as `ty` in `owner`, seen through `receiver`.
    pub(super) fn member_ty(&mut self, receiver: Ty, owner: DefId, ty: Ty) -> Ty {
        let map = self.owner_map(receiver, owner);
        self.subst(ty, &map)
    }

    /// Whether `generic`, with `map` applied, is `concrete`, without making new types.
    pub(super) fn same_after(&self, generic: Ty, map: &[(u32, Ty)], concrete: Ty) -> bool {
        if generic == concrete && !self.out.types.has_params(generic) {
            return true;
        }
        match (self.out.types.kind(generic), self.out.types.kind(concrete)) {
            (TyKind::Param { id, .. }, _) => match map.iter().find(|(p, _)| p == id) {
                Some(&(_, t)) => t == concrete,
                None => generic == concrete,
            },
            (TyKind::Nullable(a), TyKind::Nullable(b)) | (TyKind::Array(a), TyKind::Array(b)) => {
                self.same_after(*a, map, *b)
            }
            (TyKind::Nullable(a), _) => {
                // `T?` with `T` a nullable type is that type.
                matches!(self.out.types.kind(*a), TyKind::Param { .. })
                    && self.out.types.kind(concrete) != &TyKind::Null
                    && matches!(self.out.types.kind(concrete), TyKind::Nullable(_))
                    && self.same_after(*a, map, concrete)
            }
            (
                TyKind::Struct { id: a, args: x, .. }
                | TyKind::Class { id: a, args: x, .. }
                | TyKind::Interface { id: a, args: x, .. },
                TyKind::Struct { id: b, args: y, .. }
                | TyKind::Class { id: b, args: y, .. }
                | TyKind::Interface { id: b, args: y, .. },
            ) => {
                a == b
                    && x.len() == y.len()
                    && x.iter().zip(y).all(|(&p, &q)| self.same_after(p, map, q))
            }
            _ => false,
        }
    }

    /// Whether a type argument satisfies a bound, both with type arguments applied.
    pub(super) fn satisfies(&mut self, arg: Ty, bound: Ty) -> bool {
        if self.is_error(arg) || self.is_error(bound) || arg == bound {
            return true;
        }
        match self.out.types.kind(arg).clone() {
            TyKind::Param { id, .. } => {
                let bounds = self.out.type_params[id as usize].bounds.clone();
                bounds.into_iter().any(|b| self.satisfies(b, bound))
            }
            // Numbers, characters, and strings compare with themselves.
            TyKind::Primitive(p) => {
                (crate::types::is_numeric(p) || matches!(p, P::Character | P::String))
                    && self.is_comparable_of(bound, arg)
            }
            _ => self.upcast_distance(arg, bound).is_some(),
        }
    }

    /// Whether `ty` is `Comparable<of>` from `lynx:core`.
    pub(super) fn is_comparable_of(&self, ty: Ty, of: Ty) -> bool {
        match self.out.types.kind(ty) {
            TyKind::Interface { id, args, .. } => {
                self.out.defs[*id as usize].name == "Comparable"
                    && Some(self.out.defs[*id as usize].span.file) == self.core
                    && args.as_slice() == [of]
            }
            _ => false,
        }
    }

    /// Reports type arguments that do not satisfy their parameters' bounds.
    pub(super) fn check_bounds(&mut self) {
        for (ty, span) in std::mem::take(&mut self.bound_checks) {
            let Some(def) = self.def_of(ty) else { continue };
            let map = self.def_map(def, ty);
            self.check_args_bounds(&map, span);
        }
    }

    /// Reports each type argument in `map` that does not satisfy its parameter's bounds.
    pub(super) fn check_args_bounds(&mut self, map: &[(u32, Ty)], span: Span) -> bool {
        let mut ok = true;
        for &(param, arg) in map {
            let bounds = self.out.type_params[param as usize].bounds.clone();
            for bound in bounds {
                let bound = self.subst(bound, map);
                if !self.satisfies(arg, bound) {
                    ok = false;
                    let name = self.out.type_params[param as usize].name.clone();
                    self.push(
                        Diagnostic::error(format!(
                            "{} does not satisfy the bound of `{name}`",
                            self.show(arg)
                        ))
                        .with_code(codes::E0141)
                        .with_primary(span, format!("`{name}` must extend {}", self.show(bound)))
                        .with_secondary(
                            self.out.type_params[param as usize].span,
                            "type parameter declared here",
                        ),
                    );
                }
            }
        }
        ok
    }

    /// Learns type arguments from a parameter type and an argument type: `List<T>` and
    /// `List<string>` give `T = string`. Returns `false` on a conflict.
    pub(super) fn unify(
        &mut self,
        param: Ty,
        arg: Ty,
        unknowns: &[u32],
        found: &mut TypeMap,
    ) -> bool {
        match self.out.types.kind(param).clone() {
            TyKind::Param { id, .. } if unknowns.contains(&id) => {
                if matches!(self.out.types.kind(arg), TyKind::Null | TyKind::Error) {
                    return true;
                }
                match found.iter().position(|(p, _)| *p == id) {
                    None => {
                        found.push((id, arg));
                        true
                    }
                    Some(i) => {
                        let known = found[i].1;
                        if known == arg {
                            return true;
                        }
                        // Two numbers give their common type (Specification §8.2).
                        let common = match (
                            self.out.types.primitive(known),
                            self.out.types.primitive(arg),
                        ) {
                            (Some(a), Some(b))
                                if crate::types::is_numeric(a) && crate::types::is_numeric(b) =>
                            {
                                crate::types::common_numeric(a, b)
                            }
                            _ => None,
                        };
                        match common {
                            Some(p) => {
                                found[i].1 = self.prim(p);
                                true
                            }
                            None => false,
                        }
                    }
                }
            }
            TyKind::Nullable(inner) => {
                let arg = self.inner_of(arg).unwrap_or(arg);
                self.unify(inner, arg, unknowns, found)
            }
            TyKind::Array(element) => match self.out.types.kind(arg).clone() {
                TyKind::Array(arg_element) => self.unify(element, arg_element, unknowns, found),
                _ => true,
            },
            TyKind::Struct { id, args, .. }
            | TyKind::Class { id, args, .. }
            | TyKind::Interface { id, args, .. }
                if !args.is_empty() =>
            {
                let arg = self.inner_of(arg).unwrap_or(arg);
                let Some(instance) = self.instance_of(arg, DefId(id)) else {
                    return true;
                };
                let instance_args = self.out.types.args(instance).to_vec();
                args.iter()
                    .zip(instance_args)
                    .all(|(&p, a)| self.unify(p, a, unknowns, found))
            }
            _ => true,
        }
    }
}

impl TypeDef {
    /// The direct superclass and interfaces, with type arguments.
    pub(super) fn parent_types(&self) -> impl Iterator<Item = Ty> + '_ {
        self.parent_ty
            .into_iter()
            .chain(self.interface_tys.iter().copied())
    }
}
