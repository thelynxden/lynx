//! Modules (Specification §19): each file's own names, its exports, its imports, and the
//! prelude that `lynx:core` gives every module.
//!
//! Declarations are numbered for the whole program, as before; only names are per module.
//! A module sees its own top-level declarations, then what it imports, then the prelude.

use super::*;

/// The top-level names of one module.
#[derive(Default)]
pub(super) struct ModuleScope {
    /// Its functions and variables.
    pub names: HashMap<String, TopLevel>,
    /// Its structs, classes, interfaces, and enums.
    pub types: HashMap<String, TypeRef>,
    /// Its annotation declarations.
    pub annotations: HashMap<String, u32>,
    /// What other modules can import, by name.
    pub exports: HashMap<String, Export>,
    /// The declaration `import Name from "..."` gets.
    pub default_export: Option<String>,
    /// Names its imports bind, with the import's span.
    pub imported: HashMap<String, (Entity, Span)>,
    /// `import * as Name`: the module each name stands for.
    pub namespaces: HashMap<String, (FileId, Span)>,
}

/// An export: one of the module's own declarations, or a re-export.
#[derive(Clone, Debug)]
pub(super) enum Export {
    Own,
    From { module: FileId, name: String },
}

/// What a top-level name refers to.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Entity {
    Type(TypeRef),
    Functions(Vec<FnId>),
    Var(GlobalId),
    Annotation(u32),
}

use lynx_diagnostics::FileId;

