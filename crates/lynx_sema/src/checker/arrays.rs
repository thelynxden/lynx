//! Arrays (Specification §17.1): literals, `new T[n]`, indexing, element assignment, and
//! for-each loops.

use super::*;

impl Checker<'_> {
    /// The element type of an array type.
    pub(super) fn element_of(&self, ty: Ty) -> Option<Ty> {
        match self.out.types.kind(ty) {
            TyKind::Array(element) => Some(*element),
            _ => None,
        }
    }

    /// The `T` of a type that is an `Iterable<T>` (Specification §16.2): itself, through its
    /// supertypes, or through a type parameter's bounds.
    pub(super) fn iterable_element(&mut self, ty: Ty) -> Option<Ty> {
        let iterable = self.core_def("Iterable")?;
        if let TyKind::Param { id, .. } = self.out.types.kind(ty) {
            let bounds = self.out.type_params[*id as usize].bounds.clone();
            return bounds.into_iter().find_map(|b| self.iterable_element(b));
        }
        let instance = self.instance_of(ty, iterable)?;
        self.out.types.args(instance).first().copied()
    }

    /// Values that live on the heap and compare by identity: objects and arrays.
    pub(super) fn is_heap(&self, ty: Ty) -> bool {
        self.is_reference(ty) || self.element_of(ty).is_some()
    }

    /// An index or length: an `integer`, or a smaller integer type that widens to it.
    fn check_index(&mut self, index: ExprId, what: &str) {
        let integer = self.prim(P::Integer);
        self.check_expr(index, Some(integer));
        self.coerce(index, integer, what);
    }

    /// `[a, b, c]`, typed by its target when there is one (Specification §17.1).
    pub(super) fn array_literal(
        &mut self,
        elements: &[ExprId],
        span: Span,
        expected: Option<Ty>,
    ) -> Ty {
        if let Some(element) = expected.and_then(|ty| self.element_of(ty)) {
            for &e in elements {
                self.check_expr(e, Some(element));
                self.coerce(e, element, "the array's element type");
            }
            return expected.expect("checked above");
        }
        let Some((&first, rest)) = elements.split_first() else {
            self.push(
                Diagnostic::error("cannot tell the element type of an empty array literal")
                    .with_code(codes::E0113)
                    .with_primary(span, "no elements to infer it from")
                    .with_help("give it a type: `integer[] empty = [];`"),
            );
            return self.error_ty();
        };
        // Without a target, the elements decide: one type, or numbers with a common type.
        let first_ty = self.check_expr(first, None);
        let hint = self.numeric(first_ty).map(|_| first_ty);
        let mut types = vec![(first, first_ty)];
        for &e in rest {
            types.push((e, self.check_expr(e, hint)));
        }
        if types.iter().any(|&(_, ty)| self.is_error(ty)) {
            return self.error_ty();
        }
        let common = if types.iter().all(|&(_, ty)| ty == first_ty) {
            Some(first_ty)
        } else {
            types
                .iter()
                .try_fold(None::<P>, |acc, &(_, ty)| {
                    let p = self.numeric(ty)?;
                    Some(Some(match acc {
                        None => p,
                        Some(a) => common_numeric(a, p)?,
                    }))
                })
                .flatten()
                .map(|p| self.prim(p))
        };
        let Some(element) = common else {
            let &(other, other_ty) = types
                .iter()
                .find(|&&(_, ty)| ty != first_ty)
                .expect("types differ");
            self.push(
                Diagnostic::error(format!(
                    "the elements of this array have different types: {} and {}",
                    self.show(first_ty),
                    self.show(other_ty)
                ))
                .with_code(codes::E0103)
                .with_primary(self.ast[other].span, "mismatched types")
                .with_help("give the array a type, such as `Shape[] shapes = [...]`"),
            );
            return self.error_ty();
        };
        if self.out.types.is(element, P::Void) {
            self.error(
                codes::E0103,
                span,
                "arrays cannot hold `void` values",
                "these elements have no value",
            );
            return self.error_ty();
        }
        for (e, ty) in types {
            if ty != element {
                self.out.coercions.insert(e, element);
            }
        }
        self.out.types.array(element)
    }

    /// `new T[n]`, and `new T[n][]` for arrays of arrays, filled with default values.
    pub(super) fn new_array(&mut self, element: TypeId, len: ExprId, extra_dims: u32) -> Ty {
        let mut ty = self.resolve_type(element);
        for _ in 0..extra_dims {
            ty = self.out.types.array(ty);
        }
        self.check_index(len, "an array length");
        if self.is_error(ty) {
            return ty;
        }
        // The library's collections make arrays of a type parameter: their elements are
        // zeroed, and never read before they are set.
        let span = self.ast[element].span;
        let unset = matches!(self.out.types.kind(ty), TyKind::Param { .. })
            && self.library.contains(&span.file);
        if !unset && !self.has_default(ty) {
            self.push(
                Diagnostic::error(format!(
                    "`new {}[n]` needs a default value for each element, and {} has none",
                    self.out.types.display(ty),
                    self.show(ty)
                ))
                .with_code(codes::E0111)
                .with_primary(span, "no default value (Specification §4.6)")
                .with_help(format!(
                    "use nullable elements, `{}?[]`, or an array literal such as `[a, b]`",
                    self.out.types.display(ty)
                )),
            );
            return self.error_ty();
        }
        self.out.types.array(ty)
    }

    /// `array[index]`.
    pub(super) fn index(&mut self, object: ExprId, index: ExprId, span: Span) -> Ty {
        let ty = self.check_expr(object, None);
        let ty = self.require_non_null(ty, self.ast[object].span);
        self.check_index(index, "an array index");
        if self.is_error(ty) {
            return ty;
        }
        match self.element_of(ty) {
            Some(element) => element,
            None => {
                let mut diagnostic = Diagnostic::error(format!("cannot index {}", self.show(ty)))
                    .with_code(codes::E0104)
                    .with_primary(span, "only arrays can be indexed");
                if self.out.types.is(ty, P::String) {
                    diagnostic = diagnostic.with_note(
                        "strings are not indexed, because byte and character positions differ; use `substring` (Specification §4.3)",
                    );
                }
                self.push(diagnostic);
                self.error_ty()
            }
        }
    }

    /// `for (T name : array)`: a fresh variable for each element.
    pub(super) fn for_each(
        &mut self,
        is_final: bool,
        declared: Option<TypeId>,
        name: &Ident,
        iterable: ExprId,
        body: StmtId,
    ) {
        let ty = self.check_expr(iterable, None);
        let ty = self.require_non_null(ty, self.ast[iterable].span);
        self.forget_narrowing_in_loop(&[body], &[]);
        let element = match self.element_of(ty).or_else(|| self.iterable_element(ty)) {
            Some(element) => element,
            None if self.is_error(ty) => ty,
            None => {
                self.push(
                    Diagnostic::error(format!("cannot loop over {}", self.show(ty)))
                        .with_code(codes::E0103)
                        .with_primary(self.ast[iterable].span, "not an array or an `Iterable`")
                        .with_note("for-each loops over arrays and `Iterable<T>` values"),
                );
                self.error_ty()
            }
        };
        let variable = match declared {
            None => element,
            Some(declared) => {
                let declared_ty = self.resolve_type(declared);
                if !self.converts(element, declared_ty) {
                    self.push(
                        Diagnostic::error(format!(
                            "the elements are {}, which do not convert to {}",
                            self.show(element),
                            self.show(declared_ty)
                        ))
                        .with_code(codes::E0103)
                        .with_primary(self.ast[declared].span, "mismatched types"),
                    );
                }
                declared_ty
            }
        };
        self.scopes.push(Vec::new());
        let exit = self.flow.clone();
        self.loops.push(LoopContext::default());
        if let Some(local) = self.declare_local(name, variable, is_final, false) {
            Flow::set(&mut self.flow.assigned, local);
            Flow::set(&mut self.flow.maybe, local);
        }
        self.body(body);
        let context = self.loops.pop().expect("loop context");
        // The body may run no times.
        self.flow = self.loop_exit(false, &exit, context.breaks);
        self.scopes.pop();
    }

    /// Whether a value of type `from` converts implicitly to `to`, without an expression
    /// (so without the constant rules for literals).
    pub(super) fn converts(&self, from: Ty, to: Ty) -> bool {
        if let Some(inner) = self.inner_of(to) {
            let from = self.inner_of(from).unwrap_or(from);
            return matches!(self.out.types.kind(from), TyKind::Null) || self.converts(from, inner);
        }
        from == to
            || self.is_error(from)
            || self.is_error(to)
            || self.upcast_distance(from, to).is_some()
            || self
                .out
                .types
                .primitive(from)
                .zip(self.out.types.primitive(to))
                .is_some_and(|(f, t)| widens(f, t))
    }
}
