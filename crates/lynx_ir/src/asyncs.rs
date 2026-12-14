//! `async` functions as state machines (Specification §21.1, docs/TASKS.md T19.1).
//!
//! An `async` function is first lowered like any other, with its body returning the task's
//! value and `Inst::Await` where it awaits. [`asyncify`] then splits it in two:
//!
//! - The function itself starts the task: it creates a frame object (holding the task, the
//!   state, and the function's locals), runs the state machine until it first suspends,
//!   and returns the task. Calling an `async` function therefore starts it immediately.
//! - `resume()` of the frame's class is the state machine. Its first block dispatches on
//!   the state: 0 starts the body, `k` continues after the `k`th `await`. The whole body
//!   runs inside a `try` region whose handler fails the task.
//!
//! At an `await` of a task that has not finished, the state machine stores every local in
//! the frame, asks the task to resume it, leaves the `try` regions it is inside, and
//! returns. Resuming loads the locals back and enters the same regions again, so `try`,
//! `catch`, and `finally` work across `await`.

use lynx_diagnostics::Span;

use crate::ir::*;

/// What [`asyncify`] needs to know about one `async` function.
pub(crate) struct AsyncFn {
    pub func: FuncId,
    /// The body's value type: `Void` for `Task<void>`.
    pub value: Type,
    pub task_class: ClassId,
    pub task_new: FuncId,
    /// `complete(value)`, or `complete()` for `Task<void>`.
    pub complete: FuncId,
    pub fail: FuncId,
    /// lynx:core's `__Resumable`, which the frame implements.
    pub resumable: InterfaceId,
    pub object: ClassId,
}

/// Frame fields before the locals: the task and the state.
const TASK: u32 = 0;
const STATE: u32 = 1;

struct Builder<'a> {
    f: &'a mut Function,
}

impl Builder<'_> {
    fn local(&mut self, ty: Type) -> LocalId {
        self.f.locals.push(LocalDecl { ty, name: None });
        LocalId(self.f.locals.len() as u32 - 1)
    }

    fn block(&mut self, insts: Vec<Inst>, terminator: Terminator) -> BlockId {
        self.f.blocks.push(Block {
            insts,
            terminator,
            spans: Vec::new(),
        });
        BlockId(self.f.blocks.len() as u32 - 1)
    }
}