impl Checker<'_> {
    pub(super) fn scope(&self) -> Option<&ModuleScope> {
        self.modules.get(&self.current)
    }

    pub(super) fn scope_mut(&mut self) -> &mut ModuleScope {
        self.modules.entry(self.current).or_default()
    }

    /// The file of the module that `file` belongs to: itself, unless it was generated.
    pub(super) fn home(&self, file: FileId) -> FileId {
        self.homes.get(&file).copied().unwrap_or(file)
    }

    /// Makes the module of `file` the one whose names are looked up.
    pub(super) fn enter_file(&mut self, file: FileId) {
        self.current = self.home(file);
    }

    /// A module's own declaration called `name`.
    pub(super) fn own_entity(&self, module: FileId, name: &str) -> Option<Entity> {
        let scope = self.modules.get(&module)?;
        if let Some(&found) = scope.types.get(name) {
            return Some(Entity::Type(found));
        }
        if let Some(&found) = scope.annotations.get(name) {
            return Some(Entity::Annotation(found));
        }
        match scope.names.get(name)? {
            TopLevel::Var(global) => Some(Entity::Var(*global)),
            TopLevel::Functions(overloads) => Some(Entity::Functions(overloads.clone())),
        }
    }

    /// What `module` exports as `name`, following re-exports.
    pub(super) fn export_of(&self, module: FileId, name: &str) -> Option<Entity> {
        let mut module = module;
        let mut name = name.to_string();
        // A chain of re-exports longer than this goes around in a circle.
        for _ in 0..64 {
            match self.modules.get(&module)?.exports.get(&name)? {
                Export::Own => return self.own_entity(module, &name),
                Export::From { module: m, name: n } => {
                    module = *m;
                    name = n.clone();
                }
            }
        }
        None
    }

    fn default_of(&self, module: FileId) -> Option<Entity> {
        let name = self.modules.get(&module)?.default_export.clone()?;
        self.own_entity(module, &name)
    }

    /// What `name` means at the top level of the current module: its own declaration, an
    /// import, or the prelude.
    pub(super) fn top_level(&self, name: &str) -> Option<Entity> {
        if let Some(found) = self.own_entity(self.current, name) {
            return Some(found);
        }
        if let Some((found, _)) = self.scope().and_then(|s| s.imported.get(name)) {
            return Some(found.clone());
        }
        if name == "Object" {
            return Some(Entity::Type(TypeRef::Def(classes::OBJECT)));
        }
        let core = self.core?;
        if core == self.current {
            return None;
        }
        if let Some(found) = self.export_of(core, name) {
            return Some(found);
        }
        // A build file sees lynx:build's exports after lynx:core's.
        match self.build_script {
            Some((script, api)) if script == self.current => self.export_of(api, name),
            _ => None,
        }
    }

    /// A struct, class, interface, or enum by name, as the current module sees it.
    pub(super) fn find_type(&self, name: &str) -> Option<TypeRef> {
        match self.top_level(name)? {
            Entity::Type(found) => Some(found),
            _ => None,
        }
    }

    /// The module an `import * as Name` binds `name` to, unless a local or other
    /// declaration of that name hides it.
    pub(super) fn namespace(&self, name: &str) -> Option<FileId> {
        self.scope()?.namespaces.get(name).map(|&(m, _)| m)
    }

    /// A type declared in `lynx:core`, such as `Exception`.
    pub(super) fn core_type(&self, name: &str) -> Option<TypeRef> {
        match self.own_entity(self.core?, name)? {
            Entity::Type(found) => Some(found),
            _ => None,
        }
    }

    /// `Files` in `Files.read(...)`, when it names a namespace import and no variable.
    pub(super) fn namespace_object(&self, object: ExprId) -> Option<FileId> {
        match &self.ast[object].kind {
            ExprKind::Name { name, type_args } if type_args.is_empty() => {
                if self.lookup(&name.name).is_some() || self.find_type(&name.name).is_some() {
                    return None;
                }
                self.namespace(&name.name)
            }
            _ => None,
        }
    }

    /// What `Namespace.name` exports, or a reported error.
    fn namespace_entity(&mut self, module: FileId, name: &Ident) -> Option<Entity> {
        match self.export_of(module, &name.name) {
            Some(entity) => Some(entity),
            None => {
                let private = self.own_entity(module, &name.name).is_some();
                let message = if private {
                    format!("`{}` is not exported by its module", name.name)
                } else {
                    format!("the module has no export named `{}`", name.name)
                };
                self.error(
                    codes::E0145,
                    name.span,
                    message,
                    "not found through this import",
                );
                None
            }
        }
    }

    /// `Namespace.function(args)`.
    pub(super) fn namespace_call(
        &mut self,
        callee: ExprId,
        module: FileId,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        match self.namespace_entity(module, name) {
            Some(Entity::Functions(overloads)) => {
                let explicit = match &self.ast[callee].kind {
                    ExprKind::Member { type_args, .. } => type_args.clone(),
                    _ => Vec::new(),
                };
                self.overloaded_call(callee, name, &overloads, args, span, None, &explicit)
            }
            Some(_) => {
                self.error(
                    codes::E0118,
                    name.span,
                    format!("`{}` is not a function", name.name),
                    "cannot be called",
                );
                self.check_args(args);
                self.error_ty()
            }
            None => {
                self.check_args(args);
                self.error_ty()
            }
        }
    }

    /// `Namespace.variable`.
    pub(super) fn namespace_value(&mut self, id: ExprId, module: FileId, name: &Ident) -> Ty {
        match self.namespace_entity(module, name) {
            Some(Entity::Var(global)) => {
                self.out.resolutions.insert(id, Resolution::Global(global));
                self.note_global(global);
                let declared = self.out.globals[global.0 as usize].span;
                self.note_use(name.span, declared);
                self.out.globals[global.0 as usize].ty
            }
            Some(Entity::Functions(_)) => {
                self.error(
                    codes::E0118,
                    name.span,
                    format!("`{}` is a function, not a value", name.name),
                    "functions can only be called",
                );
                self.error_ty()
            }
            Some(Entity::Type(_) | Entity::Annotation(_)) => {
                self.error(
                    codes::E0118,
                    name.span,
                    format!("`{}` is a type, not a value", name.name),
                    "use its members, or create one with `new`",
                );
                self.error_ty()
            }
            None => self.error_ty(),
        }
    }

    /// `Namespace.Type` in a type.
    pub(super) fn qualified_type(&mut self, name: &QualifiedName) -> Option<TypeRef> {
        if name.parts.len() > 2 {
            self.error(
                codes::E0119,
                name.span,
                "a type name has at most one namespace before it",
                "write `Namespace.Type`",
            );
            return None;
        }
        let (space, type_name) = (&name.parts[0], &name.parts[1]);
        let Some(module) = self.namespace(&space.name) else {
            self.error(
                codes::E0119,
                space.span,
                format!("cannot find namespace `{}`", space.name),
                "not imported with `import * as`",
            );
            return None;
        };
        match self.namespace_entity(module, type_name)? {
            Entity::Type(found) => Some(found),
            _ => {
                self.error(
                    codes::E0119,
                    type_name.span,
                    format!("`{}` is not a type", type_name.name),
                    "a function or variable",
                );
                None
            }
        }
    }

    /// The type a struct, class, interface, or enum name stands for, with type arguments.
    pub(super) fn type_ref_ty(
        &mut self,
        found: TypeRef,
        args: &Option<Vec<TypeId>>,
        span: Span,
    ) -> Ty {
        match found {
            TypeRef::Def(d) => self.apply_type_args(d, args, span),
            TypeRef::Enum(e) => {
                if args.is_some() {
                    let name = self.out.enums[e.0 as usize].name.clone();
                    self.error(
                        codes::E0141,
                        span,
                        format!("enum `{name}` takes no type arguments"),
                        "remove the `<...>`",
                    );
                }
                self.out.enums[e.0 as usize].ty
            }
        }
    }

    /// Every top-level name the current module can use, for suggestions.
    pub(super) fn top_level_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        if let Some(scope) = self.scope() {
            names.extend(scope.names.keys().cloned());
            names.extend(scope.imported.keys().cloned());
        }
        if let Some(core) = self.core.filter(|&c| c != self.current) {
            if let Some(scope) = self.modules.get(&core) {
                names.extend(scope.exports.keys().cloned());
            }
        }
        if let Some((_, api)) = self.build_script.filter(|&(s, _)| s == self.current)
            && let Some(scope) = self.modules.get(&api)
        {
            names.extend(scope.exports.keys().cloned());
        }
        names
    }

    /// Records the exports of each module's own declarations and its re-exports, before
    /// any name is looked up.
    pub(super) fn declare_exports(&mut self, module: &Module) {
        for unit in &module.units {
            self.enter_file(unit.file);
            for item in &module.items[unit.items.clone()] {
                match item {
                    Item::Decl { export, decl } => {
                        let Some(name) = decl_name(decl) else {
                            continue;
                        };
                        match export {
                            ast::Export::None => {}
                            ast::Export::Named => {
                                self.scope_mut()
                                    .exports
                                    .insert(name.name.clone(), Export::Own);
                            }
                            ast::Export::Default => {
                                if self.scope().is_some_and(|s| s.default_export.is_some()) {
                                    self.error(
                                        codes::E0145,
                                        name.span,
                                        "a module has only one default export",
                                        "a second `export default`",
                                    );
                                } else {
                                    self.scope_mut().default_export = Some(name.name.clone());
                                }
                            }
                        }
                    }
                    Item::ReExport { specs, source, .. } => {
                        let Some(&target) =
                            module.links.get(&(source.span.file, source.span.start))
                        else {
                            continue;
                        };
                        for spec in specs {
                            let exported = spec.alias.as_ref().unwrap_or(&spec.name);
                            self.scope_mut().exports.insert(
                                exported.name.clone(),
                                Export::From {
                                    module: target,
                                    name: spec.name.name.clone(),
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    /// Binds each module's imports. The first pass, before signatures, binds types and
    /// namespaces, which signatures can use; the second binds the rest and reports what
    /// cannot be imported.
    pub(super) fn bind_imports(&mut self, module: &Module, last: bool) {
        for unit in &module.units {
            self.enter_file(unit.file);
            for import in &unit.imports {
                let Some(&target) = module
                    .links
                    .get(&(import.source.span.file, import.source.span.start))
                else {
                    continue; // the driver reported it
                };
                let path = import.source.value.clone();
                match &import.kind {
                    ImportKind::SideEffect => {}
                    ImportKind::Namespace(name) => {
                        if !last {
                            self.bind_name(&name.clone(), None, Some(target), last);
                        }
                    }
                    ImportKind::Default(name) => match self.default_of(target) {
                        Some(entity) => self.bind_name(name, Some(entity), None, last),
                        None if last => self.error(
                            codes::E0145,
                            name.span,
                            format!("`{path}` has no default export"),
                            "nothing to import here",
                        ),
                        None => {}
                    },
                    ImportKind::Named(specs) => {
                        for spec in specs {
                            let local = spec.alias.as_ref().unwrap_or(&spec.name);
                            // A generated test or build runner reaches declarations that are not exported.
                            let found = self.export_of(target, &spec.name.name).or_else(|| {
                                (Some(unit.file) == module.test_runner)
                                    .then(|| self.own_entity(target, &spec.name.name))
                                    .flatten()
                            });
                            match found {
                                Some(entity) => self.bind_name(local, Some(entity), None, last),
                                None if last => self.not_exported(target, &spec.name, &path),
                                None => {}
                            }
                        }
                    }
                }
            }
            if last {
                self.check_re_exports(module, unit);
            }
        }
    }

    fn not_exported(&mut self, target: FileId, name: &Ident, path: &str) {
        let private = self.own_entity(target, &name.name).is_some();
        let mut diagnostic = if private {
            Diagnostic::error(format!("`{}` is not exported by `{path}`", name.name))
                .with_code(codes::E0145)
                .with_primary(name.span, "private to its module")
                .with_help("add `export` to its declaration")
        } else {
            Diagnostic::error(format!("`{path}` has no export named `{}`", name.name))
                .with_code(codes::E0145)
                .with_primary(name.span, "not found")
        };
        let exported: Vec<String> = self
            .modules
            .get(&target)
            .map(|s| s.exports.keys().cloned().collect())
            .unwrap_or_default();
        if !private {
            if let Some(suggestion) = suggest(&name.name, exported.iter().map(String::as_str)) {
                diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
            }
        }
        self.push(diagnostic);
    }

    /// Binds one imported name in the current module (an entity, or a namespace).
    fn bind_name(
        &mut self,
        local: &Ident,
        entity: Option<Entity>,
        namespace: Option<FileId>,
        last: bool,
    ) {
        // Types are bound in the first pass, everything in the last: skip repeats.
        if let (Some(entity), Some(scope)) = (&entity, self.scope()) {
            if scope
                .imported
                .get(&local.name)
                .is_some_and(|(e, s)| e == entity && *s == local.span)
            {
                return;
            }
        }
        if !last && !matches!(entity, Some(Entity::Type(_) | Entity::Annotation(_)) | None) {
            return;
        }
        if let Some(own) = self.own_entity(self.current, &local.name) {
            let span = self.entity_span(&own);
            self.push(
                Diagnostic::error(format!(
                    "`{}` is already declared in this module",
                    local.name
                ))
                .with_code(codes::E0145)
                .with_primary(local.span, "imported here")
                .with_secondary(span, "declared here")
                .with_help("rename the import: `{ Name as OtherName }`"),
            );
            return;
        }
        let earlier = self.scope().and_then(|s| {
            s.imported
                .get(&local.name)
                .map(|(e, span)| (Some(e.clone()), *span))
                .or_else(|| s.namespaces.get(&local.name).map(|&(_, span)| (None, span)))
        });
        if let Some((earlier_entity, earlier_span)) = earlier {
            // The same declaration imported twice under one name is harmless.
            if earlier_entity.is_some() && earlier_entity == entity {
                return;
            }
            self.push(
                Diagnostic::error(format!("`{}` is imported twice", local.name))
                    .with_code(codes::E0145)
                    .with_primary(local.span, "imported again here")
                    .with_secondary(earlier_span, "first imported here")
                    .with_help("rename one of them with `as`"),
            );
            return;
        }
        match (entity, namespace) {
            (Some(entity), _) => {
                self.scope_mut()
                    .imported
                    .insert(local.name.clone(), (entity, local.span));
            }
            (None, Some(module)) => {
                self.scope_mut()
                    .namespaces
                    .insert(local.name.clone(), (module, local.span));
            }
            (None, None) => {}
        }
    }

    fn entity_span(&self, entity: &Entity) -> Span {
        match entity {
            Entity::Type(found) => self.type_ref_span(*found),
            Entity::Functions(overloads) => self.out.functions[overloads[0].0 as usize].span,
            Entity::Var(global) => self.out.globals[global.0 as usize].span,
            Entity::Annotation(id) => self.out.annotations[*id as usize].span,
        }
    }

    fn check_re_exports(&mut self, module: &Module, unit: &Unit) {
        for item in &module.items[unit.items.clone()] {
            let Item::ReExport { specs, source, .. } = item else {
                continue;
            };
            let Some(&target) = module.links.get(&(source.span.file, source.span.start)) else {
                continue;
            };
            for spec in specs {
                if self.export_of(target, &spec.name.name).is_none() {
                    self.not_exported(target, &spec.name, &source.value);
                }
            }
        }
    }

    /// Exported declarations cannot show types that other modules cannot name
    /// (Specification §19.3).
    pub(super) fn check_exposed_types(&mut self, module: &Module) {
        for unit in &module.units {
            // A generated unit's exports are its module's.
            if Some(unit.file) == self.core || self.homes.contains_key(&unit.file) {
                continue;
            }
            self.enter_file(unit.file);
            let exported: Vec<String> = match self.scope() {
                Some(scope) => scope
                    .exports
                    .iter()
                    .filter(|(_, e)| matches!(e, Export::Own))
                    .map(|(n, _)| n.clone())
                    .chain(scope.default_export.clone())
                    .collect(),
                None => continue,
            };
            for name in exported {
                let Some(entity) = self.own_entity(unit.file, &name) else {
                    continue;
                };
                let mut shown: Vec<(Ty, Span)> = Vec::new();
                match entity {
                    Entity::Functions(overloads) => {
                        for f in overloads {
                            let sig = &self.out.functions[f.0 as usize];
                            shown.extend(sig.params.iter().map(|&t| (t, sig.span)));
                            shown.push((sig.ret, sig.span));
                        }
                    }
                    Entity::Var(global) => {
                        let g = &self.out.globals[global.0 as usize];
                        shown.push((g.ty, g.span));
                    }
                    Entity::Type(TypeRef::Def(def)) => {
                        let info = &self.out.defs[def.0 as usize];
                        shown.extend(info.parent_types().map(|t| (t, info.span)));
                        for field in info.fields.iter().filter(|f| f.access != Access::Private) {
                            shown.push((field.ty, field.span));
                        }
                        let methods: Vec<FnId> = info
                            .methods
                            .values()
                            .flatten()
                            .chain(&info.constructors)
                            .copied()
                            .collect();
                        for f in methods {
                            let sig = &self.out.functions[f.0 as usize];
                            if sig.access == Access::Private || sig.implicit {
                                continue;
                            }
                            shown.extend(sig.params.iter().map(|&t| (t, sig.span)));
                            if sig.kind != FnKind::Constructor {
                                shown.push((sig.ret, sig.span));
                            }
                        }
                    }
                    Entity::Type(TypeRef::Enum(_)) | Entity::Annotation(_) => {}
                }
                for (ty, span) in shown {
                    if let Some(hidden) = self.private_type_in(ty, unit.file) {
                        self.push(
                            Diagnostic::error(format!(
                                "exported `{name}` uses `{hidden}`, which is not exported"
                            ))
                            .with_code(codes::E0145)
                            .with_primary(span, format!("other modules cannot name `{hidden}`"))
                            .with_help(format!("export `{hidden}` too")),
                        );
                    }
                }
            }
        }
    }

    /// A type declared in `module` without `export` that `ty` mentions.
    fn private_type_in(&self, ty: Ty, module: FileId) -> Option<String> {
        let exported = |checker: &Self, name: &str| {
            checker.modules.get(&module).is_some_and(|s| {
                s.exports.contains_key(name) || s.default_export.as_deref() == Some(name)
            })
        };
        match self.out.types.kind(ty) {
            TyKind::Nullable(inner) | TyKind::Array(inner) => self.private_type_in(*inner, module),
            TyKind::Struct { id, args, .. }
            | TyKind::Class { id, args, .. }
            | TyKind::Interface { id, args, .. } => {
                let info = &self.out.defs[*id as usize];
                if self.home(info.span.file) == module
                    && !exported(self, &info.name)
                    && !info.name.contains('#')
                {
                    return Some(info.name.clone());
                }
                args.iter().find_map(|&a| self.private_type_in(a, module))
            }
            TyKind::Enum { id, .. } => {
                let info = &self.out.enums[*id as usize];
                (self.home(info.span.file) == module && !exported(self, &info.name))
                    .then(|| info.name.clone())
            }
            _ => None,
        }
    }

    /// The order modules are initialized in: `lynx:core`, then every module after the
    /// modules it imports, depth first from the entry (Specification §19.6).
    pub(super) fn module_order(&self, module: &Module) -> Vec<FileId> {
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        if let Some(core) = self.core {
            seen.insert(core);
            order.push(core);
        }
        fn visit(
            file: FileId,
            module: &Module,
            seen: &mut HashSet<FileId>,
            order: &mut Vec<FileId>,
        ) {
            if !seen.insert(file) {
                return;
            }
            // A module's generated units come with it: after its own file, in order.
            let generated = |u: &&Unit| module.home(u.file) == file && u.file != file;
            for unit in module
                .units
                .iter()
                .filter(|u| u.file == file)
                .chain(module.units.iter().filter(generated))
            {
                let mut targets: Vec<FileId> = unit
                    .imports
                    .iter()
                    .filter_map(|i| module.links.get(&(i.source.span.file, i.source.span.start)))
                    .copied()
                    .collect();
                for item in &module.items[unit.items.clone()] {
                    if let Item::ReExport { source, .. } = item {
                        targets.extend(module.links.get(&(source.span.file, source.span.start)));
                    }
                }
                for target in targets {
                    visit(target, module, seen, order);
                }
            }
            order.push(file);
            order.extend(module.units.iter().filter(generated).map(|u| u.file));
        }
        visit(module.file, module, &mut seen, &mut order);
        // Modules nothing reaches (none, normally) still come last.
        for unit in &module.units {
            if !seen.contains(&self.home(unit.file)) {
                order.push(unit.file);
            }
        }
        order
    }
}

/// The name a declaration exports.
fn decl_name(decl: &Decl) -> Option<&Ident> {
    match decl {
        Decl::Function(f) => Some(&f.name),
        Decl::Variable(v) => Some(&v.name),
        other => type_decl_name(other),
    }
}

use lynx_syntax::ast;
