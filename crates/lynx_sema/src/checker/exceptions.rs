//! Exceptions (Specification §20): `throw`, `try`/`catch`/`finally`, and try-with-resources.

use super::*;

impl Checker<'_> {
    /// A class or interface declared in `lynx:core`, such as `Exception`.
    pub(super) fn core_def(&self, name: &str) -> Option<DefId> {
        match self.type_decls.get(name)? {
            TypeRef::Def(def) => Some(*def),
            TypeRef::Enum(_) => None,
        }
    }

    /// Whether `ty` is `Exception` or one of its subclasses.
    fn is_exception(&self, ty: Ty) -> bool {
        match (self.core_def("Exception"), self.out.types.kind(ty)) {
            (Some(exception), TyKind::Class { id, .. }) => self.is_subclass(DefId(*id), exception),
            _ => false,
        }
    }

    /// `throw value`: the value must be a non-null exception.
    pub(super) fn throw_value(&mut self, value: ExprId) {
        let ty = self.check_expr(value, None);
        if !self.is_error(ty) && !self.is_exception(ty) {
            self.push(
                Diagnostic::error(format!(
                    "only exceptions can be thrown, found {}",
                    self.show(ty)
                ))
                .with_code(codes::E0138)
                .with_primary(self.ast[value].span, "not an exception")
                .with_help("throw a value of a class that extends `Exception`"),
            );
        }
        self.flow = self.flow.dead();
    }

    /// The closest class that every one of `types` extends.
    fn common_superclass(&self, types: &[Ty]) -> Option<Ty> {
        let first = self.def_of(*types.first()?)?;
        let mut current = Some(first);
        while let Some(candidate) = current {
            let all = types.iter().all(|&ty| {
                self.def_of(ty)
                    .is_some_and(|def| self.is_subclass(def, candidate))
            });
            if all {
                return Some(self.out.defs[candidate.0 as usize].ty);
            }
            current = self.out.defs[candidate.0 as usize].parent;
        }
        None
    }

    /// Facts that hold whether or not a `try` body ran to completion: only what was true
    /// before it, but anything assigned in `regions` may have happened.
    fn uncertain_flow(&mut self, before: &Flow, ends: &[Flow], regions: &[StmtId]) -> Flow {
        let mut flow = before.clone();
        for end in ends {
            for (i, &bit) in end.maybe.iter().enumerate() {
                if bit {
                    Flow::set(&mut flow.maybe, LocalId(i as u32));
                }
            }
        }
        let saved = std::mem::replace(&mut self.flow, flow);
        self.forget_narrowing_in_loop(regions, &[]);
        std::mem::replace(&mut self.flow, saved)
    }

    pub(super) fn try_statement(&mut self, attempt: &Try) {
        let before = self.flow.clone();
        // Resources are visible in the body only, and closed in reverse order.
        self.scopes.push(Vec::new());
        let closeable = self.core_def("Closeable");
        for resource in &attempt.resources {
            self.local_var(resource);
            let Some(&local) = self.scopes.last().and_then(|scope| scope.last()) else {
                continue;
            };
            let info = &mut self.out.locals[local.0 as usize];
            info.is_final = true;
            let ty = info.ty;
            let implements = closeable.is_some_and(|c| {
                let target = self.out.defs[c.0 as usize].ty;
                self.converts(ty, target)
            });
            if !implements && !self.is_error(ty) {
                self.push(
                    Diagnostic::error(format!(
                        "a resource must implement `Closeable`, found {}",
                        self.show(ty)
                    ))
                    .with_code(codes::E0138)
                    .with_primary(resource.name.span, "not closeable")
                    .with_note(
                        "try-with-resources calls `close()` on each resource (Specification §20.5)",
                    ),
                );
            }
        }
        self.block(&attempt.body);
        self.scopes.pop();
        let try_end = self.flow.clone();
        let regions: Vec<StmtId> = attempt.body.stmts.clone();

        // A catch starts with what held before the try: the body may have stopped anywhere.
        let catch_start = self.uncertain_flow(&before, std::slice::from_ref(&try_end), &regions);
        let mut ends = vec![try_end];
        let mut caught: Vec<(Ty, Span)> = Vec::new();
        let mut all_regions = regions.clone();
        for catch in &attempt.catches {
            self.flow = catch_start.clone();
            let mut types = Vec::new();
            for &written in &catch.types {
                let ty = self.resolve_type(written);
                let span = self.ast[written].span;
                if self.is_error(ty) {
                    continue;
                }
                if !self.is_exception(ty) {
                    self.push(
                        Diagnostic::error(format!("{} is not an exception type", self.show(ty)))
                            .with_code(codes::E0137)
                            .with_primary(span, "cannot be caught")
                            .with_help("catch `Exception` or one of its subclasses"),
                    );
                    continue;
                }
                let earlier = caught
                    .iter()
                    .find(|&&(other, _)| self.upcast_distance(ty, other).is_some() || ty == other);
                if let Some(&(other, other_span)) = earlier {
                    self.push(
                        Diagnostic::error(format!(
                            "unreachable catch: {} is already caught",
                            self.show(ty)
                        ))
                        .with_code(codes::E0137)
                        .with_primary(span, "can never match")
                        .with_secondary(other_span, format!("{} is caught here", self.show(other))),
                    );
                    continue;
                }
                // `catch (A | B e)` with related types: the wider one is enough.
                let related = types.iter().find(|&&(other, _)| {
                    self.upcast_distance(ty, other).is_some()
                        || self.upcast_distance(other, ty).is_some()
                });
                if let Some(&(other, other_span)) = related {
                    self.push(
                        Diagnostic::error(format!(
                            "unreachable catch: {} and {} are related",
                            self.show(other),
                            self.show(ty)
                        ))
                        .with_code(codes::E0137)
                        .with_primary(span, "one of these is enough")
                        .with_secondary(other_span, "the other alternative"),
                    );
                    continue;
                }
                types.push((ty, span));
            }
            caught.extend(types.iter().copied());
            let only_types: Vec<Ty> = types.iter().map(|&(ty, _)| ty).collect();
            let variable = self
                .common_superclass(&only_types)
                .unwrap_or_else(|| self.error_ty());
            self.scopes.push(Vec::new());
            if let Some(local) = self.declare_local(&catch.name, variable, true, false) {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
            self.block(&catch.body);
            self.scopes.pop();
            ends.push(self.flow.clone());
            all_regions.extend(&catch.body.stmts);
        }
        let mut after = ends
            .iter()
            .skip(1)
            .fold(ends[0].clone(), |acc, end| Flow::merge(&acc, end));
        if let Some(finally) = &attempt.finally {
            // `finally` runs on every path, after an exception too.
            let start = self.uncertain_flow(&before, &ends, &all_regions);
            self.flow = start;
            self.finally_depth += 1;
            self.block(finally);
            self.finally_depth -= 1;
            let done = self.flow.clone();
            for (i, &bit) in done.assigned.iter().enumerate() {
                if bit {
                    Flow::set(&mut after.assigned, LocalId(i as u32));
                }
            }
            if !done.reachable {
                after = after.dead();
            }
        }
        self.flow = after;
    }

    /// `return` inside `finally` would discard an exception that is being thrown.
    pub(super) fn check_return_in_finally(&mut self, span: Span) {
        if self.finally_depth > 0 {
            self.push(
                Diagnostic::error("`return` inside `finally`")
                    .with_code(codes::E0139)
                    .with_primary(span, "not allowed here")
                    .with_note("it would silently discard an exception that is being thrown (Specification §20.1)"),
            );
        }
    }
}
