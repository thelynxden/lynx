//! Classes and inheritance (Specification §11): the `Object` root, superclasses, virtual
//! methods and their vtable slots, overriding rules and `@Override`, abstract classes, and
//! constructor chaining with `this(...)` and `super(...)`.

use super::*;

/// `Object` is always the first definition.
pub(super) const OBJECT: DefId = DefId(0);

/// The `@Override` annotation among `modifiers`, if present.
impl Checker<'_> {
    /// `@Override` among a declaration's annotations: `lynx:core`'s, unless the module
    /// declares or imports another annotation with that name.
    pub(super) fn override_annotation(&self, modifiers: &Modifiers) -> Option<Span> {
        modifiers
            .annotations
            .iter()
            .find(|a| {
                let [name] = a.name.parts.as_slice() else {
                    return false;
                };
                match self.top_level(&name.name) {
                    Some(modules::Entity::Annotation(id)) => {
                        name.name == "Override" && self.is_core_annotation(id)
                    }
                    // Before `lynx:core` declares it (in tests of the checker alone).
                    None => name.name == "Override" && self.core.is_none(),
                    _ => false,
                }
            })
            .map(|a| a.span)
    }

    /// `@Override` belongs on methods only.
    pub(super) fn misplaced_override(&mut self, modifiers: &Modifiers, what: &str) {
        if let Some(span) = self.override_annotation(modifiers) {
            self.error(
                codes::E0132,
                span,
                format!("`@Override` is not allowed on {what}"),
                "it marks methods that override another method",
            );
        }
    }

    /// Declares `Object`, the root of every class, with `toString()`, `hashCode()`, and
    /// `equals(Object? other)`.
    pub(super) fn declare_object(&mut self, file: lynx_diagnostics::FileId) {
        let span = Span::new(file, 0, 0);
        let ty = self.out.types.intern(TyKind::Class {
            id: OBJECT.0,
            name: "Object".to_string(),
            args: Vec::new(),
        });
        self.out.defs.push(TypeDef {
            kind: DefKind::Class,
            name: "Object".to_string(),
            span,
            ty,
            parent: None,
            parent_ty: None,
            interface_tys: Vec::new(),
            interfaces: Vec::new(),
            is_abstract: false,
            is_final: false,
            fields: Vec::new(),
            methods: HashMap::new(),
            constructors: Vec::new(),
            statics: HashMap::new(),
            to_string: None,
            vtable: Vec::new(),
            itables: Vec::new(),
            captures: Vec::new(),
            type_params: Vec::new(),
            supertypes: Vec::new(),
        });
        let string = self.prim(P::String);
        let integer = self.prim(P::Integer);
        let boolean = self.prim(P::Boolean);
        let object_or_null = self.out.types.nullable(ty);
        let methods = [
            ("toString", vec![], string),
            ("hashCode", vec![], integer),
            ("equals", vec![object_or_null], boolean),
        ];
        for (slot, (name, params, ret)) in methods.into_iter().enumerate() {
            let fid = FnId(self.out.functions.len() as u32);
            self.out.functions.push(FnSig {
                name: name.to_string(),
                params,
                ret,
                span,
                kind: FnKind::Method,
                owner: Some(OBJECT),
                access: Access::Public,
                this: None,
                is_abstract: false,
                is_async: false,
                is_final: false,
                slot: Some(slot as u32),
                implicit: true,
                type_params: Vec::new(),
            });
            let object = &mut self.out.defs[OBJECT.0 as usize];
            object.methods.insert(name.to_string(), vec![fid]);
            object.vtable.push(fid);
        }
        let constructor = self.push_constructor(OBJECT, Vec::new(), span, Access::Public);
        self.out.functions[constructor.0 as usize].implicit = true;
        self.type_names.insert("Object".to_string());
    }

    /// The struct, class, or interface a type names.
    pub(super) fn def_of(&self, ty: Ty) -> Option<DefId> {
        match self.out.types.kind(ty) {
            TyKind::Struct { id, .. } | TyKind::Class { id, .. } | TyKind::Interface { id, .. } => {
                Some(DefId(*id))
            }
            _ => None,
        }
    }

    /// Classes and interfaces: values that are references to objects.
    pub(super) fn is_reference(&self, ty: Ty) -> bool {
        matches!(
            self.out.types.kind(ty),
            TyKind::Class { .. } | TyKind::Interface { .. }
        )
    }

    pub(super) fn is_class_def(&self, def: DefId) -> bool {
        self.out.defs[def.0 as usize].kind == DefKind::Class
    }

    /// `sub` is `sup` or one of its subclasses.
    pub(super) fn is_subclass(&self, sub: DefId, sup: DefId) -> bool {
        let mut current = Some(sub);
        while let Some(def) = current {
            if def == sup {
                return true;
            }
            current = self.out.defs[def.0 as usize].parent;
        }
        false
    }

    /// How far `from` converts implicitly to `to` (Specification §11.4, §12.2), if it does:
    /// a class to a superclass or an interface it implements, an interface to one it
    /// extends, a struct to an interface it implements (boxing), and any reference to
    /// `Object`. Smaller is closer, for overload resolution; `Object` is farthest.
    pub(super) fn upcast_distance(&self, from: Ty, to: Ty) -> Option<u8> {
        let distance = self.upcast_distance_by_def(from, to)?;
        // Generic types are invariant: `ArrayList<string>` is a `List<string>` only.
        if self.out.types.args(to).is_empty() {
            return Some(distance);
        }
        let (from_def, to_def) = (self.def_of(from)?, self.def_of(to)?);
        let map = self.def_map(from_def, from);
        let instance = self.out.defs[from_def.0 as usize]
            .supertypes
            .iter()
            .copied()
            .find(|&s| self.def_of(s) == Some(to_def))?;
        self.same_after(instance, &map, to).then_some(distance)
    }

    fn upcast_distance_by_def(&self, from: Ty, to: Ty) -> Option<u8> {
        const FARTHEST: u8 = 100;
        let (from_def, to_def) = (self.def_of(from)?, self.def_of(to)?);
        if from_def == to_def {
            return None;
        }
        let from_kind = self.out.defs[from_def.0 as usize].kind;
        match self.out.defs[to_def.0 as usize].kind {
            DefKind::Class if to_def == OBJECT && from_kind != DefKind::Struct => Some(FARTHEST),
            DefKind::Class if from_kind == DefKind::Class => {
                let mut current = self.out.defs[from_def.0 as usize].parent;
                let mut distance = 1u8;
                while let Some(def) = current {
                    if def == to_def {
                        return Some(distance);
                    }
                    distance = distance.saturating_add(1);
                    current = self.out.defs[def.0 as usize].parent;
                }
                None
            }
            DefKind::Interface => self
                .interface_closure(from_def)
                .iter()
                .position(|&i| i == to_def)
                .map(|i| (i as u8).saturating_add(1)),
            _ => None,
        }
    }

    /// A field by name, searching superclasses: (declaring definition, index).
    pub(super) fn find_field(&self, def: DefId, name: &str) -> Option<(DefId, u32)> {
        let mut current = Some(def);
        while let Some(d) = current {
            if let Some(field) = self.out.defs[d.0 as usize].field(name) {
                return Some((d, field));
            }
            current = self.out.defs[d.0 as usize].parent;
        }
        None
    }

    /// A static field by name, searching superclasses and interfaces.
    pub(super) fn find_static(&self, def: DefId, name: &str) -> Option<GlobalId> {
        self.ancestors(def)
            .into_iter()
            .find_map(|d| self.out.defs[d.0 as usize].statics.get(name).copied())
    }

    /// Methods named `name`, searching superclasses, then interfaces. A method hides one
    /// further up with the same parameters, which it overrides or implements.
    pub(super) fn find_methods(&self, def: DefId, name: &str) -> Vec<FnId> {
        let mut found: Vec<FnId> = Vec::new();
        for d in self.ancestors(def) {
            if let Some(overloads) = self.out.defs[d.0 as usize].methods.get(name) {
                for &f in overloads {
                    let params = &self.out.functions[f.0 as usize].params;
                    if !found
                        .iter()
                        .any(|&g| self.out.functions[g.0 as usize].params == *params)
                    {
                        found.push(f);
                    }
                }
            }
        }
        found
    }

    /// The overloads of method `name` that a call on `def` chooses from: `find_methods`, with
    /// parameters compared as `def` sees them, so that a method implementing or overriding
    /// one of a generic interface or superclass (`load(string)` for `load(K)` of
    /// `Store<string>`) hides it.
    pub(super) fn method_overloads(&mut self, def: DefId, name: &str) -> Vec<FnId> {
        let mut found: Vec<(FnId, Vec<Ty>)> = Vec::new();
        for f in self.find_methods(def, name) {
            let (params, _) = self.signature_in(def, f);
            if !found.iter().any(|(_, other)| *other == params) {
                found.push((f, params));
            }
        }
        found.into_iter().map(|(f, _)| f).collect()
    }

    /// Resolves `extends` for every class and returns the classes ordered superclasses
    /// first. Classes without `extends` extend `Object`.
    pub(super) fn resolve_parents(&mut self, classes: &[(&TypeDecl, DefId)]) -> Vec<DefId> {
        let object_ty = self.out.defs[OBJECT.0 as usize].ty;
        for &(decl, id) in classes {
            self.enter_def(id);
            let mut parent_ty = object_ty;
            let parent = match decl.extends.first() {
                None => OBJECT,
                Some(&extends) => {
                    let ty = self.resolve_type(extends);
                    parent_ty = ty;
                    let span = self.ast[extends].span;
                    match self.out.types.kind(ty).clone() {
                        TyKind::Class {
                            id: parent, name, ..
                        } => {
                            if self.out.defs[parent as usize].is_final {
                                self.push(
                                    Diagnostic::error(format!(
                                        "cannot extend `{name}`: it is a `final` class"
                                    ))
                                    .with_code(codes::E0135)
                                    .with_primary(span, "final classes cannot be extended")
                                    .with_secondary(
                                        self.out.defs[parent as usize].span,
                                        "declared `final` here",
                                    ),
                                );
                            }
                            DefId(parent)
                        }
                        TyKind::Error => OBJECT,
                        other => {
                            let help = if matches!(other, TyKind::Interface { .. }) {
                                "a class implements interfaces with `implements`"
                            } else {
                                "a class can only extend another class"
                            };
                            self.push(
                                Diagnostic::error(format!(
                                    "cannot extend {}: it is not a class",
                                    self.show(ty)
                                ))
                                .with_code(codes::E0135)
                                .with_primary(span, "not a class")
                                .with_help(help),
                            );
                            OBJECT
                        }
                    }
                }
            };
            if parent == OBJECT {
                parent_ty = object_ty;
            }
            self.out.defs[id.0 as usize].parent = Some(parent);
            self.out.defs[id.0 as usize].parent_ty = Some(parent_ty);
        }
        self.type_scope.clear();
        // A class that extends itself, directly or not, is reported and cut loose.
        for &(_, id) in classes {
            let mut current = self.out.defs[id.0 as usize].parent;
            for _ in 0..=classes.len() {
                match current {
                    Some(d) if d == id => {
                        let info = &self.out.defs[id.0 as usize];
                        let (name, span) = (info.name.clone(), info.span);
                        self.error(
                            codes::E0135,
                            span,
                            format!("class `{name}` extends itself"),
                            "the class hierarchy has a cycle here",
                        );
                        self.out.defs[id.0 as usize].parent = Some(OBJECT);
                        self.out.defs[id.0 as usize].parent_ty = Some(object_ty);
                        break;
                    }
                    Some(d) => current = self.out.defs[d.0 as usize].parent,
                    None => break,
                }
            }
        }
        let mut order = Vec::new();
        let mut done = HashSet::from([OBJECT]);
        for &(_, id) in classes {
            let mut chain = Vec::new();
            let mut current = Some(id);
            while let Some(d) = current.filter(|d| !done.contains(d)) {
                chain.push(d);
                current = self.out.defs[d.0 as usize].parent;
            }
            for d in chain.into_iter().rev() {
                done.insert(d);
                order.push(d);
            }
        }
        order
    }

    /// Abstract methods (Specification §11.4) have no body and live in abstract classes.
    pub(super) fn check_abstract_method(
        &mut self,
        method: &Function,
        owner: DefId,
        mods_static: bool,
        mods_private: bool,
        mods_final: bool,
    ) {
        let info = &self.out.defs[owner.0 as usize];
        let (class_name, class_abstract) = (info.name.clone(), info.is_abstract);
        let name = &method.name.name;
        if let Some(body) = &method.body {
            self.error(
                codes::E0134,
                body.span,
                format!("abstract method `{name}` cannot have a body"),
                "remove the body, or remove `abstract`",
            );
        }
        if !class_abstract {
            self.push(
                Diagnostic::error(format!(
                    "`{name}` is abstract, so class `{class_name}` must be declared `abstract`"
                ))
                .with_code(codes::E0134)
                .with_primary(method.name.span, "abstract method")
                .with_help(format!("write `abstract class {class_name}`")),
            );
        }
        for (bad, word) in [
            (mods_static, "static"),
            (mods_private, "private"),
            (mods_final, "final"),
        ] {
            if bad {
                self.error(
                    codes::E0134,
                    method.name.span,
                    format!("an abstract method cannot be `{word}`"),
                    "it must be overridden by subclasses",
                );
            }
        }
    }

    /// Builds the vtable of a class from its superclass's, checking each override.
    pub(super) fn build_vtable(&mut self, id: DefId) {
        let parent = self.out.defs[id.0 as usize].parent;
        let mut vtable =
            parent.map_or_else(Vec::new, |p| self.out.defs[p.0 as usize].vtable.clone());
        let mut own: Vec<FnId> = self.out.defs[id.0 as usize]
            .methods
            .values()
            .flatten()
            .copied()
            .collect();
        own.sort(); // declaration order
        for f in own {
            let sig = &self.out.functions[f.0 as usize];
            let (name, span, kind, access) = (sig.name.clone(), sig.span, sig.kind, sig.access);
            let mark = self.override_marks.get(&f).copied();
            let own_params = self.out.functions[f.0 as usize].params.clone();
            let mut overridden = None;
            for (slot, &g) in vtable.iter().enumerate() {
                if self.out.functions[g.0 as usize].name == name
                    && self.signature_in(id, g).0 == own_params
                {
                    overridden = Some(slot);
                    break;
                }
            }
            if kind == FnKind::Static {
                if let Some(mark) = mark {
                    self.error(
                        codes::E0132,
                        mark,
                        "`@Override` is not allowed on a static method",
                        "static methods are not inherited by objects",
                    );
                }
                continue;
            }
            let generic = !self.out.functions[f.0 as usize].type_params.is_empty();
            if generic {
                // A generic method is copied for each set of type arguments, so it has no
                // vtable slot and cannot override or be overridden: calls are direct.
                if let Some(slot) = overridden {
                    let base_span = self.out.functions[vtable[slot].0 as usize].span;
                    self.push(
                        Diagnostic::error(format!("generic method `{name}` cannot override"))
                            .with_code(codes::E0141)
                            .with_primary(span, "has type parameters")
                            .with_secondary(base_span, "the method it would override"),
                    );
                }
                if self.out.functions[f.0 as usize].is_abstract {
                    self.error(
                        codes::E0141,
                        span,
                        "an abstract method cannot have type parameters",
                        "generic methods need a body",
                    );
                }
                self.check_override_mark(f, false);
                continue;
            }
            let Some(slot) = overridden else {
                let implements = self.implements_interface_method(id, f);
                self.check_override_mark(f, implements);
                if access != Access::Private {
                    self.out.functions[f.0 as usize].slot = Some(vtable.len() as u32);
                    vtable.push(f);
                }
                continue;
            };
            let base = vtable[slot];
            let base_sig = &self.out.functions[base.0 as usize];
            let owner_name = base_sig
                .owner
                .map_or_else(String::new, |o| self.out.defs[o.0 as usize].name.clone());
            let (base_final, base_access, base_span) =
                (base_sig.is_final, base_sig.access, base_sig.span);
            let base_ret = self.signature_in(id, base).1;
            let ret = self.out.functions[f.0 as usize].ret;
            let problem = |checker: &mut Self, message: String, label: &str| {
                checker.push(
                    Diagnostic::error(message)
                        .with_code(codes::E0133)
                        .with_primary(span, label.to_string())
                        .with_secondary(base_span, "the overridden method"),
                );
            };
            if base_final {
                problem(
                    self,
                    format!("cannot override `{owner_name}.{name}`: it is `final`"),
                    "overrides a final method",
                );
            }
            if ret != base_ret && !self.is_error(ret) && !self.is_error(base_ret) {
                let message = format!(
                    "`{name}` must return {} like the method it overrides",
                    self.show(base_ret)
                );
                problem(self, message, "different return type");
            }
            if access < base_access {
                problem(
                    self,
                    format!("`{name}` cannot be less visible than `{owner_name}.{name}`"),
                    "weaker access",
                );
            }
            if mark.is_none() {
                self.push(
                    Diagnostic::error(format!(
                        "`{name}` overrides `{owner_name}.{name}` without `@Override`"
                    ))
                    .with_code(codes::E0132)
                    .with_primary(span, "add `@Override` before this method")
                    .with_note(
                        "`@Override` is required on every overriding method (Specification §11.4)",
                    ),
                );
            }
            self.out.functions[f.0 as usize].slot = Some(slot as u32);
            vtable[slot] = f;
        }
        let info = &self.out.defs[id.0 as usize];
        if !info.is_abstract {
            let missing: Vec<String> = vtable
                .iter()
                .map(|&f| &self.out.functions[f.0 as usize])
                // Abstract methods of this class itself were reported where they are declared.
                .filter(|sig| sig.is_abstract && sig.owner != Some(id))
                .map(|sig| {
                    let owner = sig
                        .owner
                        .map_or("", |o| self.out.defs[o.0 as usize].name.as_str());
                    format!("`{owner}.{}`", sig.name)
                })
                .collect();
            if !missing.is_empty() {
                let (name, span) = (info.name.clone(), info.span);
                self.push(
                    Diagnostic::error(format!(
                        "class `{name}` does not implement {}",
                        missing.join(", ")
                    ))
                    .with_code(codes::E0134)
                    .with_primary(span, "missing implementations")
                    .with_help(format!(
                        "implement them, or declare `abstract class {name}`"
                    )),
                );
            }
        }
        self.out.defs[id.0 as usize].vtable = vtable;
    }

    /// The superclass constructor a constructor calls implicitly: one without parameters.
    pub(super) fn implicit_super(&mut self, class: DefId, span: Span) {
        let Some(parent) = self.out.defs[class.0 as usize].parent else {
            return;
        };
        let constructors = self.out.defs[parent.0 as usize].constructors.clone();
        let parent_name = self.out.defs[parent.0 as usize].name.clone();
        match constructors
            .iter()
            .find(|&&c| self.out.functions[c.0 as usize].params.is_empty())
        {
            Some(&constructor) => {
                let access = self.out.functions[constructor.0 as usize].access;
                if access == Access::Private {
                    self.error(
                        codes::E0130,
                        span,
                        format!("the constructor `{parent_name}()` is private"),
                        "called implicitly here",
                    );
                }
            }
            None => self.push(
                Diagnostic::error(format!(
                    "`{parent_name}` has no constructor without parameters"
                ))
                .with_code(codes::E0131)
                .with_primary(span, "a constructor here calls `super()` implicitly")
                .with_help("call one of its constructors with `super(...)` as the first statement"),
            ),
        }
    }

    /// A class without constructors gets one that takes nothing; that needs every field to
    /// have a value (Specification §11.3).
    pub(super) fn check_implicit_constructor(&mut self, id: DefId) {
        let info = &self.out.defs[id.0 as usize];
        let Some(&constructor) = info.constructors.first() else {
            return;
        };
        if !self.out.functions[constructor.0 as usize].implicit || id == OBJECT {
            return;
        }
        let (name, span) = (info.name.clone(), info.span);
        let missing: Vec<String> = info
            .fields
            .iter()
            .filter(|f| f.init.is_none() && !self.has_default(f.ty))
            .map(|f| format!("`{}`", f.name))
            .collect();
        if !missing.is_empty() {
            self.push(
                Diagnostic::error(format!("class `{name}` needs a constructor"))
                    .with_code(codes::E0131)
                    .with_primary(
                        span,
                        format!(
                            "{} {} no default value",
                            missing.join(", "),
                            if missing.len() == 1 { "has" } else { "have" }
                        ),
                    )
                    .with_help(
                        "give the fields initializers, or declare a constructor that assigns them",
                    ),
            );
        }
        self.implicit_super(id, span);
    }

    /// `this(...)` or `super(...)`, allowed only as the first statement of a constructor.
    pub(super) fn constructor_call(
        &mut self,
        callee: ExprId,
        is_super: bool,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        let void = self.prim(P::Void);
        let word = if is_super { "super" } else { "this" };
        let context = self.context.clone();
        let allowed = context.as_ref().is_some_and(|c| {
            c.is_constructor && c.constructor_call == Some(callee) && self.is_class_def(c.id)
        });
        if !allowed {
            self.push(
                Diagnostic::error(format!(
                    "`{word}(...)` must be the first statement of a class constructor"
                ))
                .with_code(codes::E0131)
                .with_primary(span, "not allowed here"),
            );
            self.check_args(args);
            return void;
        }
        let class = context.expect("checked above").id;
        let target = if is_super {
            self.out.defs[class.0 as usize]
                .parent
                .expect("classes have a parent")
        } else {
            class
        };
        let constructors = self.out.defs[target.0 as usize].constructors.clone();
        let ident = Ident {
            name: word.to_string(),
            span: self.ast[callee].span,
        };
        let receiver = if is_super {
            self.out.defs[class.0 as usize].parent_ty
        } else {
            Some(self.out.defs[class.0 as usize].ty)
        };
        self.overloaded_call(callee, &ident, &constructors, args, span, receiver, &[]);
        self.check_chosen_access(callee, &ident);
        if !is_super {
            // The other constructor assigns every field.
            let pending: Vec<LocalId> = self
                .context
                .iter()
                .flat_map(|c| c.pending_fields.iter().flatten().copied())
                .collect();
            for local in pending {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        void
    }
}
