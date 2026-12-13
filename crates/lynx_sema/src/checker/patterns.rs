//! Runtime type tests (Specification §8.2, §16.5): `x is T`, `x is T name`, `x as T` on
//! references, and the bindings they introduce.

use super::*;

impl Checker<'_> {
    /// Whether a value of static type `from` can be a `to` at run time, for `is`, `as`,
    /// and type patterns. Reports and returns false when it never can.
    pub(super) fn type_test(&mut self, from: Ty, to: Ty, span: Span, what: &str) -> bool {
        if self.is_error(from) || self.is_error(to) {
            return false;
        }
        // On a nullable value, testing for its own type (or a supertype) tests for null.
        let from = match self.inner_of(from) {
            Some(inner) if self.converts(inner, to) => return true,
            Some(inner) => inner,
            None => from,
        };
        // A test that always succeeds is allowed, such as on a narrowed local.
        if self.converts(from, to) {
            return true;
        }
        // Classes are copied for each set of type arguments, so `is Box<integer>` can be
        // tested; an interface's method tables are shared by all its type arguments.
        if matches!(self.out.types.kind(to), TyKind::Interface { args, .. } if !args.is_empty()) {
            self.push(
                Diagnostic::error(format!("{what} cannot check the type arguments of {}", self.show(to)))
                    .with_code(codes::E0141)
                    .with_primary(span, "a generic interface type")
                    .with_note("a value's class is known when the program runs, but not which type arguments an interface was implemented with"),
            );
            return false;
        }
        if !self.is_reference(from) {
            self.push(
                Diagnostic::error(format!(
                    "{what} needs a class or interface value here, found {}",
                    self.show(from)
                ))
                .with_code(codes::E0120)
                .with_primary(span, "not a reference")
                .with_note("only objects carry their type at run time"),
            );
            return false;
        }
        let possible = match self.def_of(to).map(|d| self.out.defs[d.0 as usize].kind) {
            // A boxed struct can hide behind an interface it implements, or `Object`.
            Some(DefKind::Struct) => {
                self.def_of(from) == Some(classes::OBJECT)
                    || self.upcast_distance(to, from).is_some()
            }
            // Down, up, or across to an interface: an object may implement more than its
            // static type says.
            Some(_) => {
                to == from
                    || self.upcast_distance(to, from).is_some()
                    || self.upcast_distance(from, to).is_some()
                    || matches!(self.out.types.kind(to), TyKind::Interface { .. })
                    || matches!(self.out.types.kind(from), TyKind::Interface { .. })
            }
            None => false,
        };
        if !possible {
            self.push(
                Diagnostic::error(format!(
                    "a value of type {} can never be {}",
                    self.show(from),
                    self.show(to)
                ))
                .with_code(codes::E0120)
                .with_primary(span, format!("{what} can never succeed"))
                .with_note("the two types are unrelated"),
            );
        }
        possible
    }

    /// `expr is T` and `expr is T name`.
    pub(super) fn is_test(
        &mut self,
        id: ExprId,
        expr: ExprId,
        target: TypeId,
        binding: Option<&Ident>,
    ) -> Ty {
        let from = self.check_expr(expr, None);
        let to = self.resolve_type(target);
        let span = Span::new(
            self.ast[expr].span.file,
            self.ast[expr].span.start,
            self.ast[target].span.end,
        );
        self.type_test(from, to, span, "`is`");
        if let Some(name) = binding {
            // Declared now, assigned only where the test is known to be true.
            if let Some(local) = self.declare_local(name, to, false, false) {
                self.is_bindings.insert(id, local);
            }
        }
        self.prim(P::Boolean)
    }

    /// The bindings of the `is` tests that are true whenever `cond` is: `cond` itself and
    /// the operands of `&&`.
    fn true_bindings(&self, cond: ExprId, out: &mut Vec<LocalId>) {
        match &self.ast[cond].kind {
            ExprKind::Is { .. } => out.extend(self.is_bindings.get(&cond)),
            ExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => {
                self.true_bindings(*lhs, out);
                self.true_bindings(*rhs, out);
            }
            _ => {}
        }
    }

    /// Code that runs only when `cond` is true can use its bindings.
    pub(super) fn assume_true(&mut self, cond: ExprId) {
        let mut bindings = Vec::new();
        self.true_bindings(cond, &mut bindings);
        for local in bindings {
            Flow::set(&mut self.flow.assigned, local);
            Flow::set(&mut self.flow.maybe, local);
        }
    }

    /// After code that assumed `cond`, its bindings return to their state in `saved`.
    pub(super) fn forget_bindings(&mut self, cond: ExprId, saved: &Flow) {
        let mut bindings = Vec::new();
        self.true_bindings(cond, &mut bindings);
        for local in bindings {
            let index = local.0 as usize;
            for (bits, old) in [
                (&mut self.flow.assigned, &saved.assigned),
                (&mut self.flow.maybe, &saved.maybe),
            ] {
                if let Some(bit) = bits.get_mut(index) {
                    *bit = old.get(index).copied().unwrap_or(false);
                }
            }
        }
    }
}