/// Turns a lowered `async` function into its starter and its state machine.
pub(crate) fn asyncify(program: &mut Program, info: AsyncFn) {
    let original = program.functions[info.func.0 as usize].clone();
    let frame_class = ClassId(program.classes.len() as u32);
    let resume_id = FuncId(program.functions.len() as u32);

    // Each local's frame field after the task and the state; `void` locals have none.
    let mut fields = vec![
        FieldDef {
            name: "task".to_string(),
            ty: Type::Object,
        },
        FieldDef {
            name: "state".to_string(),
            ty: Type::I32,
        },
    ];
    let mut field_of = Vec::new();
    for (index, local) in original.locals.iter().enumerate() {
        if local.ty == Type::Void {
            field_of.push(None);
        } else {
            field_of.push(Some(fields.len() as u32));
            fields.push(FieldDef {
                name: local.name.clone().unwrap_or_else(|| format!("l{index}")),
                ty: local.ty,
            });
        }
    }
    let spilled = original.locals.len();

    // The state machine: the body's locals, then the frame, its only parameter.
    let mut resume = Function {
        name: original.name.clone(),
        symbol: format!("{}__resume", original.symbol),
        params: Vec::new(),
        ret: Type::Void,
        locals: original.locals.clone(),
        blocks: original.blocks.clone(),
        native: false,
        is_abstract: false,
        span: original.span,
    };
    let mut b = Builder { f: &mut resume };
    let frame = b.local(Type::Object);
    b.f.params = vec![frame];
    let moves = |j: usize, load: bool| -> Option<Inst> {
        let field = field_of[j]?;
        let local = LocalId(j as u32);
        Some(if load {
            Inst::GetField {
                dst: local,
                object: frame,
                class: frame_class,
                field,
            }
        } else {
            Inst::PutField {
                object: frame,
                class: frame_class,
                field,
                src: local,
            }
        })
    };

    // Returning finishes the task, after leaving the body's region.
    for index in 0..b.f.blocks.len() {
        let Terminator::Return(value) = b.f.blocks[index].terminator.clone() else {
            continue;
        };
        let task = b.local(Type::Object);
        let mut args = vec![task];
        if info.value != Type::Void {
            args.extend(value);
        }
        let insts = &mut b.f.blocks[index].insts;
        insts.push(Inst::TryExit);
        insts.push(Inst::GetField {
            dst: task,
            object: frame,
            class: frame_class,
            field: TASK,
        });
        insts.push(Inst::Call {
            dst: None,
            func: info.complete,
            args,
        });
        b.f.blocks[index].terminator = Terminator::Return(None);
    }

    // Block 0 becomes the dispatch; the body's entry moves to a new block.
    let entry = BlockId(b.f.blocks.len() as u32);
    let first = b.f.blocks[0].clone();
    b.f.blocks.push(first);
    for block in &mut b.f.blocks {
        retarget(block, BlockId(0), entry);
    }
    let mut starts = regions(b.f, entry);
    let fail = fail_block(&mut b, frame, frame_class, &info);
    for handler in starts.iter_mut().flatten().flatten() {
        if handler.0 == u32::MAX {
            *handler = fail;
        }
    }

    // What each `await` must save: the locals read after it (not the frame itself).
    starts.resize(b.f.blocks.len(), None);
    let live = live_at_awaits(b.f, &starts);
    let mut saves: std::collections::HashMap<(usize, usize), Vec<usize>> = live
        .into_iter()
        .map(|(at, set)| (at, (0..spilled).filter(|&j| set.contains(j)).collect()))
        .collect();

    // Split the blocks at each `await`.
    let mut resumes: Vec<BlockId> = Vec::new();
    let mut origin: std::collections::HashMap<usize, (usize, usize)> = Default::default();
    let mut block = 1;
    while block < b.f.blocks.len() {
        let Some(mut stack) = starts.get(block).cloned().flatten() else {
            block += 1;
            continue;
        };
        let mut index = 0;
        // Where this block's instructions were before splitting, for `saves`.
        let (original_block, offset) = origin.get(&block).copied().unwrap_or((block, 0));
        while index < b.f.blocks[block].insts.len() {
            let inst = b.f.blocks[block].insts[index].clone();
            match inst {
                Inst::TryEnter { handler } => stack.push(handler),
                Inst::TryExit => {
                    stack.pop();
                }
                Inst::Await {
                    dst,
                    task,
                    is_done,
                    result,
                    then,
                } => {
                    // The rest of the block runs once the task is done.
                    let current = &mut b.f.blocks[block];
                    let rest = current.insts.split_off(index + 1);
                    current.insts.pop();
                    let rest_spans: Vec<Option<Span>> = if current.spans.len() > index {
                        current.spans.split_off(index)
                    } else {
                        Vec::new()
                    };
                    let terminator =
                        std::mem::replace(&mut current.terminator, Terminator::Unreachable);
                    let mut ready_insts = vec![Inst::Call {
                        dst,
                        func: result,
                        args: vec![task],
                    }];
                    ready_insts.extend(rest);
                    let ready = b.block(ready_insts, terminator);
                    // The await's own span goes with the result call.
                    if rest_spans.iter().any(Option::is_some) {
                        b.f.blocks[ready.0 as usize].spans = rest_spans;
                    }
                    let state = resumes.len() as i128 + 1;

                    // Suspend: save every local, wait for the task, leave the regions.
                    let constant = b.local(Type::I32);
                    let mut suspend = vec![
                        Inst::Const {
                            dst: constant,
                            value: Const::Int(state),
                        },
                        Inst::PutField {
                            object: frame,
                            class: frame_class,
                            field: STATE,
                            src: constant,
                        },
                    ];
                    let saved = saves
                        .remove(&(original_block, offset + index))
                        .expect("liveness covers every await");
                    suspend.extend(saved.iter().filter_map(|&j| moves(j, false)));
                    suspend.push(Inst::Call {
                        dst: None,
                        func: then,
                        args: vec![task, frame],
                    });
                    // The body's region (the failure handler), then the user's.
                    suspend.extend(std::iter::repeat_n(Inst::TryExit, stack.len()));
                    let suspend = b.block(suspend, Terminator::Return(None));

                    // Resume: load every local, enter the same regions again.
                    let mut again: Vec<Inst> =
                        saved.iter().filter_map(|&j| moves(j, true)).collect();
                    again.extend(stack.iter().map(|&handler| Inst::TryEnter { handler }));
                    let resumed = b.block(again, Terminator::Goto(ready));
                    resumes.push(resumed);

                    let done = b.local(Type::Bool);
                    let current = &mut b.f.blocks[block];
                    current.insts.push(Inst::Call {
                        dst: Some(done),
                        func: is_done,
                        args: vec![task],
                    });
                    current.terminator = Terminator::Branch {
                        cond: done,
                        then: ready,
                        otherwise: suspend,
                    };
                    starts.resize(b.f.blocks.len(), None);
                    starts[ready.0 as usize] = Some(stack.clone());
                    // The ready block starts with the result call, at the await's place.
                    origin.insert(ready.0 as usize, (original_block, offset + index));
                    break;
                }
                _ => {}
            }
            index += 1;
        }
        block += 1;
    }

    // State 0 starts the body, with the parameters from the frame, in the body's region.
    let mut start: Vec<Inst> = original
        .params
        .iter()
        .filter_map(|p| moves(p.0 as usize, true))
        .collect();
    start.push(Inst::TryEnter { handler: fail });
    let start = b.block(start, Terminator::Goto(entry));

    // The dispatch: a chain of tests of the state.
    let state = b.local(Type::I32);
    b.f.blocks[0] = Block {
        insts: vec![Inst::GetField {
            dst: state,
            object: frame,
            class: frame_class,
            field: STATE,
        }],
        terminator: Terminator::Unreachable,
        spans: Vec::new(),
    };
    let targets: Vec<BlockId> = std::iter::once(start).chain(resumes).collect();
    let mut current = 0usize;
    for (k, &target) in targets.iter().enumerate() {
        let (constant, equal) = (b.local(Type::I32), b.local(Type::Bool));
        b.f.blocks[current].insts.extend([
            Inst::Const {
                dst: constant,
                value: Const::Int(k as i128),
            },
            Inst::Binary {
                dst: equal,
                op: BinOp::Eq,
                lhs: state,
                rhs: constant,
                overflow: Overflow::Wrap,
            },
        ]);
        let next = b.block(Vec::new(), Terminator::Unreachable);
        b.f.blocks[current].terminator = Terminator::Branch {
            cond: equal,
            then: target,
            otherwise: next,
        };
        current = next.0 as usize;
    }

    // The frame's class, which runs `resume()` for `__Resumable`.
    let vtable = program.classes[info.object.0 as usize].vtable.clone();
    program.classes.push(ClassDef {
        name: format!("{}.frame", original.name),
        parent: Some(info.object),
        fields,
        vtable,
        itables: vec![(info.resumable, vec![Some(resume_id)])],
        is_abstract: false,
    });
    program.functions.push(resume);

    // The starter: a frame with the task and the parameters, run until it suspends.
    let starter = &mut program.functions[info.func.0 as usize];
    starter.name = format!("{}.start", original.name);
    starter.locals.truncate(original.params.len());
    starter.blocks.clear();
    let mut s = Builder { f: starter };
    let (frame, task, zero) = (
        s.local(Type::Object),
        s.local(Type::Object),
        s.local(Type::I32),
    );
    let mut insts = vec![
        Inst::New {
            dst: frame,
            class: frame_class,
        },
        Inst::New {
            dst: task,
            class: info.task_class,
        },
        Inst::Call {
            dst: None,
            func: info.task_new,
            args: vec![task],
        },
        Inst::PutField {
            object: frame,
            class: frame_class,
            field: TASK,
            src: task,
        },
        Inst::Const {
            dst: zero,
            value: Const::Int(0),
        },
        Inst::PutField {
            object: frame,
            class: frame_class,
            field: STATE,
            src: zero,
        },
    ];
    for &param in &original.params {
        if let Some(field) = field_of[param.0 as usize] {
            insts.push(Inst::PutField {
                object: frame,
                class: frame_class,
                field,
                src: param,
            });
        }
    }
    insts.push(Inst::Call {
        dst: None,
        func: resume_id,
        args: vec![frame],
    });
    s.block(insts, Terminator::Return(Some(task)));
}

