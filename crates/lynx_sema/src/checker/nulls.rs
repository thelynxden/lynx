//! Null safety (Specification §7): `null`, `T?`, `?.`, `??`, `??=`, `!!`, and narrowing a
//! nullable local or parameter to its non-null type after a check.

use super::*;

impl Checker<'_> {
    pub(super) fn inner_of(&self, ty: Ty) -> Option<Ty> {
        match self.out.types.kind(ty) {
            TyKind::Nullable(inner) => Some(*inner),
            _ => None,
        }
    }

    /// `T?` and the type of `null`: types whose values may be null.
    pub(super) fn may_be_null(&self, ty: Ty) -> bool {
        matches!(self.out.types.kind(ty), TyKind::Nullable(_) | TyKind::Null)
    }

    /// `T?` for a type `T`; nullable types, `void`, and errors stay as they are.
    pub(super) fn nullable_of(&mut self, ty: Ty) -> Ty {
        if self.may_be_null(ty) || self.is_error(ty) || self.out.types.is(ty, P::Void) {
            ty
        } else {
            self.out.types.nullable(ty)
        }
    }

    /// Using a member of a value that may be null is an error; returns the non-null type so
    /// checking goes on without more errors.
    pub(super) fn require_non_null(&mut self, ty: Ty, span: Span) -> Ty {
        let Some(inner) = self.inner_of(ty) else {
            return ty;
        };
        self.push(
            Diagnostic::error(format!("this value may be null: it is {}", self.show(ty)))
                .with_code(codes::E0136)
                .with_primary(span, "may be null")
                .with_help("check it with `!= null` first, or use `?.`, `??`, or `!!`"),
        );
        inner
    }

    /// `a ?? b`: `b` when `a` is null. The result is non-null when `b` is.
    pub(super) fn coalesce(&mut self, lhs: ExprId, rhs: ExprId, expected: Option<Ty>) -> Ty {
        let hint = expected.map(|e| self.nullable_of(e));
        let left = self.check_expr(lhs, hint);
        if self.is_error(left) {
            self.check_expr(rhs, None);
            return left;
        }
        // A left side that is never null (such as a narrowed local) is its own result.
        let Some(inner) = self.inner_of(left) else {
            self.check_expr(rhs, Some(left));
            self.coerce(rhs, left, "the left side's type");
            return left;
        };
        let right = self.check_expr(rhs, Some(inner));
        if self.may_be_null(right) {
            self.coerce(rhs, left, "the left side's type");
            left
        } else {
            self.coerce(rhs, inner, "the left side's type");
            inner
        }
    }

    fn never_null(&mut self, expr: ExprId, ty: Ty, what: &str) {
        self.push(
            Diagnostic::error(format!("{what} is never null"))
                .with_code(codes::E0136)
                .with_primary(self.ast[expr].span, format!("this is {}", self.show(ty)))
                .with_note("only `T?` values can be null"),
        );
    }

    /// `a ??= b`: assigns `b` to `a` when `a` is null.
    pub(super) fn coalesce_assign(&mut self, target: ExprId, value: ExprId) -> Ty {
        let Some(target_ty) = self.assign_target(target, true) else {
            self.check_expr(value, None);
            return self.error_ty();
        };
        let Some(inner) = self.inner_of(target_ty) else {
            if !self.is_error(target_ty) {
                self.never_null(target, target_ty, "the target of `??=`");
            }
            self.check_expr(value, None);
            return target_ty;
        };
        let value_ty = self.check_expr(value, Some(inner));
        let to = if self.may_be_null(value_ty) {
            target_ty
        } else {
            inner
        };
        self.coerce(value, to, "the target's type");
        // Afterwards the target has a value unless the fallback could be null.
        let nonnull = !self.may_be_null(value_ty);
        self.after_assignment(target, nonnull);
        target_ty
    }

    /// `a!!`: `a` as non-null; throws `NullException` when it is null.
    pub(super) fn non_null_assert(&mut self, operand: ExprId) -> Ty {
        let ty = self.check_expr(operand, None);
        self.inner_of(ty).unwrap_or(ty)
    }

    // ===== narrowing =============================================================

    /// The nullable local a plain name refers to, if any.
    fn nullable_local(&self, expr: ExprId) -> Option<LocalId> {
        let ExprKind::Name { .. } = self.ast[expr].kind else {
            return None;
        };
        match self.out.resolutions.get(&expr)? {
            Resolution::Local(local)
                if self
                    .inner_of(self.out.locals[local.0 as usize].ty)
                    .is_some() =>
            {
                Some(*local)
            }
            _ => None,
        }
    }

    fn is_null_literal(&self, expr: ExprId) -> bool {
        matches!(self.ast[expr].kind, ExprKind::Literal(Literal::Null))
    }

    /// Nullable locals known to be non-null when `cond` is `when` (Specification §7.3).
    fn null_facts(&self, cond: ExprId, when: bool, out: &mut Vec<LocalId>) {
        match &self.ast[cond].kind {
            ExprKind::Binary {
                op: op @ (BinaryOp::Eq | BinaryOp::NotEq),
                lhs,
                rhs,
            } => {
                let variable = if self.is_null_literal(*rhs) {
                    *lhs
                } else if self.is_null_literal(*lhs) {
                    *rhs
                } else {
                    return;
                };
                if (*op == BinaryOp::NotEq) == when {
                    out.extend(self.nullable_local(variable));
                }
            }
            ExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } if when => {
                self.null_facts(*lhs, true, out);
                self.null_facts(*rhs, true, out);
            }
            ExprKind::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } if !when => {
                self.null_facts(*lhs, false, out);
                self.null_facts(*rhs, false, out);
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                operand,
            } => self.null_facts(*operand, !when, out),
            // A value that passes a type test is not null.
            ExprKind::Is { expr, .. } if when => out.extend(self.nullable_local(*expr)),
            _ => {}
        }
    }

    /// Code that runs only when `cond` is `when` treats its checked locals as non-null.
    pub(super) fn assume_not_null(&mut self, cond: ExprId, when: bool) {
        let mut facts = Vec::new();
        self.null_facts(cond, when, &mut facts);
        for local in facts {
            self.narrow(local);
        }
    }

    /// Treats `local` as non-null from here, unless a closure can change it.
    pub(super) fn narrow(&mut self, local: LocalId) {
        if !self
            .closure_modified
            .contains(&self.out.locals[local.0 as usize].name)
        {
            Flow::set(&mut self.flow.nonnull, local);
        }
    }

    /// The names a lambda or anonymous class among `stmts` assigns.
    pub(super) fn assigned_in_closures(&self, stmts: &[StmtId]) -> HashSet<String> {
        let mut names = Assigned::default();
        for &stmt in stmts {
            self.assigned_in_stmt(stmt, &mut names);
        }
        names.in_closures
    }

    pub(super) fn is_narrowed(&self, local: LocalId) -> bool {
        Flow::get(&self.flow.nonnull, local)
    }

    /// After `target = value`, a nullable local is non-null exactly when the value is.
    pub(super) fn after_assignment(&mut self, target: ExprId, nonnull: bool) {
        let Some(local) = self.nullable_local(target) else {
            return;
        };
        if nonnull {
            self.narrow(local);
        } else if let Some(bit) = self.flow.nonnull.get_mut(local.0 as usize) {
            *bit = false;
        }
    }

    /// A loop can run its body again after assigning a local, so locals assigned anywhere
    /// in the loop are not narrowed when it starts. The checker makes one pass, so it
    /// cannot see the second iteration.
    pub(super) fn forget_narrowing_in_loop(&mut self, stmts: &[StmtId], exprs: &[ExprId]) {
        let mut names = Assigned::default();
        for &stmt in stmts {
            self.assigned_in_stmt(stmt, &mut names);
        }
        for &expr in exprs {
            self.assigned_in_expr(expr, &mut names);
        }
        let names = names.all;
        let locals: Vec<LocalId> = self
            .scopes
            .iter()
            .flatten()
            .copied()
            .filter(|&l| names.contains(&self.out.locals[l.0 as usize].name))
            .collect();
        for local in locals {
            if let Some(bit) = self.flow.nonnull.get_mut(local.0 as usize) {
                *bit = false;
            }
        }
    }

    fn assigned_in_stmt(&self, stmt: StmtId, names: &mut Assigned) {
        let mut exprs = Vec::new();
        let mut stmts = Vec::new();
        match &self.ast[stmt].kind {
            StmtKind::Block(block) => stmts.extend(&block.stmts),
            StmtKind::Var(decl) => exprs.extend(decl.init),
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                exprs.push(*cond);
                stmts.push(*then);
                stmts.extend(*otherwise);
            }
            StmtKind::While { cond, body } | StmtKind::DoWhile { body, cond } => {
                exprs.push(*cond);
                stmts.push(*body);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                match init {
                    ForInit::Var(decl) => exprs.extend(decl.init),
                    ForInit::Exprs(list) => exprs.extend(list),
                    ForInit::None => {}
                }
                exprs.extend(*cond);
                exprs.extend(update);
                stmts.push(*body);
            }
            StmtKind::ForEach { iterable, body, .. } => {
                exprs.push(*iterable);
                stmts.push(*body);
            }
            StmtKind::Switch(switch) => {
                exprs.push(switch.scrutinee);
                for arm in &switch.arms {
                    match &arm.body {
                        ArmBody::Expr(e) | ArmBody::Throw(e) => exprs.push(*e),
                        ArmBody::Block(block) => stmts.extend(&block.stmts),
                    }
                }
            }
            StmtKind::Try(attempt) => {
                stmts.extend(&attempt.body.stmts);
                for catch in &attempt.catches {
                    stmts.extend(&catch.body.stmts);
                }
                if let Some(finally) = &attempt.finally {
                    stmts.extend(&finally.stmts);
                }
            }
            StmtKind::Return(value) => exprs.extend(*value),
            StmtKind::Throw(e) | StmtKind::Expr(e) => exprs.push(*e),
            StmtKind::Break | StmtKind::Continue | StmtKind::Empty | StmtKind::Error => {}
        }
        for e in exprs {
            self.assigned_in_expr(e, names);
        }
        for s in stmts {
            self.assigned_in_stmt(s, names);
        }
    }

    fn assigned_in_expr(&self, expr: ExprId, names: &mut Assigned) {
        let mut children = Vec::new();
        let mut assigned = None;
        match &self.ast[expr].kind {
            ExprKind::Assign { target, value, .. } => {
                assigned = Some(*target);
                children.extend([*target, *value]);
            }
            ExprKind::Unary {
                op: UnaryOp::PreIncrement | UnaryOp::PreDecrement,
                operand,
            }
            | ExprKind::Postfix {
                op: PostfixOp::Increment | PostfixOp::Decrement,
                operand,
            } => {
                assigned = Some(*operand);
                children.push(*operand);
            }
            ExprKind::Unary { operand, .. } | ExprKind::Postfix { operand, .. } => {
                children.push(*operand)
            }
            ExprKind::Binary { lhs, rhs, .. } => children.extend([*lhs, *rhs]),
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => children.extend([*cond, *then, *otherwise]),
            ExprKind::Is { expr, .. } | ExprKind::As { expr, .. } => children.push(*expr),
            ExprKind::Member { object, .. } => children.push(*object),
            ExprKind::Call { callee, args } => {
                children.push(*callee);
                children.extend(args);
            }
            ExprKind::Index { object, index } => children.extend([*object, *index]),
            ExprKind::New { args, body, .. } => {
                children.extend(args);
                names.depth += 1;
                for member in body.iter().flatten() {
                    match member {
                        Member::Method(method) => {
                            for &stmt in method.body.iter().flat_map(|b| &b.stmts) {
                                self.assigned_in_stmt(stmt, names);
                            }
                        }
                        Member::Field(field) => {
                            if let Some(init) = field.init {
                                self.assigned_in_expr(init, names);
                            }
                        }
                        Member::Constructor(_) => {}
                    }
                }
                names.depth -= 1;
            }
            ExprKind::Lambda { body, .. } => {
                names.depth += 1;
                match body {
                    LambdaBody::Expr(e) => self.assigned_in_expr(*e, names),
                    LambdaBody::Block(block) => {
                        for &stmt in &block.stmts {
                            self.assigned_in_stmt(stmt, names);
                        }
                    }
                }
                names.depth -= 1;
            }
            ExprKind::NewArray { len, .. } => children.push(*len),
            ExprKind::Array(elements) => children.extend(elements),
            ExprKind::Struct { fields, .. } => children.extend(fields.iter().map(|(_, e)| *e)),
            ExprKind::Switch(switch) => {
                children.push(switch.scrutinee);
                for arm in &switch.arms {
                    match &arm.body {
                        ArmBody::Expr(e) | ArmBody::Throw(e) => children.push(*e),
                        ArmBody::Block(block) => {
                            for &stmt in &block.stmts {
                                self.assigned_in_stmt(stmt, names);
                            }
                        }
                    }
                }
            }
            ExprKind::Literal(_)
            | ExprKind::Name { .. }
            | ExprKind::This
            | ExprKind::Super
            | ExprKind::Error => {}
        }
        if let Some(target) = assigned {
            if let ExprKind::Name { name, .. } = &self.ast[target].kind {
                if names.depth > 0 {
                    names.in_closures.insert(name.name.clone());
                }
                names.all.insert(name.name.clone());
            }
        }
        for child in children {
            self.assigned_in_expr(child, names);
        }
    }
}

/// Names of assigned variables, from an AST walk.
#[derive(Default)]
pub(super) struct Assigned {
    all: HashSet<String>,
    /// Those assigned inside a lambda or anonymous class.
    in_closures: HashSet<String>,
    /// Lambdas and anonymous classes the walk is inside.
    depth: u32,
}
