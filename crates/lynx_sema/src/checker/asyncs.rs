//! `async` functions, `await`, and `Task` (Specification §21.1).

use super::*;

impl Checker<'_> {
    /// lynx:core's `__Void`, which `Task<void>` holds.
    pub(super) fn void_struct(&self) -> Option<Ty> {
        let def = self.core_def("__Void")?;
        Some(self.out.defs[def.0 as usize].ty)
    }

    /// Whether `def` is lynx:core's `Task`.
    pub(super) fn is_task_def(&self, def: DefId) -> bool {
        self.core_def("Task") == Some(def)
    }

    /// The value type of a `Task<T>`: `T`, or `void` for `Task<void>`.
    pub(super) fn task_value(&mut self, ty: Ty) -> Option<Ty> {
        let task = self.core_def("Task")?;
        let arg = match self.out.types.kind(ty) {
            TyKind::Class { id, args, .. } if *id == task.0 && args.len() == 1 => args[0],
            _ => return None,
        };
        Some(if Some(arg) == self.void_struct() {
            self.prim(P::Void)
        } else {
            arg
        })
    }

    /// Checks that an `async` function is declared to return a `Task`; returns what its
    /// body returns.
    pub(super) fn async_return(&mut self, ret: Ty, span: Span) -> Ty {
        if self.is_error(ret) {
            return ret;
        }
        match self.task_value(ret) {
            Some(value) => value,
            None => {
                self.push(
                    Diagnostic::error(format!(
                        "an `async` function must return a `Task`, not {}",
                        self.show(ret)
                    ))
                    .with_code(codes::E0149)
                    .with_primary(span, "declared `async` here")
                    .with_help(format!(
                        "declare it to return `Task<{}>`; its body returns the value",
                        self.out.types.display(ret)
                    )),
                );
                self.error_ty()
            }
        }
    }

    /// `await task`: the task's value, inside an `async` function.
    pub(super) fn await_expr(&mut self, operand: ExprId, span: Span) -> Ty {
        let ty = self.check_expr(operand, None);
        if !self.in_async {
            self.push(
                Diagnostic::error("`await` is only allowed in `async` functions")
                    .with_code(codes::E0149)
                    .with_primary(span, "not inside an `async` function")
                    .with_help(
                        "declare the function `async`, or block until the task finishes with `.wait()`",
                    ),
            );
            return self.error_ty();
        }
        if self.is_error(ty) {
            return ty;
        }
        match self.task_value(ty) {
            Some(value) => value,
            None => {
                self.error(
                    codes::E0149,
                    self.ast[operand].span,
                    format!("`await` needs a `Task`, found {}", self.show(ty)),
                    "not a task",
                );
                self.error_ty()
            }
        }
    }

    /// Warns about `task.wait()` inside `async` functions, which blocks the event loop
    /// that would finish the task (Specification §21.1).
    pub(super) fn blocking_wait_warnings(&mut self) {
        let Some(task) = self.core_def("Task") else {
            return;
        };
        let waits: Vec<Span> = self.out.defs[task.0 as usize]
            .methods
            .get("wait")
            .into_iter()
            .flatten()
            .map(|f| self.out.functions[f.0 as usize].span)
            .collect();
        let mut warnings = Vec::new();
        for &(used, decl) in &self.uses {
            let inside = self.async_bodies.iter().any(|body| {
                used.file == body.file && used.start >= body.start && used.end <= body.end
            });
            if inside && waits.contains(&decl) {
                warnings.push(used);
            }
        }
        warnings.sort_by_key(|s| (s.file.index(), s.start));
        warnings.dedup();
        for used in warnings {
            self.push(
                Diagnostic::warning("`wait()` blocks inside an `async` function")
                    .with_code(codes::E0150)
                    .with_primary(used, "this waits for the task without letting others run")
                    .with_help("use `await` instead"),
            );
        }
    }
}