/// The handler of the body's region: an exception that escapes fails the task.
fn fail_block(b: &mut Builder, frame: LocalId, frame_class: ClassId, info: &AsyncFn) -> BlockId {
    let (error, task) = (b.local(Type::Object), b.local(Type::Object));
    b.block(
        vec![
            Inst::CatchValue { dst: error },
            Inst::GetField {
                dst: task,
                object: frame,
                class: frame_class,
                field: TASK,
            },
            Inst::Call {
                dst: None,
                func: info.fail,
                args: vec![task, error],
            },
        ],
        Terminator::Return(None),
    )
}

/// Replaces jumps to `from` with jumps to `to`.
fn retarget(block: &mut Block, from: BlockId, to: BlockId) {
    let swap = |b: &mut BlockId| {
        if *b == from {
            *b = to;
        }
    };
    for inst in &mut block.insts {
        if let Inst::TryEnter { handler } = inst {
            swap(handler);
        }
    }
    match &mut block.terminator {
        Terminator::Goto(target) => swap(target),
        Terminator::Branch {
            then, otherwise, ..
        } => {
            swap(then);
            swap(otherwise);
        }
        _ => {}
    }
}

/// For each block reachable from `entry`, the `try` handlers active when it starts. The
/// body runs inside its own region, whose handler fails the task: one more region than the
/// body's own, left at every `await` and return.
fn regions(f: &Function, entry: BlockId) -> Vec<Option<Vec<BlockId>>> {
    let mut at: Vec<Option<Vec<BlockId>>> = vec![None; f.blocks.len()];
    // The body's region; its handler block does not exist yet, and any id serves to count.
    at[entry.0 as usize] = Some(vec![BlockId(u32::MAX)]);
    let entry = entry.0 as usize;
    let mut work = vec![entry];
    while let Some(block) = work.pop() {
        let mut stack = at[block].clone().expect("visited");
        let mut next = Vec::new();
        for inst in &f.blocks[block].insts {
            match inst {
                Inst::TryEnter { handler } => {
                    next.push((handler.0 as usize, stack.clone()));
                    stack.push(*handler);
                }
                Inst::TryExit => {
                    stack.pop();
                }
                _ => {}
            }
        }
        match &f.blocks[block].terminator {
            Terminator::Goto(target) => next.push((target.0 as usize, stack.clone())),
            Terminator::Branch {
                then, otherwise, ..
            } => {
                next.push((then.0 as usize, stack.clone()));
                next.push((otherwise.0 as usize, stack.clone()));
            }
            _ => {}
        }
        for (target, stack) in next {
            if at[target].is_none() {
                at[target] = Some(stack);
                work.push(target);
            }
        }
    }
    at
}

