//! The order top-level and static variables are initialized in (Specification §19.6).
//!
//! While checking, the checker records which variables and functions each initializer,
//! function, and class's field initializers use. A variable's initializer runs after the
//! initializers of every variable it uses, directly or through the functions it calls;
//! otherwise modules run in import order, and declarations in source order. Initializers
//! that need each other are an error.

use super::*;

/// Code whose references are recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum RefOwner {
    Global(GlobalId),
    Function(FnId),
    /// The field initializers of a class or struct, which its constructors run.
    Fields(DefId),
}

#[derive(Default)]
pub(super) struct Refs {
    globals: Vec<GlobalId>,
    functions: Vec<FnId>,
}

impl Checker<'_> {
    /// Records a use of `global` by the code being checked.
    pub(super) fn note_global(&mut self, global: GlobalId) {
        if let Some(owner) = self.ref_owner {
            let refs = self.refs.entry(owner).or_default();
            if !refs.globals.contains(&global) {
                refs.globals.push(global);
            }
        }
    }

    /// Records a call of `function` by the code being checked.
    pub(super) fn note_function(&mut self, function: FnId) {
        if let Some(owner) = self.ref_owner {
            let refs = self.refs.entry(owner).or_default();
            if !refs.functions.contains(&function) {
                refs.functions.push(function);
            }
        }
    }

    /// The variables an initializer uses, directly or through what it calls.
    fn initializer_uses(&self, global: GlobalId) -> Vec<GlobalId> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let mut work = vec![RefOwner::Global(global)];
        while let Some(owner) = work.pop() {
            if !seen.insert(owner) {
                continue;
            }
            // A constructor also runs the field initializers of its class and superclasses.
            if let RefOwner::Function(f) = owner {
                let sig = &self.out.functions[f.0 as usize];
                if sig.kind == FnKind::Constructor {
                    let mut current = sig.owner;
                    while let Some(def) = current {
                        work.push(RefOwner::Fields(def));
                        current = self.out.defs[def.0 as usize].parent;
                    }
                }
            }
            let Some(refs) = self.refs.get(&owner) else {
                continue;
            };
            for &g in &refs.globals {
                if !found.contains(&g) {
                    found.push(g);
                }
            }
            work.extend(refs.functions.iter().map(|&f| RefOwner::Function(f)));
        }
        found
    }

    pub(super) fn init_order(&mut self, module: &Module) {
        let modules = self.module_order(module);
        let mut base: Vec<GlobalId> = Vec::new();
        for file in modules {
            base.extend(
                (0..self.out.globals.len() as u32)
                    .map(GlobalId)
                    .filter(|g| self.out.globals[g.0 as usize].span.file == file),
            );
        }
        // Constants have their values before anything runs.
        let runs =
            |checker: &Self, g: GlobalId| checker.out.globals[g.0 as usize].constant.is_none();
        let mut state: HashMap<GlobalId, bool> = HashMap::new(); // false: in progress
        let mut order = Vec::new();
        let mut reported = false;
        for &global in &base {
            let mut path = Vec::new();
            self.visit_global(
                global,
                &runs,
                &mut state,
                &mut order,
                &mut path,
                &mut reported,
            );
        }
        self.out.init_order = order;
    }

    fn visit_global(
        &mut self,
        global: GlobalId,
        runs: &dyn Fn(&Self, GlobalId) -> bool,
        state: &mut HashMap<GlobalId, bool>,
        order: &mut Vec<GlobalId>,
        path: &mut Vec<GlobalId>,
        reported: &mut bool,
    ) {
        match state.get(&global) {
            Some(true) => return,
            Some(false) => {
                if !*reported {
                    *reported = true;
                    self.cycle_error(global, path);
                }
                return;
            }
            None => {}
        }
        state.insert(global, false);
        path.push(global);
        let uses = if runs(self, global) {
            self.initializer_uses(global)
        } else {
            Vec::new()
        };
        let uses: Vec<GlobalId> = uses.into_iter().filter(|&g| runs(self, g)).collect();
        for used in uses {
            self.visit_global(used, runs, state, order, path, reported);
        }
        path.pop();
        state.insert(global, true);
        order.push(global);
    }

    fn cycle_error(&mut self, global: GlobalId, path: &[GlobalId]) {
        let start = path.iter().position(|&g| g == global).unwrap_or(0);
        let cycle = &path[start..];
        let name = |g: GlobalId| self.out.globals[g.0 as usize].name.clone();
        let mut names: Vec<String> = cycle.iter().map(|&g| format!("`{}`", name(g))).collect();
        names.push(format!("`{}`", name(global)));
        let first = &self.out.globals[global.0 as usize];
        let mut diagnostic = Diagnostic::error(format!(
            "the initializer of `{}` depends on itself",
            first.name
        ))
        .with_code(codes::E0146)
        .with_primary(first.span, "initialized here")
        .with_note(format!("each needs the next: {}", names.join(" -> ")));
        for &g in cycle.iter().skip(1) {
            let other = &self.out.globals[g.0 as usize];
            diagnostic = diagnostic
                .with_secondary(other.span, format!("`{}` is part of the cycle", other.name));
        }
        self.push(diagnostic.with_help(
            "compute one of them inside a function called after initialization, such as `main`",
        ));
    }
}
