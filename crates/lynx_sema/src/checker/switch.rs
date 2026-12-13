//! `switch` statements and expressions (Specification §16.5).

use super::*;

/// What the cases of a switch cover.
struct Coverage {
    exhaustive: bool,
    /// Enum constants with no case, for the "not exhaustive" help.
    missing: Vec<String>,
    /// For each arm, the variable its type pattern binds (`case Circle c`).
    bindings: Vec<Option<(Ident, Ty)>>,
}

/// A case label's value, for finding duplicates.
#[derive(PartialEq)]
enum Key {
    Const(Const),
    Ordinal(usize),
    Type(Ty),
    Null,
}

impl Checker<'_> {
    /// Checks the scrutinee and every case label.
    fn switch_cases(&mut self, switch: &Switch) -> Coverage {
        let ty = self.check_expr(switch.scrutinee, None);
        // Cases match the non-null value; `case null` matches null (Specification §16.5).
        let nullable = self.inner_of(ty).is_some();
        let ty = self.inner_of(ty).unwrap_or(ty);
        let enum_info = match self.out.types.kind(ty) {
            TyKind::Enum { id, .. } => Some(EnumId(*id)),
            _ => None,
        };
        let is_reference = self.is_reference(ty);
        let valid = enum_info.is_some()
            || is_reference
            || self.is_error(ty)
            || self.out.types.primitive(ty).is_some_and(|p| {
                is_integer(p) || matches!(p, P::Character | P::String | P::Boolean)
            });
        if !valid {
            self.push(
                Diagnostic::error(format!(
                    "cannot switch on a value of type {}",
                    self.show(ty)
                ))
                .with_code(codes::E0129)
                .with_primary(self.ast[switch.scrutinee].span, "unsupported type")
                .with_note("switch works on integers, characters, strings, booleans, enums, and (with type patterns) classes and interfaces"),
            );
        }

        let mut seen: Vec<(Key, Span)> = Vec::new();
        let mut default: Option<Span> = None;
        let mut bindings = Vec::new();
        for arm in &switch.arms {
            bindings.push(None);
            if arm.patterns.is_empty() {
                if let Some(first) = default {
                    self.push(
                        Diagnostic::error("a switch can have only one `default`")
                            .with_code(codes::E0129)
                            .with_primary(arm.span, "second `default` here")
                            .with_secondary(first, "first `default` here"),
                    );
                }
                default.get_or_insert(arm.span);
                continue;
            }
            for pattern in &arm.patterns {
                let (key, span) = match pattern {
                    Pattern::Literal(expr) => {
                        let span = self.ast[*expr].span;
                        if matches!(self.ast[*expr].kind, ExprKind::Literal(Literal::Null)) {
                            if !nullable && !self.is_error(ty) {
                                self.push(
                                    Diagnostic::error("`case null` on a value that is never null")
                                        .with_code(codes::E0136)
                                        .with_primary(
                                            span,
                                            format!("the value is {}", self.show(ty)),
                                        )
                                        .with_note("only `T?` values can be null"),
                                );
                                continue;
                            }
                            (Key::Null, span)
                        } else {
                            if is_reference {
                                self.check_expr(*expr, None);
                                self.only_type_patterns(span);
                                continue;
                            }
                            if let Some(e) = enum_info {
                                self.check_expr(*expr, None);
                                let enum_name = self.out.enums[e.0 as usize].name.clone();
                                self.error(
                                    codes::E0129,
                                    span,
                                    format!("this case is not a constant of enum `{enum_name}`"),
                                    "write the constant's name, such as `case NORTH`",
                                );
                                continue;
                            }
                            self.check_expr(*expr, Some(ty));
                            if !valid || !self.coerce(*expr, ty, "the switch value's type") {
                                continue;
                            }
                            match self.constant(*expr) {
                                Some(value) => (Key::Const(value), span),
                                None => continue,
                            }
                        }
                    }
                    Pattern::Name(name) if is_reference => {
                        self.only_type_patterns(name.span);
                        continue;
                    }
                    Pattern::Name(name) => {
                        let Some(e) = enum_info else {
                            if valid && !self.is_error(ty) {
                                self.push(
                                    Diagnostic::error(format!(
                                        "`{}` is not a constant here",
                                        name.name
                                    ))
                                    .with_code(codes::E0129)
                                    .with_primary(name.span, "not a literal")
                                    .with_note(
                                        "only enum constants are written by name in a `case`",
                                    ),
                                );
                            }
                            continue;
                        };
                        let info = &self.out.enums[e.0 as usize];
                        match info.constants.iter().position(|c| *c == name.name) {
                            Some(ordinal) => (Key::Ordinal(ordinal), name.span),
                            None => {
                                let mut diagnostic = Diagnostic::error(format!(
                                    "enum `{}` has no constant `{}`",
                                    info.name, name.name
                                ))
                                .with_code(codes::E0129)
                                .with_primary(name.span, "unknown constant");
                                if let Some(suggestion) =
                                    suggest(&name.name, info.constants.iter().map(String::as_str))
                                {
                                    diagnostic = diagnostic
                                        .with_help(format!("did you mean `{suggestion}`?"));
                                }
                                self.push(diagnostic);
                                continue;
                            }
                        }
                    }
                    Pattern::Type {
                        ty: target,
                        binding,
                    } => {
                        let span = Span::new(
                            self.ast[*target].span.file,
                            self.ast[*target].span.start,
                            binding.span.end,
                        );
                        let to = self.resolve_type(*target);
                        if !self.type_test(ty, to, span, "this case") {
                            continue;
                        }
                        let first_type_pattern = arm
                            .patterns
                            .iter()
                            .find(|p| matches!(p, Pattern::Type { .. }));
                        if arm.patterns.len() > 1 {
                            // Once per arm.
                            if first_type_pattern.is_some_and(|p| std::ptr::eq(p, pattern)) {
                                self.error(
                                    codes::E0129,
                                    span,
                                    "a case with a type pattern cannot list other patterns",
                                    "write it as its own case",
                                );
                            }
                        } else {
                            *bindings.last_mut().expect("one per arm") =
                                Some((binding.clone(), to));
                        }
                        (Key::Type(to), span)
                    }
                };
                if let Some((_, first)) = seen.iter().find(|(k, _)| *k == key) {
                    let first = *first;
                    self.push(
                        Diagnostic::error("duplicate case")
                            .with_code(codes::E0129)
                            .with_primary(span, "this value is already handled")
                            .with_secondary(first, "first handled here"),
                    );
                } else {
                    seen.push((key, span));
                }
            }
        }

        let missing: Vec<String> = match enum_info {
            Some(e) => self.out.enums[e.0 as usize]
                .constants
                .iter()
                .enumerate()
                .filter(|(i, _)| !seen.iter().any(|(k, _)| *k == Key::Ordinal(*i)))
                .map(|(_, c)| c.clone())
                .collect(),
            None => Vec::new(),
        };
        let all_booleans = self.out.types.is(ty, P::Boolean)
            && [true, false]
                .iter()
                .all(|b| seen.iter().any(|(k, _)| *k == Key::Const(Const::Bool(*b))));
        Coverage {
            bindings,
            exhaustive: default.is_some()
                || (enum_info.is_some() && missing.is_empty())
                || all_booleans
                || self.is_error(ty)
                || !valid,
            missing,
        }
    }

    fn only_type_patterns(&mut self, span: Span) {
        self.error(
            codes::E0129,
            span,
            "a switch on a class or interface value matches only type patterns",
            "write a type pattern such as `case Circle c`",
        );
    }

    /// Opens an arm's scope, with its type pattern's variable when it has one.
    fn begin_arm(&mut self, binding: Option<&(Ident, Ty)>) {
        self.scopes.push(Vec::new());
        if let Some((name, ty)) = binding {
            if let Some(local) = self.declare_local(name, *ty, false, false) {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
    }

    /// A switch statement. `break` inside it leaves the switch.
    pub(super) fn switch_statement(&mut self, switch: &Switch) {
        let coverage = self.switch_cases(switch);
        let before = self.flow.clone();
        let mut after: Option<Flow> = None;
        self.loops.push(LoopContext {
            is_switch: true,
            ..LoopContext::default()
        });
        for (index, arm) in switch.arms.iter().enumerate() {
            self.flow = before.clone();
            self.begin_arm(coverage.bindings[index].as_ref());
            match &arm.body {
                ArmBody::Expr(expr) => {
                    self.check_expr(*expr, None);
                }
                ArmBody::Block(block) => self.block(block),
                ArmBody::Throw(expr) => {
                    self.unsupported(arm.span, "`throw`", "Phase 11");
                    self.check_expr(*expr, None);
                }
            }
            self.scopes.pop();
            merge_into(&mut after, &self.flow);
        }
        let context = self.loops.pop().expect("switch context");
        // Without a matching case, nothing runs.
        if !coverage.exhaustive {
            merge_into(&mut after, &before);
        }
        if let Some(breaks) = &context.breaks {
            merge_into(&mut after, breaks);
        }
        self.flow = after.unwrap_or_else(|| before.dead());
    }

    /// A switch expression: every arm produces a value, and some arm must match.
    pub(super) fn switch_expression(
        &mut self,
        switch: &Switch,
        span: Span,
        expected: Option<Ty>,
    ) -> Ty {
        let coverage = self.switch_cases(switch);
        let before = self.flow.clone();
        let mut after: Option<Flow> = None;
        let mut values: Vec<(ExprId, Ty)> = Vec::new();
        let mut failed = false;
        for (index, arm) in switch.arms.iter().enumerate() {
            self.flow = before.clone();
            self.begin_arm(coverage.bindings[index].as_ref());
            match &arm.body {
                ArmBody::Expr(expr) => {
                    // Later arms are typed toward the first one, like `? :`.
                    let hint = expected.or_else(|| {
                        values
                            .first()
                            .map(|&(_, ty)| ty)
                            .filter(|&ty| self.numeric(ty).is_some())
                    });
                    let ty = self.check_expr(*expr, hint);
                    if let Some(expected) = expected {
                        failed |= !self.coerce(*expr, expected, "the expected type");
                    }
                    values.push((*expr, ty));
                }
                ArmBody::Block(block) => {
                    self.push(
                        Diagnostic::error("an arm of a switch expression must be an expression")
                            .with_code(codes::E0129)
                            .with_primary(block.span, "a block cannot produce the value")
                            .with_note("how a block arm produces a value is an open decision (Specification §26)"),
                    );
                    failed = true;
                }
                ArmBody::Throw(expr) => {
                    self.unsupported(arm.span, "`throw`", "Phase 11");
                    self.check_expr(*expr, None);
                    failed = true;
                }
            }
            self.scopes.pop();
            merge_into(&mut after, &self.flow);
        }
        self.flow = after.unwrap_or_else(|| before.dead());
        if !coverage.exhaustive {
            let help = if coverage.missing.is_empty() {
                "add a `default` arm".to_string()
            } else {
                let cases: Vec<String> = coverage
                    .missing
                    .iter()
                    .map(|c| format!("`case {c}`"))
                    .collect();
                format!("add {}, or a `default` arm", cases.join(", "))
            };
            self.push(
                Diagnostic::error("switch expression does not handle every value")
                    .with_code(codes::E0128)
                    .with_primary(span, "some values match no case")
                    .with_help(help),
            );
        }
        if failed || values.iter().any(|&(_, ty)| self.is_error(ty)) {
            return self.error_ty();
        }
        if let Some(expected) = expected {
            return expected;
        }
        let Some(&(_, first)) = values.first() else {
            return self.error_ty();
        };
        if values.iter().all(|&(_, ty)| ty == first) {
            return first;
        }
        let common = values.iter().try_fold(None::<P>, |acc, &(_, ty)| {
            let p = self.numeric(ty)?;
            Some(Some(match acc {
                None => p,
                Some(a) => common_numeric(a, p)?,
            }))
        });
        if let Some(Some(p)) = common {
            let ty = self.prim(p);
            for &(expr, expr_ty) in &values {
                if expr_ty != ty {
                    self.out.coercions.insert(expr, ty);
                }
            }
            return ty;
        }
        let &(other, other_ty) = values
            .iter()
            .find(|&&(_, ty)| ty != first)
            .expect("types differ");
        self.push(
            Diagnostic::error(format!(
                "the arms of this switch have different types: {} and {}",
                self.show(first),
                self.show(other_ty)
            ))
            .with_code(codes::E0103)
            .with_primary(self.ast[other].span, "mismatched types"),
        );
        self.error_ty()
    }
}