// ===== liveness ========================================================================

/// The locals an instruction reads, and the ones it sets entirely. Instructions that change
/// part of a value (a struct field, an option's flag) read it too.
fn operands(inst: &Inst) -> (Vec<LocalId>, Vec<LocalId>) {
    use Inst::*;
    let (uses, defs): (Vec<LocalId>, Vec<LocalId>) = match inst {
        Const { dst, .. }
        | LoadGlobal { dst, .. }
        | New { dst, .. }
        | CatchValue { dst }
        | StackTrace { dst } => (vec![], vec![*dst]),
        Copy { dst, src }
        | Unary { dst, src, .. }
        | Convert { dst, src }
        | ToString { dst, src }
        | Field { dst, src, .. }
        | Hash { dst, src }
        | StringChars { dst, src }
        | IsNull { dst, src }
        | Unwrap { dst, src }
        | Wrap { dst, src } => (vec![*src], vec![*dst]),
        Binary { dst, lhs, rhs, .. } | Concat { dst, lhs, rhs } => (vec![*lhs, *rhs], vec![*dst]),
        CheckedBinary {
            dst,
            overflowed,
            lhs,
            rhs,
            ..
        } => (vec![*lhs, *rhs], vec![*dst, *overflowed]),
        StrOp { dst, args, .. } => (args.clone(), vec![*dst]),
        Print { src, .. } => (src.iter().copied().collect(), vec![]),
        Call { dst, args, .. }
        | CallVirtual { dst, args, .. }
        | CallInterface { dst, args, .. } => (args.clone(), dst.iter().copied().collect()),
        Struct { dst, fields } => (fields.clone(), vec![*dst]),
        SetField { dst, src, .. } => (vec![*dst, *src], vec![]),
        GetField { dst, object, .. }
        | ObjectToString { dst, object }
        | IdentityHash { dst, object }
        | InstanceOf { dst, object, .. }
        | TypeName { dst, object } => (vec![*object], vec![*dst]),
        PutField { object, src, .. } => (vec![*object, *src], vec![]),
        CheckCast { object, .. } => (vec![*object], vec![]),
        NewArray { dst, len } => (vec![*len], vec![*dst]),
        ArrayGet { dst, array, index } => (vec![*array, *index], vec![*dst]),
        ArraySet { array, index, src } => (vec![*array, *index, *src], vec![]),
        ArrayLength { dst, array } => (vec![*array], vec![*dst]),
        // An option's `Null` only clears its flag.
        Null { dst } => (vec![*dst], vec![]),
        CheckNull { src } | StoreGlobal { src, .. } => (vec![*src], vec![]),
        TryEnter { .. } | TryExit => (vec![], vec![]),
        Await { dst, task, .. } => (vec![*task], dst.iter().copied().collect()),
    };
    (uses, defs)
}

