//! Optimizations on the IR (docs/TASKS.md T23.2, Architecture §3), over the whole program:
//!
//! - **Devirtualization:** a virtual or interface call that only one method can answer,
//!   given every class in the program, becomes a direct call. `final` methods and classes
//!   without overriding subclasses are the common case.
//! - **Null checks:** `!!` (`CheckNull`) and `== null` (`IsNull`) on a local that is never
//!   null (a new object, `this`, a copy of one) are removed.
//! - **Bounds checks:** an array access whose index counts up from 0 and was just checked
//!   against the array's length by the loop condition needs no check (`Facts::in_bounds`).
//! - **Escape analysis:** a new object that is never stored anywhere, returned, thrown,
//!   or passed where it could be kept, and that no variable still holds when a loop goes
//!   around, can live on the stack (`Facts::stack`).

use std::collections::{HashMap, HashSet};

use crate::asyncs::{operands, terminator_uses};
use crate::ir::*;

/// Objects of classes with more fields than this stay on the heap: stack frames stay small.
const MAX_STACK_FIELDS: usize = 16;

pub fn optimize(mut program: Program) -> Program {
    devirtualize(&mut program);
    let non_null = non_null(&program);
    remove_null_checks(&mut program, &non_null);
    program.facts.in_bounds = in_bounds(&program);
    program.facts.stack = stack_objects(&program);
    program
}

// Devirtualization.

/// Each class's ancestors, itself first.
fn ancestors(program: &Program) -> Vec<Vec<usize>> {
    (0..program.classes.len())
        .map(|class| {
            let mut chain = vec![class];
            let mut at = class;
            while let Some(parent) = program.classes[at].parent {
                at = parent.0 as usize;
                chain.push(at);
            }
            chain
        })
        .collect()
}

/// The methods a virtual or interface call can run, given every class in the program;
/// `None` when that is not known (a virtual call that names no method, or an abstract slot
/// in a class that can be created).
fn call_targets(
    program: &Program,
    ancestors: &[Vec<usize>],
    inst: &Inst,
) -> Option<HashSet<FuncId>> {
    let classes = &program.classes;
    let mut targets = HashSet::new();
    match inst {
        Inst::CallVirtual {
            slot,
            method: Some(method),
            ..
        } => {
            for (index, class) in classes.iter().enumerate() {
                if class.is_abstract {
                    continue;
                }
                let inherits = ancestors[index].iter().any(|&a| {
                    classes[a].vtable.get(*slot as usize).copied().flatten() == Some(*method)
                });
                if inherits {
                    targets.insert(class.vtable.get(*slot as usize).copied().flatten()?);
                }
            }
        }
        Inst::CallInterface {
            interface, slot, ..
        } => {
            for class in classes.iter().filter(|c| !c.is_abstract) {
                if let Some((_, methods)) = class.itables.iter().find(|(i, _)| i == interface) {
                    targets.insert(methods.get(*slot as usize).copied().flatten()?);
                }
            }
        }
        _ => return None,
    }
    Some(targets)
}

fn devirtualize(program: &mut Program) {
    let ancestors = ancestors(program);
    let mut changes = Vec::new();
    for (f, function) in program.functions.iter().enumerate() {
        for (b, block) in function.blocks.iter().enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                if let Some(targets) = call_targets(program, &ancestors, inst)
                    && targets.len() == 1
                {
                    let target = *targets.iter().next().unwrap();
                    // Instances of a generic interface share its slots: a target for
                    // another type argument does not fit this call (which then never runs).
                    if fits(program, function, inst, target) {
                        changes.push((f, b, i, target));
                    }
                }
            }
        }
    }
    for (f, b, i, target) in changes {
        let inst = &mut program.functions[f].blocks[b].insts[i];
        let (Inst::CallVirtual { dst, args, .. } | Inst::CallInterface { dst, args, .. }) = inst
        else {
            unreachable!("only calls were collected");
        };
        *inst = Inst::Call {
            dst: *dst,
            func: target,
            args: std::mem::take(args),
        };
    }
}

