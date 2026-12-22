//! Interfaces (Specification §12): `implements` and interface `extends`, the method table of
//! each class or struct for each interface it implements, `default` methods and their
//! conflicts, and conversions to interface types.
//!
//! Dispatch: every interface lists its own instance methods (abstract and `default`) as
//! slots. Each class has one table per interface it implements, directly or not; a call
//! through an interface finds the object's table for that interface by the interface's ID,
//! then calls the method in the slot.

use super::*;

impl Checker<'_> {
    /// Resolves `implements` of classes and structs and `extends` of interfaces.
    pub(super) fn resolve_interfaces(&mut self, defs: &[(&TypeDecl, DefId)]) {
        for &(decl, id) in defs {
            self.enter_def(id);
            let mut tys: Vec<Ty> = Vec::new();
            let is_interface = self.out.defs[id.0 as usize].kind == DefKind::Interface;
            let list = if is_interface {
                &decl.extends
            } else {
                &decl.implements
            };
            let mut interfaces = Vec::new();
            for &ty in list {
                let resolved = self.resolve_type(ty);
                match self.out.types.kind(resolved).clone() {
                    TyKind::Interface { id: interface, .. } => {
                        if !interfaces.contains(&DefId(interface)) {
                            interfaces.push(DefId(interface));
                            tys.push(resolved);
                        } else if !tys.contains(&resolved) {
                            self.error(
                                codes::E0141,
                                self.ast[ty].span,
                                format!(
                                    "{} is already implemented with other type arguments",
                                    self.show(resolved)
                                ),
                                "a type implements a generic interface once",
                            );
                        }
                    }
                    TyKind::Error => {}
                    other => {
                        let help = if matches!(other, TyKind::Class { .. }) && !is_interface {
                            "a class extends another class with `extends`"
                        } else {
                            "only interfaces can be implemented or extended here"
                        };
                        self.push(
                            Diagnostic::error(format!(
                                "{} is not an interface",
                                self.show(resolved)
                            ))
                            .with_code(codes::E0135)
                            .with_primary(self.ast[ty].span, "not an interface")
                            .with_help(help),
                        );
                    }
                }
            }
            self.out.defs[id.0 as usize].interfaces = interfaces;
            self.out.defs[id.0 as usize].interface_tys = tys;
        }
        self.type_scope.clear();
        for &(_, id) in defs {
            let info = &self.out.defs[id.0 as usize];
            if info.kind == DefKind::Interface && self.interface_closure(id).contains(&id) {
                let (name, span) = (info.name.clone(), info.span);
                self.error(
                    codes::E0135,
                    span,
                    format!("interface `{name}` extends itself"),
                    "the interface hierarchy has a cycle here",
                );
                self.out.defs[id.0 as usize].interfaces.clear();
                self.out.defs[id.0 as usize].interface_tys.clear();
            }
        }
    }

    /// Every interface `def` implements or extends, directly or through superclasses and
    /// other interfaces, nearest first. An interface is not in its own closure.
    pub(super) fn interface_closure(&self, def: DefId) -> Vec<DefId> {
        let mut queue: std::collections::VecDeque<DefId> = std::collections::VecDeque::new();
        let mut current = Some(def);
        while let Some(d) = current {
            queue.extend(&self.out.defs[d.0 as usize].interfaces);
            current = self.out.defs[d.0 as usize].parent;
        }
        let mut closure = Vec::new();
        while let Some(interface) = queue.pop_front() {
            if !closure.contains(&interface) {
                closure.push(interface);
                queue.extend(&self.out.defs[interface.0 as usize].interfaces);
            }
        }
        closure
    }

    /// The definitions whose members `def` has: its superclasses, then its interfaces (not
    /// for structs, whose interface methods need a boxed value), then `Object` for interfaces.
    pub(super) fn ancestors(&self, def: DefId) -> Vec<DefId> {
        let mut found = Vec::new();
        let mut current = Some(def);
        while let Some(d) = current {
            found.push(d);
            current = self.out.defs[d.0 as usize].parent;
        }
        match self.out.defs[def.0 as usize].kind {
            DefKind::Struct => {}
            DefKind::Class => found.extend(self.interface_closure(def)),
            DefKind::Interface => {
                found.extend(self.interface_closure(def));
                found.push(classes::OBJECT);
            }
        }
        found
    }

    /// Methods of an interface that `sig` (a method elsewhere) implements or overrides.
    fn interface_methods_matching(
        &mut self,
        def: DefId,
        interfaces: &[DefId],
        f: FnId,
    ) -> Vec<FnId> {
        let (name, params) = {
            let sig = &self.out.functions[f.0 as usize];
            (sig.name.clone(), sig.params.clone())
        };
        let methods: Vec<FnId> = interfaces
            .iter()
            .flat_map(|&i| self.out.defs[i.0 as usize].vtable.iter().copied())
            .collect();
        let mut found = Vec::new();
        for m in methods {
            if self.out.functions[m.0 as usize].name == name
                && self.signature_in(def, m).0 == params
            {
                found.push(m);
            }
        }
        found
    }

    /// Whether `f`, a method of `def`, implements an interface method.
    pub(super) fn implements_interface_method(&mut self, def: DefId, f: FnId) -> bool {
        !self
            .interface_methods_matching(def, &self.interface_closure(def), f)
            .is_empty()
    }

    /// Reports a missing or misplaced `@Override` on `f`, which overrides something exactly
    /// when `overrides` is true.
    pub(super) fn check_override_mark(&mut self, f: FnId, overrides: bool) {
        let sig = &self.out.functions[f.0 as usize];
        let (name, span) = (sig.name.clone(), sig.span);
        match (self.override_marks.get(&f).copied(), overrides) {
            (Some(mark), false) => self.error(
                codes::E0132,
                mark,
                format!("`{name}` has `@Override` but does not override anything"),
                "no superclass or interface method has this name and these parameter types",
            ),
            (None, true) => self.push(
                Diagnostic::error(format!(
                    "`{name}` implements an interface method without `@Override`"
                ))
                .with_code(codes::E0132)
                .with_primary(span, "add `@Override` before this method")
                .with_note(
                    "`@Override` is required on every overriding method (Specification §11.4)",
                ),
            ),
            _ => {}
        }
    }

    /// An interface's slots: its own instance methods in declaration order.
    pub(super) fn build_interface(&mut self, id: DefId) {
        let mut own: Vec<FnId> = self.out.defs[id.0 as usize]
            .methods
            .values()
            .flatten()
            .copied()
            .collect();
        own.sort();
        let parents = self.interface_closure(id);
        let mut slots = Vec::new();
        for f in own {
            if self.out.functions[f.0 as usize].kind == FnKind::Static {
                if let Some(mark) = self.override_marks.get(&f).copied() {
                    self.error(
                        codes::E0132,
                        mark,
                        "`@Override` is not allowed on a static method",
                        "static methods are not inherited by objects",
                    );
                }
                continue;
            }
            let overrides = !self.interface_methods_matching(id, &parents, f).is_empty();
            self.check_override_mark(f, overrides);
            // Each set of type arguments is a separate copy of a generic method, so it cannot
            // be called through a method table: only `default` ones, called directly.
            let sig = &self.out.functions[f.0 as usize];
            if !sig.type_params.is_empty() {
                if sig.is_abstract {
                    let span = sig.span;
                    self.error(
                        codes::E0141,
                        span,
                        "an abstract interface method cannot have type parameters",
                        "generic methods need a body",
                    );
                }
                continue;
            }
            self.out.functions[f.0 as usize].slot = Some(slots.len() as u32);
            slots.push(f);
        }
        self.out.defs[id.0 as usize].vtable = slots;
    }

    /// The method tables of a class or struct, one per interface it implements.
    pub(super) fn build_itables(&mut self, id: DefId) {
        let closure = self.interface_closure(id);
        let info = &self.out.defs[id.0 as usize];
        let (kind, is_abstract, name, span) =
            (info.kind, info.is_abstract, info.name.clone(), info.span);
        if kind == DefKind::Struct {
            // Struct methods never override a superclass, so only interfaces need `@Override`.
            let mut own: Vec<FnId> = info.methods.values().flatten().copied().collect();
            own.sort();
            for f in own {
                if self.out.functions[f.0 as usize].kind == FnKind::Method {
                    let implements = self.implements_interface_method(id, f);
                    self.check_override_mark(f, implements);
                } else if let Some(mark) = self.override_marks.get(&f).copied() {
                    self.error(
                        codes::E0132,
                        mark,
                        "`@Override` is not allowed on a static method",
                        "static methods are not inherited by objects",
                    );
                }
            }
        }
        let mut reported: HashSet<(String, Vec<Ty>)> = HashSet::new();
        let mut seen: HashSet<(String, Vec<Ty>)> = HashSet::new();
        let mut itables = Vec::new();
        for interface in closure {
            let slots = self.out.defs[interface.0 as usize].vtable.clone();
            let mut row = Vec::new();
            for method in slots {
                let sig = &self.out.functions[method.0 as usize];
                let key = (sig.name.clone(), sig.params.clone());
                let method_name = sig.name.clone();
                // Interfaces may share a method; report its problems once.
                let first_time = seen.insert(key.clone());
                let found = self.implementation(id, method, first_time);
                if found.is_none() && !is_abstract && reported.insert(key) {
                    let interface_name = &self.out.defs[interface.0 as usize].name;
                    let kind_word = if kind == DefKind::Struct {
                        "struct"
                    } else {
                        "class"
                    };
                    self.push(
                        Diagnostic::error(format!(
                            "{kind_word} `{name}` does not implement `{interface_name}.{method_name}`"
                        ))
                        .with_code(codes::E0134)
                        .with_primary(span, "missing implementation"),
                    );
                }
                row.push(found);
            }
            itables.push((interface, row));
        }
        self.out.defs[id.0 as usize].itables = itables;
    }

    /// What runs for interface method `method` on values of `def`: a method of the class (or
    /// its superclasses) or struct with the same signature, or else the most specific
    /// `default` method of its interfaces.
    fn implementation(&mut self, def: DefId, method: FnId, report: bool) -> Option<FnId> {
        let sig = &self.out.functions[method.0 as usize];
        let name = sig.name.clone();
        let interface = sig.owner.expect("interface methods have an owner");
        let (params, ret) = self.signature_in(def, method);
        let mut current = Some(def);
        while let Some(d) = current {
            let candidates = self.out.defs[d.0 as usize]
                .methods
                .get(&name)
                .cloned()
                .unwrap_or_default();
            for f in candidates {
                let (found_params, found_ret) = self.signature_in(def, f);
                let found = &self.out.functions[f.0 as usize];
                if found.kind != FnKind::Method || found_params != params {
                    continue;
                }
                let (access, span) = (found.access, found.span);
                let interface_name = self.out.defs[interface.0 as usize].name.clone();
                if access != Access::Public && d == def && report {
                    self.error(
                        codes::E0133,
                        span,
                        format!("`{name}` must be public to implement `{interface_name}.{name}`"),
                        "interface methods are public",
                    );
                }
                if found_ret != ret
                    && !self.is_error(ret)
                    && !self.is_error(found_ret)
                    && d == def
                    && report
                {
                    let message = format!(
                        "`{name}` must return {} to implement `{interface_name}.{name}`",
                        self.show(ret)
                    );
                    self.error(codes::E0133, span, message, "different return type");
                }
                return Some(f);
            }
            current = self.out.defs[d.0 as usize].parent;
        }
        // No method of its own: a `default` method, from the most specific interface.
        // Its parameters are compared as `def` sees them: a generic interface's `default`
        // method is written in the interface's own type parameters.
        let closure = self.interface_closure(def);
        let mut defaults: Vec<(DefId, FnId)> = Vec::new();
        for &i in &closure {
            for f in self.out.defs[i.0 as usize].vtable.clone() {
                let other = &self.out.functions[f.0 as usize];
                if other.name == name && !other.is_abstract && self.signature_in(def, f).0 == params
                {
                    defaults.push((i, f));
                }
            }
        }
        let most_specific: Vec<(DefId, FnId)> = defaults
            .iter()
            .copied()
            .filter(|&(i, _)| {
                !defaults
                    .iter()
                    .any(|&(j, _)| j != i && self.interface_closure(j).contains(&i))
            })
            .collect();
        if most_specific.len() > 1 && report {
            let names: Vec<String> = most_specific
                .iter()
                .map(|&(i, _)| format!("`{}`", self.out.defs[i.0 as usize].name))
                .collect();
            let info = &self.out.defs[def.0 as usize];
            let (def_name, span) = (info.name.clone(), info.span);
            self.push(
                Diagnostic::error(format!(
                    "`{def_name}` inherits conflicting default methods `{name}` from {}",
                    names.join(" and ")
                ))
                .with_code(codes::E0133)
                .with_primary(span, "ambiguous default method")
                .with_help(format!("override `{name}` in `{def_name}`")),
            );
        }
        most_specific.first().map(|&(_, f)| f)
    }
}