fn terminator_uses(terminator: &Terminator) -> Vec<LocalId> {
    match terminator {
        Terminator::Branch { cond, .. } => vec![*cond],
        Terminator::Return(Some(value)) | Terminator::Throw(value) => vec![*value],
        _ => vec![],
    }
}

/// A set of locals.
#[derive(Clone, PartialEq)]
struct Set(Vec<u64>);

impl Set {
    fn new(n: usize) -> Set {
        Set(vec![0; n.div_ceil(64)])
    }
    fn insert(&mut self, l: LocalId) {
        self.0[l.0 as usize / 64] |= 1 << (l.0 % 64);
    }
    fn remove(&mut self, l: LocalId) {
        self.0[l.0 as usize / 64] &= !(1 << (l.0 % 64));
    }
    fn contains(&self, l: usize) -> bool {
        self.0[l / 64] & (1 << (l % 64)) != 0
    }
    fn union(&mut self, other: &Set) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }
}

/// For each `await` (by block and index), the locals live when it suspends: those read
/// afterwards, on any path, including the handlers an exception can reach. `starts` gives
/// the regions active at each block's start, with handlers as blocks of `f`.
fn live_at_awaits(
    f: &Function,
    starts: &[Option<Vec<BlockId>>],
) -> std::collections::HashMap<(usize, usize), Set> {
    let n = f.locals.len();
    let blocks = f.blocks.len();
    let handlers_of = |b: usize| -> Vec<usize> {
        let mut stack = starts[b].clone().unwrap_or_default();
        let mut all: Vec<usize> = stack.iter().map(|h| h.0 as usize).collect();
        for inst in &f.blocks[b].insts {
            match inst {
                Inst::TryEnter { handler } => {
                    stack.push(*handler);
                    all.push(handler.0 as usize);
                }
                Inst::TryExit => {
                    stack.pop();
                }
                _ => {}
            }
        }
        all.retain(|&h| h < blocks);
        all
    };
    let successors: Vec<Vec<usize>> = (0..blocks)
        .map(|b| {
            let mut out = match &f.blocks[b].terminator {
                Terminator::Goto(t) => vec![t.0 as usize],
                Terminator::Branch {
                    then, otherwise, ..
                } => vec![then.0 as usize, otherwise.0 as usize],
                _ => vec![],
            };
            out.extend(handlers_of(b));
            out
        })
        .collect();
    let mut live_in = vec![Set::new(n); blocks];
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..blocks).rev() {
            if starts[b].is_none() {
                continue;
            }
            let mut live = Set::new(n);
            for &s in &successors[b] {
                live.union(&live_in[s]);
            }
            for l in terminator_uses(&f.blocks[b].terminator) {
                live.insert(l);
            }
            for inst in f.blocks[b].insts.iter().rev() {
                let (uses, defs) = operands(inst);
                for d in defs {
                    live.remove(d);
                }
                for u in uses {
                    live.insert(u);
                }
            }
            if live != live_in[b] {
                live_in[b] = live;
                changed = true;
            }
        }
    }
    // The live set just before each `await`, plus what its handlers read.
    let mut out = std::collections::HashMap::new();
    for b in 0..blocks {
        if starts[b].is_none() {
            continue;
        }
        let mut live = Set::new(n);
        for &s in &successors[b] {
            live.union(&live_in[s]);
        }
        for l in terminator_uses(&f.blocks[b].terminator) {
            live.insert(l);
        }
        for (index, inst) in f.blocks[b].insts.iter().enumerate().rev() {
            let (uses, defs) = operands(inst);
            for d in defs {
                live.remove(d);
            }
            for u in uses {
                live.insert(u);
            }
            if matches!(inst, Inst::Await { .. }) {
                out.insert((b, index), live.clone());
            }
        }
    }
    out
}