/// Whether `target` takes the call's arguments and returns what it expects.
fn fits(program: &Program, caller: &Function, call: &Inst, target: FuncId) -> bool {
    let (Inst::CallVirtual { dst, args, .. } | Inst::CallInterface { dst, args, .. }) = call else {
        return false;
    };
    let callee = &program.functions[target.0 as usize];
    let ret = dst.map_or(Type::Void, |d| caller.local_type(d));
    callee.params.len() == args.len()
        && (dst.is_none() || callee.ret == ret)
        && callee
            .params
            .iter()
            .zip(args)
            .skip(1)
            .all(|(p, a)| callee.local_type(*p) == caller.local_type(*a))
}

// Null checks.

/// Locals that are never null, by function: every value they are given is a new object or
/// array, `this`, or another such local.
fn non_null(program: &Program) -> Vec<HashSet<LocalId>> {
    program
        .functions
        .iter()
        .map(|function| {
            let mut sources: HashMap<LocalId, Vec<Option<LocalId>>> = HashMap::new();
            // `None`: a value that may be null; `Some(l)`: as non-null as `l`.
            let mut fresh = HashSet::new();
            for block in &function.blocks {
                for inst in &block.insts {
                    match inst {
                        Inst::New { dst, .. }
                        | Inst::NewArray { dst, .. }
                        | Inst::StringChars { dst, .. } => {
                            fresh.insert(*dst);
                        }
                        Inst::Copy { dst, src } | Inst::Unwrap { dst, src } => {
                            sources.entry(*dst).or_default().push(Some(*src));
                        }
                        _ => {
                            for def in operands(inst).1 {
                                sources.entry(def).or_default().push(None);
                            }
                        }
                    }
                }
            }
            // `this`: the first parameter of a method.
            let this = function
                .params
                .first()
                .filter(|p| function.locals[p.0 as usize].name.as_deref() == Some("this"));
            // A new object, or `this`, that is never given another value.
            let mut known: HashSet<LocalId> = fresh
                .iter()
                .chain(this)
                .filter(|local| !sources.contains_key(local))
                .copied()
                .collect();
            // Copies of known locals, until nothing changes.
            loop {
                let before = known.len();
                for (local, from) in &sources {
                    if fresh.contains(local) || known.contains(local) {
                        continue;
                    }
                    if from.iter().all(|s| s.is_some_and(|s| known.contains(&s))) {
                        known.insert(*local);
                    }
                }
                if known.len() == before {
                    break;
                }
            }
            known
        })
        .collect()
}

fn remove_null_checks(program: &mut Program, non_null: &[HashSet<LocalId>]) {
    for (function, known) in program.functions.iter_mut().zip(non_null) {
        for block in &mut function.blocks {
            let mut index = 0;
            while index < block.insts.len() {
                match &block.insts[index] {
                    Inst::CheckNull { src } if known.contains(src) => {
                        block.insts.remove(index);
                        if index < block.spans.len() {
                            block.spans.remove(index);
                        }
                        continue;
                    }
                    Inst::IsNull { dst, src }
                        if known.contains(src)
                            && matches!(
                                function.locals[src.0 as usize].ty,
                                Type::Object | Type::Array(_)
                            ) =>
                    {
                        block.insts[index] = Inst::Const {
                            dst: *dst,
                            value: Const::Bool(false),
                        };
                    }
                    _ => {}
                }
                index += 1;
            }
        }
    }
}

// Bounds checks.

/// Where each local is set: (block, index) of every instruction that writes it.
fn definitions(function: &Function) -> HashMap<LocalId, Vec<(usize, usize)>> {
    let mut out: HashMap<LocalId, Vec<(usize, usize)>> = HashMap::new();
    for (b, block) in function.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            for def in operands(inst).1 {
                out.entry(def).or_default().push((b, i));
            }
        }
    }
    out
}

