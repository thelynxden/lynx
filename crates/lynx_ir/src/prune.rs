//! Removes functions, classes, and globals a program never uses: everything not reachable
//! from the entry point and module initialization (a global that only initialization
//! writes is unused too, such as lynx:core's event loop in programs without tasks). `Object` is in every program but only kept when a
//! class is used, and unused helpers never reach the C compiler as unused static functions.

use std::collections::HashSet;

use crate::ir::*;

pub fn prune(mut program: Program) -> Program {
    let mut functions: HashSet<FuncId> = HashSet::new();
    let mut classes: HashSet<ClassId> = HashSet::new();
    let mut work: Vec<FuncId> = program
        .entry
        .iter()
        .map(|e| e.func)
        .chain(program.init)
        .chain(program.run_thread)
        .collect();
    let mark_class = |class: ClassId, classes: &mut HashSet<ClassId>, program: &Program| {
        let mut current = Some(class);
        while let Some(c) = current.filter(|c| classes.insert(*c)) {
            current = program.classes[c.0 as usize].parent;
        }
    };
    loop {
        while let Some(func) = work.pop() {
            if !functions.insert(func) {
                continue;
            }
            for block in &program.functions[func.0 as usize].blocks {
                for inst in &block.insts {
                    match inst {
                        Inst::Call { func, .. } => work.push(*func),
                        Inst::New { class, .. }
                        | Inst::GetField { class, .. }
                        | Inst::PutField { class, .. }
                        | Inst::InstanceOf {
                            test: TypeTest::Class(class),
                            ..
                        }
                        | Inst::CheckCast {
                            test: TypeTest::Class(class),
                            ..
                        } => mark_class(*class, &mut classes, &program),
                        _ => {}
                    }
                }
            }
        }
        // Anything that can throw needs the functions that raise and report exceptions.
        if functions
            .iter()
            .any(|&f| can_throw(&program.functions[f.0 as usize]))
        {
            for hook in [program.raise, program.uncaught].into_iter().flatten() {
                if !functions.contains(&hook) {
                    work.push(hook);
                }
            }
        }
        // Any method in the vtable of a class in use may run through a virtual call.
        for &class in &classes {
            let def = &program.classes[class.0 as usize];
            let itables = def.itables.iter().flat_map(|(_, slots)| slots);
            for slot in def.vtable.iter().chain(itables).flatten() {
                if !functions.contains(slot) {
                    work.push(*slot);
                }
            }
        }
        if work.is_empty() {
            break;
        }
    }

    let renumber = |kept: &dyn Fn(usize) -> bool, len: usize| -> Vec<Option<u32>> {
        let mut next = 0;
        (0..len)
            .map(|i| {
                kept(i).then(|| {
                    next += 1;
                    next - 1
                })
            })
            .collect()
    };
    let function_map = renumber(
        &|i| functions.contains(&FuncId(i as u32)),
        program.functions.len(),
    );
    let class_map = renumber(
        &|i| classes.contains(&ClassId(i as u32)),
        program.classes.len(),
    );
    // Globals that kept code reads, or writes outside module initialization.
    let mut globals: HashSet<GlobalId> = HashSet::new();
    for &f in &functions {
        for inst in program.functions[f.0 as usize]
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
        {
            match inst {
                Inst::LoadGlobal { global, .. } => {
                    globals.insert(*global);
                }
                Inst::StoreGlobal { global, .. } if Some(f) != program.init => {
                    globals.insert(*global);
                }
                _ => {}
            }
        }
    }
    let global_map = renumber(
        &|i| globals.contains(&GlobalId(i as u32)),
        program.globals.len(),
    );
    if let Some(init) = program.init {
        for block in &mut program.functions[init.0 as usize].blocks {
            let spans = std::mem::take(&mut block.spans);
            let insts = std::mem::take(&mut block.insts);
            for (index, inst) in insts.into_iter().enumerate() {
                if let Inst::StoreGlobal { global, .. } = &inst
                    && global_map[global.0 as usize].is_none()
                {
                    continue;
                }
                if let Some(span) = spans.get(index) {
                    block.spans.push(*span);
                }
                block.insts.push(inst);
            }
        }
    }
    let global = |g: GlobalId| GlobalId(global_map[g.0 as usize].expect("global in use"));
    let func = |f: FuncId| FuncId(function_map[f.0 as usize].expect("reachable function"));
    let class = |c: ClassId| ClassId(class_map[c.0 as usize].expect("class in use"));

    let old_functions = std::mem::take(&mut program.functions);
    for (index, mut function) in old_functions.into_iter().enumerate() {
        if function_map[index].is_none() {
            continue;
        }
        for block in &mut function.blocks {
            for inst in &mut block.insts {
                match inst {
                    Inst::Call { func: f, .. } => *f = func(*f),
                    // The method a virtual call names may be gone; the call stays virtual.
                    Inst::CallVirtual { method, .. } => {
                        *method = method.and_then(|m| function_map[m.0 as usize]).map(FuncId);
                    }
                    Inst::LoadGlobal { global: g, .. } | Inst::StoreGlobal { global: g, .. } => {
                        *g = global(*g)
                    }
                    Inst::New { class: c, .. }
                    | Inst::GetField { class: c, .. }
                    | Inst::PutField { class: c, .. }
                    | Inst::InstanceOf {
                        test: TypeTest::Class(c),
                        ..
                    }
                    | Inst::CheckCast {
                        test: TypeTest::Class(c),
                        ..
                    } => *c = class(*c),
                    _ => {}
                }
            }
        }
        program.functions.push(function);
    }
    let old_classes = std::mem::take(&mut program.classes);
    for (index, mut def) in old_classes.into_iter().enumerate() {
        if class_map[index].is_none() {
            continue;
        }
        def.parent = def.parent.map(class);
        let itables = def.itables.iter_mut().flat_map(|(_, slots)| slots);
        for slot in def.vtable.iter_mut().chain(itables).flatten() {
            *slot = func(*slot);
        }
        program.classes.push(def);
    }
    let old_globals = std::mem::take(&mut program.globals);
    program.globals = old_globals
        .into_iter()
        .enumerate()
        .filter(|(index, _)| global_map[*index].is_some())
        .map(|(_, g)| g)
        .collect();
    if let Some(entry) = &mut program.entry {
        entry.func = func(entry.func);
    }
    program.init = program.init.map(func);
    let keep = |hook: Option<FuncId>| hook.filter(|f| function_map[f.0 as usize].is_some());
    program.raise = keep(program.raise).map(func);
    program.uncaught = keep(program.uncaught).map(func);
    program.run_thread = keep(program.run_thread).map(func);
    program
}

/// Whether running `f` can throw an exception, including the runtime's own errors.
pub(crate) fn can_throw(f: &Function) -> bool {
    f.blocks.iter().any(|block| {
        matches!(block.terminator, Terminator::Throw(_))
            || block.insts.iter().any(|inst| match inst {
                Inst::Binary { op, overflow, .. } => {
                    *overflow == Overflow::Trap || matches!(op, BinOp::Div | BinOp::Rem)
                }
                Inst::Unary { overflow, .. } => *overflow == Overflow::Trap,
                Inst::StrOp { op, .. } => *op == StrOp::Substring,
                Inst::NewArray { .. }
                | Inst::ArrayGet { .. }
                | Inst::ArraySet { .. }
                | Inst::ArrayCopy { .. }
                | Inst::CheckNull { .. }
                | Inst::CheckCast { .. } => true,
                _ => false,
            })
    })
}