/// Array accesses `a[i]` in a loop body, made before anything changes `i`, right after the
/// loop's condition `i < a.length()` held. `i` starts at 0 and only grows by 1, in blocks
/// that go straight back to the condition and are reached only through the body (so `i + 1`
/// never wraps), and `a` holds one array for the whole call.
fn in_bounds(program: &Program) -> HashSet<(FuncId, BlockId, u32)> {
    let mut out = HashSet::new();
    for (f, function) in program.functions.iter().enumerate() {
        let defs = definitions(function);
        let only_def = |l: LocalId| -> Option<(usize, usize)> {
            match defs.get(&l).map(Vec::as_slice) {
                Some([at]) => Some(*at),
                _ => None,
            }
        };
        let inst_at = |(b, i): (usize, usize)| &function.blocks[b].insts[i];
        // What a temporary was copied from, and where.
        let copied = |l: LocalId| -> Option<(LocalId, (usize, usize))> {
            let at = only_def(l)?;
            match inst_at(at) {
                Inst::Copy { src, .. } => Some((*src, at)),
                _ => None,
            }
        };
        let is_int = |l: LocalId, value: i128| {
            let mut l = l;
            if let Some((src, _)) = copied(l) {
                l = src;
            }
            matches!(only_def(l).map(inst_at), Some(Inst::Const { value: Const::Int(v), .. }) if *v == value)
        };
        let writes = |l: LocalId, b: usize, from: usize, to: usize| {
            function.blocks[b].insts[from..to]
                .iter()
                .any(|inst| operands(inst).1.contains(&l))
        };
        // `a` holds one array for the whole call: a parameter never set, or set once.
        let set_once = |a: LocalId| match defs.get(&a).map(Vec::len) {
            None => function.params.contains(&a),
            Some(1) => !function.params.contains(&a),
            Some(_) => false,
        };
        let predecessors = predecessors(function);
        let dominators = dominators(function, &predecessors);
        for (h, header) in function.blocks.iter().enumerate() {
            let Terminator::Branch { cond, then, .. } = &header.terminator else {
                continue;
            };
            let body = then.0 as usize;
            if predecessors[body] != [h] || body == h {
                continue;
            }
            // `cond = lhs < len` in the header, `lhs` a copy of `i` made after its last change.
            let Some((
                at,
                Inst::Binary {
                    op: BinOp::Lt,
                    lhs,
                    rhs: len,
                    ..
                },
            )) = header
                .insts
                .iter()
                .enumerate()
                .rev()
                .find(|(_, inst)| operands(inst).1.contains(cond))
            else {
                continue;
            };
            let Some((i, (cb, ci))) = copied(*lhs) else {
                continue;
            };
            if cb != h
                || writes(i, h, ci + 1, header.insts.len())
                || writes(*cond, h, at + 1, header.insts.len())
            {
                continue;
            }
            let Some(Inst::ArrayLength { array, .. }) = only_def(*len).map(inst_at) else {
                continue;
            };
            let array = copied(*array).map_or(*array, |(src, _)| src);
            if !set_once(array) || function.local_type(i) != Type::I32 {
                continue;
            }
            // Every change to `i`: a 0, or `i + 1` in a block that goes straight back.
            let counts_up = defs[&i].iter().all(|&(b, at)| match inst_at((b, at)) {
                Inst::Copy { src, .. } if is_int(*src, 0) => true,
                Inst::Const {
                    value: Const::Int(0),
                    ..
                } => true,
                Inst::Copy { src, .. } => match only_def(*src).map(inst_at) {
                    Some(Inst::Binary {
                        op: BinOp::Add,
                        lhs,
                        rhs,
                        ..
                    }) => {
                        let from_i = copied(*lhs).is_some_and(|(src, _)| src == i) || *lhs == i;
                        from_i
                            && is_int(*rhs, 1)
                            && function.blocks[b].terminator == Terminator::Goto(BlockId(h as u32))
                            && dominators[b].contains(&body)
                    }
                    _ => false,
                },
                _ => false,
            });
            if !counts_up {
                continue;
            }
            // Accesses in the body with index `i` (or a copy made before `i` changes).
            let insts = &function.blocks[body].insts;
            for (index, inst) in insts.iter().enumerate() {
                if let Inst::ArrayGet {
                    array: a, index: x, ..
                }
                | Inst::ArraySet {
                    array: a, index: x, ..
                } = inst
                {
                    let same_array = copied(*a).map_or(*a, |(src, _)| src) == array;
                    let same_index = *x == i
                        || copied(*x).is_some_and(|(src, (b, at))| {
                            src == i && b == body && !writes(i, body, 0, at)
                        });
                    if same_array && same_index && !writes(i, body, 0, index) {
                        out.insert((FuncId(f as u32), BlockId(body as u32), index as u32));
                    }
                }
            }
        }
    }
    out
}

/// Each block's dominators: the blocks every path from the entry to it passes through.
fn dominators(function: &Function, predecessors: &[Vec<usize>]) -> Vec<HashSet<usize>> {
    let blocks = function.blocks.len();
    let all: HashSet<usize> = (0..blocks).collect();
    let mut out: Vec<HashSet<usize>> = (0..blocks)
        .map(|b| {
            if b == 0 {
                HashSet::from([0])
            } else {
                all.clone()
            }
        })
        .collect();
    loop {
        let mut changed = false;
        for b in 1..blocks {
            let mut set = predecessors[b]
                .iter()
                .map(|&p| out[p].clone())
                .reduce(|a, c| a.intersection(&c).copied().collect())
                .unwrap_or_default();
            set.insert(b);
            if set != out[b] {
                out[b] = set;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    out
}

fn successors(function: &Function, block: usize) -> Vec<usize> {
    match &function.blocks[block].terminator {
        Terminator::Goto(t) => vec![t.0 as usize],
        Terminator::Branch {
            then, otherwise, ..
        } => vec![then.0 as usize, otherwise.0 as usize],
        _ => Vec::new(),
    }
}

fn predecessors(function: &Function) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new(); function.blocks.len()];
    for b in 0..function.blocks.len() {
        for s in successors(function, b) {
            if !out[s].contains(&b) {
                out[s].push(b);
            }
        }
    }
    out
}

// Escape analysis.

/// Locals connected by copies hold the same object: one group each.
fn groups(function: &Function) -> Vec<usize> {
    let mut parent: Vec<usize> = (0..function.locals.len()).collect();
    fn find(parent: &mut [usize], x: usize) -> usize {
        let mut root = x;
        while parent[root] != root {
            root = parent[root];
        }
        let mut at = x;
        while parent[at] != root {
            let next = parent[at];
            parent[at] = root;
            at = next;
        }
        root
    }
    for block in &function.blocks {
        for inst in &block.insts {
            if let Inst::Copy { dst, src } | Inst::Unwrap { dst, src } = inst {
                let (a, b) = (
                    find(&mut parent, dst.0 as usize),
                    find(&mut parent, src.0 as usize),
                );
                parent[a] = b;
            }
        }
    }
    (0..function.locals.len())
        .map(|l| find(&mut parent, l))
        .collect()
}

/// The groups whose object may outlive the call: stored, returned, thrown, or passed where
/// it may be kept. `escapes[f][p]` says whether function `f` keeps its parameter `p`.
fn escaping(
    program: &Program,
    ancestors: &[Vec<usize>],
    function: &Function,
    group: &[usize],
    escapes: &[Vec<bool>],
) -> HashSet<usize> {
    let mut out = HashSet::new();
    let mut mark = |l: &LocalId| {
        out.insert(group[l.0 as usize]);
    };
    for block in &function.blocks {
        for inst in &block.insts {
            match inst {
                Inst::PutField { src, .. }
                | Inst::ArraySet { src, .. }
                | Inst::StoreGlobal { src, .. } => {
                    mark(src);
                }
                Inst::Struct { fields, .. } => fields.iter().for_each(&mut mark),
                Inst::SetField { src, .. } | Inst::Wrap { src, .. } => mark(src),
                Inst::Call { func, args, .. } => {
                    for (p, arg) in args.iter().enumerate() {
                        if escapes[func.0 as usize].get(p).copied().unwrap_or(true) {
                            mark(arg);
                        }
                    }
                }
                // Kept if any method the call can run keeps it.
                Inst::CallVirtual { args, .. } | Inst::CallInterface { args, .. } => {
                    let targets = call_targets(program, ancestors, inst);
                    for (p, arg) in args.iter().enumerate() {
                        let kept = match &targets {
                            Some(targets) => targets
                                .iter()
                                .any(|t| escapes[t.0 as usize].get(p).copied().unwrap_or(true)),
                            None => true,
                        };
                        if kept {
                            mark(arg);
                        }
                    }
                }
                Inst::Await { task, .. } => mark(task),
                _ => {}
            }
        }
        match &block.terminator {
            Terminator::Return(Some(value)) | Terminator::Throw(value) => mark(value),
            _ => {}
        }
    }
    out
}

fn stack_objects(program: &Program) -> HashSet<(FuncId, LocalId)> {
    let ancestors = ancestors(program);
    let groups: Vec<Vec<usize>> = program.functions.iter().map(groups).collect();
    // Which parameters each function keeps, until nothing changes. Functions without a body
    // (native, abstract) keep everything.
    let mut escapes: Vec<Vec<bool>> = program
        .functions
        .iter()
        .map(|f| vec![f.blocks.is_empty(); f.params.len()])
        .collect();
    loop {
        let mut changed = false;
        for (f, function) in program.functions.iter().enumerate() {
            if function.blocks.is_empty() {
                continue;
            }
            let out = escaping(program, &ancestors, function, &groups[f], &escapes);
            for (p, param) in function.params.iter().enumerate() {
                let keeps = out.contains(&groups[f][param.0 as usize]);
                if keeps && !escapes[f][p] {
                    escapes[f][p] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut out = HashSet::new();
    for (f, function) in program.functions.iter().enumerate() {
        if function.blocks.is_empty() {
            continue;
        }
        let group = &groups[f];
        let escaped = escaping(program, &ancestors, function, group, &escapes);
        let news: Vec<(LocalId, ClassId)> = function
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter_map(|inst| match inst {
                Inst::New { dst, class } => Some((*dst, *class)),
                _ => None,
            })
            .collect();
        if news.is_empty() {
            continue;
        }
        let around = live_around_loops(function);
        for (dst, class) in news {
            let g = group[dst.0 as usize];
            let small = program.classes[class.0 as usize].fields.len() <= MAX_STACK_FIELDS;
            // A parameter in the group: the object may be the caller's.
            let has_param = function.params.iter().any(|p| group[p.0 as usize] == g);
            // A variable of the group still holding last iteration's object.
            let carried = (0..function.locals.len()).any(|l| group[l] == g && around.contains(&l));
            if small && !escaped.contains(&g) && !has_param && !carried {
                out.insert((FuncId(f as u32), dst));
            }
        }
    }
    out
}

/// Locals live on entry to a loop header: they may hold a value from the last time around.
/// Exception handlers count as successors of every block.
fn live_around_loops(function: &Function) -> HashSet<usize> {
    let blocks = function.blocks.len();
    let handlers: Vec<usize> = function
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|inst| match inst {
            Inst::TryEnter { handler } => Some(handler.0 as usize),
            _ => None,
        })
        .collect();
    let succ: Vec<Vec<usize>> = (0..blocks)
        .map(|b| {
            let mut s = successors(function, b);
            s.extend(&handlers);
            s
        })
        .collect();
    let mut live_in: Vec<HashSet<usize>> = vec![HashSet::new(); blocks];
    loop {
        let mut changed = false;
        for b in (0..blocks).rev() {
            let mut live: HashSet<usize> = succ[b]
                .iter()
                .flat_map(|&s| live_in[s].iter().copied())
                .collect();
            for l in terminator_uses(&function.blocks[b].terminator) {
                live.insert(l.0 as usize);
            }
            for inst in function.blocks[b].insts.iter().rev() {
                let (uses, defs) = operands(inst);
                for d in defs {
                    live.remove(&(d.0 as usize));
                }
                for u in uses {
                    live.insert(u.0 as usize);
                }
            }
            if live != live_in[b] {
                live_in[b] = live;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Loop headers: targets of edges back to a block on the depth-first path.
    let mut headers = HashSet::new();
    let mut state = vec![0u8; blocks]; // 0 new, 1 on the path, 2 done
    let mut stack = vec![(0usize, 0usize)];
    if blocks > 0 {
        state[0] = 1;
    }
    while let Some(&mut (b, ref mut next)) = stack.last_mut() {
        if *next < succ[b].len() {
            let s = succ[b][*next];
            *next += 1;
            match state[s] {
                0 => {
                    state[s] = 1;
                    stack.push((s, 0));
                }
                1 => {
                    headers.insert(s);
                }
                _ => {}
            }
        } else {
            state[b] = 2;
            stack.pop();
        }
    }
    headers
        .iter()
        .flat_map(|&h| live_in[h].iter().copied())
        .collect()
}
