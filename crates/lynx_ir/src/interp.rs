//! IR interpreter (T4.6): the reference semantics. Every run test executes both here and
//! through the C backend, and the two must agree.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use crate::ir::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(Rc<str>),
    /// Fields in declaration order. Shared until changed, so copies are cheap.
    Struct(Rc<Vec<Value>>),
    /// A reference: copies share the object.
    Object(Rc<Object>),
    /// A reference to an array's elements.
    Array(Rc<RefCell<Vec<Value>>>),
    /// Null, for any nullable type. Options hold their value directly otherwise, so wrapping
    /// and unwrapping change nothing here.
    Null,
    Void,
}

/// shortcut: objects are reference-counted, so cycles are never freed; the interpreter is
/// for tests, and native programs use the garbage collector.
pub(crate) struct Object {
    class: ClassId,
    /// 0 until it is first asked for.
    hash: std::cell::Cell<i32>,
    fields: RefCell<Vec<Value>>,
}

impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "object of class {} #{}", self.class.0, self.hash.get())
    }
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

/// Why a program stopped early.
#[derive(Clone, Debug, PartialEq)]
enum Trap {
    Overflow,
    DivisionByZero,
    IndexOutOfBounds(String),
    /// A failed `as`: the object's class and the type it was cast to.
    Cast(String, String),
    Null,
    /// A thrown exception object, unwinding to the nearest handler.
    Exception(Value),
    StackOverflow,
    /// A sandboxed program went past a limit or asked for something it may not have.
    Denied(String),
}

impl Trap {
    /// The same text the C runtime prints (runtime/src/lynx_runtime.c).
    fn message(&self) -> String {
        match self {
            Trap::Overflow => "Uncaught OverflowException: integer overflow".to_string(),
            Trap::DivisionByZero => "Uncaught ArithmeticException: division by zero".to_string(),
            Trap::IndexOutOfBounds(message) => {
                format!("Uncaught IndexOutOfBoundsException: {message}")
            }
            Trap::Cast(class, target) => {
                format!("Uncaught CastException: {class} cannot be cast to {target}")
            }
            Trap::Null => "Uncaught NullException: the value is null".to_string(),
            Trap::Exception(_) => "Uncaught exception".to_string(),
            Trap::StackOverflow => "Fatal error: stack overflow".to_string(),
            Trap::Denied(message) => message.clone(),
        }
    }
}

/// What a sandboxed program may use in total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// IR instructions.
    pub steps: u64,
    /// Bytes of objects, arrays, and strings, counting what is no longer used too.
    pub memory: u64,
}

/// The size of an array element, or of an object's field, that `Limits::memory` counts.
const SLOT: u64 = 16;

/// Deepest call nesting before the interpreter reports a stack overflow.
const MAX_CALL_DEPTH: u32 = 20_000;

/// Runs a program with command-line arguments `args` and returns its exit code. Output
/// goes to `stdout`; uncaught errors are reported on `stderr` with exit code 1.
pub fn run(
    program: &Program,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    execute(program, args, stdout, stderr, None)
}

/// Like `run`, but the program is cut off from the machine it runs on, for annotation
/// processors (docs/AnnotationProcessors.md §5.3): no files, network, processes, clock,
/// or environment, and no more than `limits`. Its output depends only on `args`.
pub fn run_sandboxed(
    program: &Program,
    args: &[String],
    limits: Limits,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    execute(program, args, stdout, stderr, Some(limits))
}

fn execute(
    program: &Program,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    limits: Option<Limits>,
) -> i32 {
    let mut machine = Machine {
        program,
        globals: program
            .globals
            .iter()
            .map(|g| {
                g.init
                    .as_ref()
                    .map_or_else(|| default_value(program, g.ty), |c| const_value(c, g.ty))
            })
            .collect(),
        stdout,
        stderr,
        depth: 0,
        next_hash: 1,
        natives: crate::natives::Natives::default(),
        frames: Vec::new(),
        caught: None,
        limits,
        left: limits.unwrap_or(Limits {
            steps: 0,
            memory: 0,
        }),
    };
    let result: Result<i32, Trap> = (|| {
        if let Some(init) = program.init {
            machine.call(init, Vec::new())?;
        }
        let Some(entry) = &program.entry else {
            return Ok(0);
        };
        let arguments = if entry.takes_args {
            let values = args
                .iter()
                .map(|a| Value::Str(Rc::from(a.as_str())))
                .collect();
            vec![Value::Array(Rc::new(RefCell::new(values)))]
        } else {
            Vec::new()
        };
        let value = machine.call(entry.func, arguments)?;
        Ok(match value {
            Value::Int(code) if entry.returns_exit_code => code as i32,
            _ => 0,
        })
    })();
    let code = match result {
        Ok(code) => code,
        Err(Trap::Exception(exception)) => {
            // `__reportUncaught` in lynx:core prints it (Specification §5.2).
            let _ = machine.stdout.flush();
            if let Some(report) = program.uncaught {
                let _ = machine.call(report, vec![exception]);
            }
            1
        }
        Err(trap) => {
            let _ = machine.stdout.flush();
            let _ = writeln!(machine.stderr, "{}", trap.message());
            1
        }
    };
    let _ = machine.stdout.flush();
    code
}

struct Machine<'a> {
    program: &'a Program,
    globals: Vec<Value>,
    stdout: &'a mut dyn Write,
    stderr: &'a mut dyn Write,
    depth: u32,
    /// The running functions, for stack traces.
    frames: Vec<FuncId>,
    /// The exception a handler block is about to receive.
    caught: Option<Value>,
    /// The next identity hash, given to an object when it is first asked for, like the C
    /// runtime does.
    next_hash: i32,
    /// Open files and the status of the runtime functions.
    natives: crate::natives::Natives,
    /// Set for a sandboxed program, with what is left of each limit.
    limits: Option<Limits>,
    left: Limits,
}

fn default_value(program: &Program, ty: Type) -> Value {
    match ty {
        Type::Struct(id) => Value::Struct(Rc::new(
            program.structs[id.0 as usize]
                .fields
                .iter()
                .map(|f| default_value(program, f.ty))
                .collect(),
        )),
        Type::Void => Value::Void,
        Type::Object | Type::Array(_) | Type::Option(_) => Value::Null,
        Type::Bool => Value::Bool(false),
        Type::F32 | Type::F64 => Value::Float(0.0),
        Type::Char => Value::Char('\0'),
        Type::Str => Value::Str(Rc::from("")),
        _ => Value::Int(0),
    }
}

fn const_value(value: &Const, ty: Type) -> Value {
    match value {
        Const::Int(v) => Value::Int(*v),
        Const::Float(v) if ty == Type::F32 => Value::Float(f64::from(*v as f32)),
        Const::Float(v) => Value::Float(*v),
        Const::Bool(v) => Value::Bool(*v),
        Const::Char(c) => Value::Char(*c),
        Const::Str(s) => Value::Str(Rc::from(s.as_str())),
    }
}

/// Keeps the low `bits` bits of `value`, as a signed or unsigned number.
/// `hashCode()` of a value that is not an object; the C runtime computes the same
/// (`lynx_hash_*` in lynx.h).
fn value_hash(value: Value, ty: Type) -> i32 {
    let fold = |bits: u64| (bits ^ (bits >> 32)) as u32 as i32;
    match value {
        Value::Int(v) => fold(v as u64),
        Value::Bool(b) => i32::from(b),
        Value::Char(c) => c as i32,
        Value::Float(x) => {
            // `f32` values are exact as `f64`, so both hash the same way.
            let x = if ty == Type::F32 {
                f64::from(x as f32)
            } else {
                x
            };
            let bits = if x == 0.0 {
                0
            } else if x.is_nan() {
                0x7ff8_0000_0000_0000
            } else {
                x.to_bits()
            };
            fold(bits)
        }
        Value::Str(text) => {
            let mut hash: u32 = 0x811c_9dc5;
            for byte in text.bytes() {
                hash ^= u32::from(byte);
                hash = hash.wrapping_mul(0x0100_0193);
            }
            hash as i32
        }
        other => unreachable!("validated: hash of {other:?}"),
    }
}

fn wrap(value: i128, bits: u32, signed: bool) -> i128 {
    let mask = if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    };
    let low = (value as u128) & mask;
    if signed && bits < 128 && low >> (bits - 1) == 1 {
        (low | !mask) as i128
    } else {
        low as i128
    }
}

fn fits(value: i128, bits: u32, signed: bool) -> bool {
    wrap(value, bits, signed) == value
}

impl Machine<'_> {
    /// Counts one instruction of a sandboxed program.
    fn step(&mut self) -> Result<(), Trap> {
        let Some(limits) = self.limits else {
            return Ok(());
        };
        if self.left.steps == 0 {
            return Err(self.denied(&format!("it ran more than {} instructions", limits.steps)));
        }
        self.left.steps -= 1;
        Ok(())
    }

    /// Counts memory a sandboxed program is about to use.
    fn allocate(&mut self, bytes: u64) -> Result<(), Trap> {
        let Some(limits) = self.limits else {
            return Ok(());
        };
        if self.left.memory < bytes {
            return Err(self.denied(&format!("it used more than {} bytes", limits.memory)));
        }
        self.left.memory -= bytes;
        Ok(())
    }

    /// Stops the program for good: a sandboxed program cannot catch this.
    fn denied(&self, why: &str) -> Trap {
        Trap::Denied(format!("{why}{}", self.stack_trace()))
    }

    fn identity_hash(&mut self, object: &Object) -> i32 {
        if object.hash.get() == 0 {
            object.hash.set(self.next_hash);
            self.next_hash = self.next_hash.wrapping_add(1);
        }
        object.hash.get()
    }

    /// Whether objects of `class` are a `test`: the class or a subclass of it, or a class
    /// implementing the interface.
    fn instance_of(&self, class: ClassId, test: TypeTest) -> bool {
        match test {
            TypeTest::Interface(interface) => self.program.classes[class.0 as usize]
                .itables
                .iter()
                .any(|(i, _)| *i == interface),
            TypeTest::Class(target) => {
                let mut current = Some(class);
                while let Some(c) = current {
                    if c == target {
                        return true;
                    }
                    current = self.program.classes[c.0 as usize].parent;
                }
                false
            }
        }
    }

    fn call(&mut self, func: FuncId, args: Vec<Value>) -> Result<Value, Trap> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(Trap::StackOverflow);
        }
        let f = &self.program.functions[func.0 as usize];
        if f.native {
            if self.limits.is_some() && !crate::natives::sandboxed(&f.symbol) {
                return Err(self.denied(
                    "it tried to use files, the network, another process, the clock, or the environment",
                ));
            }
            // The interpreter has one thread: a new thread runs to the end at once
            // (lynx:threading), so programs whose output does not depend on timing agree.
            if f.symbol == "lynx_thread_start"
                && let Some(run) = self.program.run_thread
            {
                self.call(run, args)?;
                return Ok(Value::Null);
            }
            if f.symbol == "lynx_process_run" {
                // What the program printed comes before what the child prints.
                let _ = self.stdout.flush();
                let _ = self.stderr.flush();
            }
            let result = self.natives.call(&f.symbol, &args);
            if let Value::Str(text) = &result {
                self.allocate(text.len() as u64)?;
            }
            return Ok(result);
        }
        self.depth += 1;
        self.frames.push(func);
        let result = self.execute(func, args);
        self.frames.pop();
        self.depth -= 1;
        result
    }

    /// The exception for a trap: thrown exceptions as they are, runtime errors through
    /// `__raise` (Specification §20.2). Fatal errors stay traps (§20.4).
    fn exception_for(&mut self, trap: Trap) -> Result<Value, Trap> {
        let (kind, message) = match trap {
            Trap::Exception(value) => return Ok(value),
            Trap::StackOverflow | Trap::Denied(_) => return Err(trap),
            Trap::DivisionByZero => (0, "division by zero".to_string()),
            Trap::Overflow => (1, "integer overflow".to_string()),
            Trap::IndexOutOfBounds(ref message) => (2, message.clone()),
            Trap::Null => (3, "the value is null".to_string()),
            Trap::Cast(ref class, ref target) => (4, format!("{class} cannot be cast to {target}")),
        };
        let Some(raise) = self.program.raise else {
            return Err(trap);
        };
        match self.call(raise, vec![Value::Int(kind), Value::Str(Rc::from(message))]) {
            Err(Trap::Exception(value)) => Ok(value),
            Err(other) => Err(other),
            Ok(_) => unreachable!("`__raise` always throws"),
        }
    }

    /// `\n    at name` for each running function, innermost first, without the exception
    /// constructors and `__raise` that are creating the trace.
    fn stack_trace(&self) -> String {
        if !self.program.traces {
            return String::new();
        }
        let names: Vec<&str> = self
            .frames
            .iter()
            .rev()
            .map(|f| self.program.functions[f.0 as usize].name.as_str())
            .skip_while(|name| name.ends_with(".new") || *name == "__raise")
            .collect();
        names
            .iter()
            .map(|name| format!("\n    at {name}"))
            .collect()
    }

    fn execute(&mut self, func: FuncId, args: Vec<Value>) -> Result<Value, Trap> {
        let f = &self.program.functions[func.0 as usize];
        assert!(
            !f.native,
            "native function `{}` cannot be interpreted",
            f.name
        );
        let mut locals: Vec<Value> = f
            .locals
            .iter()
            .map(|l| default_value(self.program, l.ty))
            .collect();
        for (&param, arg) in f.params.iter().zip(args) {
            locals[param.0 as usize] = arg;
        }
        let mut block = 0usize;
        // The handlers of this call's open `try` regions, innermost last.
        let mut handlers: Vec<BlockId> = Vec::new();
        loop {
            let current = &f.blocks[block];
            let mut thrown = None;
            // Also for a block without instructions, so that no loop is free.
            self.step()?;
            for inst in &current.insts {
                self.step()?;
                let outcome = match inst {
                    Inst::TryEnter { handler } => {
                        handlers.push(*handler);
                        Ok(())
                    }
                    Inst::TryExit => {
                        handlers.pop().expect("a `try` region to leave");
                        Ok(())
                    }
                    Inst::CatchValue { dst } => {
                        locals[dst.0 as usize] = self.caught.take().expect("a caught exception");
                        Ok(())
                    }
                    _ => self.inst(f, &mut locals, inst),
                };
                if let Err(trap) = outcome {
                    thrown = Some(self.exception_for(trap)?);
                    break;
                }
            }
            let exception = match (thrown, &current.terminator) {
                (Some(exception), _) => exception,
                (None, Terminator::Throw(value)) => locals[value.0 as usize].clone(),
                (None, Terminator::Goto(target)) => {
                    block = target.0 as usize;
                    continue;
                }
                (
                    None,
                    Terminator::Branch {
                        cond,
                        then,
                        otherwise,
                    },
                ) => {
                    let Value::Bool(c) = locals[cond.0 as usize] else {
                        unreachable!("validated: branch on bool")
                    };
                    block = if c { then.0 } else { otherwise.0 } as usize;
                    continue;
                }
                (None, Terminator::Return(value)) => {
                    assert!(
                        handlers.is_empty(),
                        "`{}` returned inside a `try` region",
                        f.name
                    );
                    return Ok(value.map_or(Value::Void, |v| locals[v.0 as usize].clone()));
                }
                (None, Terminator::Unreachable) => {
                    unreachable!("reached an unreachable block in `{}`", f.name)
                }
            };
            // To the innermost handler of this call, or out to the caller.
            match handlers.pop() {
                Some(handler) => {
                    self.caught = Some(exception);
                    block = handler.0 as usize;
                }
                None => return Err(Trap::Exception(exception)),
            }
        }
    }

    fn inst(&mut self, f: &Function, locals: &mut [Value], inst: &Inst) -> Result<(), Trap> {
        let get = |locals: &[Value], id: LocalId| locals[id.0 as usize].clone();
        match inst {
            Inst::Const { dst, value } => {
                locals[dst.0 as usize] = const_value(value, f.local_type(*dst))
            }
            Inst::Copy { dst, src } => locals[dst.0 as usize] = get(locals, *src),
            Inst::Unary {
                dst,
                op,
                src,
                overflow,
            } => {
                let ty = f.local_type(*src);
                let result = unary(*op, get(locals, *src), ty, *overflow)?;
                locals[dst.0 as usize] = result;
            }
            Inst::Binary {
                dst,
                op,
                lhs,
                rhs,
                overflow,
            } => {
                let ty = f.local_type(*lhs);
                let result = binary(*op, get(locals, *lhs), get(locals, *rhs), ty, *overflow)?;
                locals[dst.0 as usize] = result;
            }
            Inst::Convert { dst, src } => {
                let result = convert(get(locals, *src), f.local_type(*src), f.local_type(*dst));
                locals[dst.0 as usize] = result;
            }
            Inst::ToString { dst, src } => {
                let text = to_string(&get(locals, *src), f.local_type(*src));
                self.allocate(text.len() as u64)?;
                locals[dst.0 as usize] = Value::Str(Rc::from(text));
            }
            Inst::Concat { dst, lhs, rhs } => {
                let (Value::Str(a), Value::Str(b)) = (get(locals, *lhs), get(locals, *rhs)) else {
                    unreachable!("validated: concat of strings")
                };
                self.allocate((a.len() + b.len()) as u64)?;
                locals[dst.0 as usize] = Value::Str(Rc::from(format!("{a}{b}")));
            }
            Inst::StrOp { dst, op, args } => {
                let result = string_op(
                    *op,
                    &args.iter().map(|&a| get(locals, a)).collect::<Vec<_>>(),
                )?;
                if let Value::Str(text) = &result {
                    self.allocate(text.len() as u64)?;
                }
                locals[dst.0 as usize] = result;
            }
            Inst::Print {
                src,
                newline,
                error,
            } => {
                if let Some(src) = src
                    && let Value::Str(text) = &locals[src.0 as usize]
                {
                    self.allocate(text.len() as u64 + 1)?;
                }
                if *error {
                    // Standard output first, so the two streams appear in order.
                    let _ = self.stdout.flush();
                }
                let out: &mut dyn Write = if *error {
                    &mut *self.stderr
                } else {
                    &mut *self.stdout
                };
                if let Some(src) = src {
                    let Value::Str(text) = get(locals, *src) else {
                        unreachable!("validated: print of a string")
                    };
                    let _ = out.write_all(text.as_bytes());
                }
                if *newline {
                    let _ = out.write_all(b"\n");
                }
            }
            Inst::TypeName { dst, object } => {
                let class = expect_object(&locals[object.0 as usize]).class;
                let name = &self.program.classes[class.0 as usize].name;
                locals[dst.0 as usize] = Value::Str(Rc::from(name.as_str()));
            }
            Inst::StackTrace { dst } => {
                locals[dst.0 as usize] = Value::Str(Rc::from(self.stack_trace()));
            }
            Inst::TryEnter { .. } | Inst::TryExit | Inst::CatchValue { .. } => {
                unreachable!("handled by `execute`")
            }
            Inst::Call { dst, func, args } => {
                let args = args.iter().map(|&a| get(locals, a)).collect();
                let result = self.call(*func, args)?;
                if let Some(dst) = dst {
                    locals[dst.0 as usize] = result;
                }
            }
            Inst::LoadGlobal { dst, global } => {
                locals[dst.0 as usize] = self.globals[global.0 as usize].clone()
            }
            Inst::StoreGlobal { global, src } => {
                self.globals[global.0 as usize] = get(locals, *src)
            }
            Inst::Await { .. } => unreachable!("validated: the async lowering removes `await`"),
            Inst::Struct { dst, fields } => {
                self.allocate(SLOT * fields.len() as u64)?;
                let values = fields.iter().map(|&f| get(locals, f)).collect();
                locals[dst.0 as usize] = Value::Struct(Rc::new(values));
            }
            Inst::Field { dst, src, field } => {
                let Value::Struct(fields) = &locals[src.0 as usize] else {
                    unreachable!("validated: field of a struct")
                };
                locals[dst.0 as usize] = fields[*field as usize].clone();
            }
            Inst::SetField { dst, field, src } => {
                let value = get(locals, *src);
                let Value::Struct(fields) = &mut locals[dst.0 as usize] else {
                    unreachable!("validated: field of a struct")
                };
                // Copies made earlier keep the old value: structs are values.
                Rc::make_mut(fields)[*field as usize] = value;
            }
            Inst::New { dst, class } => {
                let size = self.program.classes[class.0 as usize].fields.len() as u64;
                self.allocate(SLOT * (size + 1))?;
                let fields = self.program.classes[class.0 as usize]
                    .fields
                    .iter()
                    .map(|f| default_value(self.program, f.ty))
                    .collect();
                locals[dst.0 as usize] = Value::Object(Rc::new(Object {
                    class: *class,
                    hash: std::cell::Cell::new(0),
                    fields: RefCell::new(fields),
                }));
            }
            Inst::GetField {
                dst, object, field, ..
            } => {
                let object = expect_object(&locals[object.0 as usize]);
                let value = object.fields.borrow()[*field as usize].clone();
                locals[dst.0 as usize] = value;
            }
            Inst::PutField {
                object, field, src, ..
            } => {
                let value = get(locals, *src);
                expect_object(&locals[object.0 as usize])
                    .fields
                    .borrow_mut()[*field as usize] = value;
            }
            Inst::CallVirtual {
                dst, slot, args, ..
            } => {
                let class = expect_object(&locals[args[0].0 as usize]).class;
                let func = self.program.classes[class.0 as usize].vtable[*slot as usize]
                    .expect("validated: objects of abstract classes are never created");
                let args = args.iter().map(|&a| get(locals, a)).collect();
                let result = self.call(func, args)?;
                if let Some(dst) = dst {
                    locals[dst.0 as usize] = result;
                }
            }
            Inst::CallInterface {
                dst,
                interface,
                slot,
                args,
            } => {
                let class = expect_object(&locals[args[0].0 as usize]).class;
                let (_, slots) = self.program.classes[class.0 as usize]
                    .itables
                    .iter()
                    .find(|(i, _)| i == interface)
                    .expect("validated: the object's class implements the interface");
                let func =
                    slots[*slot as usize].expect("objects of abstract classes are never created");
                let args = args.iter().map(|&a| get(locals, a)).collect();
                let result = self.call(func, args)?;
                if let Some(dst) = dst {
                    locals[dst.0 as usize] = result;
                }
            }
            Inst::ObjectToString { dst, object } => {
                let object = expect_object(&locals[object.0 as usize]).clone();
                let hash = self.identity_hash(&object);
                let name = &self.program.classes[object.class.0 as usize].name;
                let text = format!("{name}@{:x}", hash as u32);
                locals[dst.0 as usize] = Value::Str(Rc::from(text));
            }
            Inst::IdentityHash { dst, object } => {
                let object = expect_object(&locals[object.0 as usize]).clone();
                let hash = self.identity_hash(&object);
                locals[dst.0 as usize] = Value::Int(i128::from(hash));
            }
            Inst::Hash { dst, src } => {
                let hash = value_hash(get(locals, *src), f.local_type(*src));
                locals[dst.0 as usize] = Value::Int(i128::from(hash));
            }
            Inst::StringChars { dst, src } => {
                let Value::Str(text) = get(locals, *src) else {
                    unreachable!("validated: a string")
                };
                self.allocate(SLOT * text.len() as u64)?;
                let chars = text.chars().map(Value::Char).collect();
                locals[dst.0 as usize] = Value::Array(Rc::new(RefCell::new(chars)));
            }
            Inst::CheckedBinary {
                dst,
                overflowed,
                op,
                lhs,
                rhs,
            } => {
                let (Value::Int(a), Value::Int(b)) = (get(locals, *lhs), get(locals, *rhs)) else {
                    unreachable!("validated: integers")
                };
                let (bits, signed) = f.local_type(*lhs).int().expect("validated: integers");
                let exact = match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    _ => a.checked_mul(b),
                };
                // A product too large even for 128 bits overflowed any Lynx type.
                let (value, fit) = match exact {
                    Some(exact) => (wrap(exact, bits, signed), fits(exact, bits, signed)),
                    None => (wrap(a.wrapping_mul(b), bits, signed), false),
                };
                locals[dst.0 as usize] = Value::Int(value);
                locals[overflowed.0 as usize] = Value::Bool(!fit);
            }
            Inst::NewArray { dst, len, .. } => {
                let Value::Int(len) = get(locals, *len) else {
                    unreachable!("validated: integer length")
                };
                if len < 0 {
                    return Err(Trap::IndexOutOfBounds(format!(
                        "array length {len} is negative"
                    )));
                }
                let Type::Array(id) = f.local_type(*dst) else {
                    unreachable!("validated: array")
                };
                self.allocate((len as u64).saturating_mul(SLOT))?;
                let element = default_value(self.program, self.program.element(id));
                locals[dst.0 as usize] =
                    Value::Array(Rc::new(RefCell::new(vec![element; len as usize])));
            }
            Inst::ArrayGet { dst, array, index } => {
                let elements = expect_array(&locals[array.0 as usize]).clone();
                let i = checked_index(&elements.borrow(), get(locals, *index))?;
                locals[dst.0 as usize] = elements.borrow()[i].clone();
            }
            Inst::ArraySet { array, index, src } => {
                let value = get(locals, *src);
                let elements = expect_array(&locals[array.0 as usize]).clone();
                let i = checked_index(&elements.borrow(), get(locals, *index))?;
                elements.borrow_mut()[i] = value;
            }
            Inst::ArrayLength { dst, array } => {
                let len = expect_array(&locals[array.0 as usize]).borrow().len();
                locals[dst.0 as usize] = Value::Int(len as i128);
            }
            Inst::ArrayCopy {
                args: [from, start, to, at, count],
            } => {
                let from = expect_array(&locals[from.0 as usize]).clone();
                let to = expect_array(&locals[to.0 as usize]).clone();
                let number = |local: LocalId| match &locals[local.0 as usize] {
                    Value::Int(value) => *value,
                    other => unreachable!("validated: an integer, found {other:?}"),
                };
                let (start, at, count) = (number(*start), number(*at), number(*count));
                copy_range(start, count, from.borrow().len())?;
                copy_range(at, count, to.borrow().len())?;
                let range = start as usize..(start + count) as usize;
                let values = from.borrow()[range].to_vec();
                to.borrow_mut()[at as usize..(at + count) as usize].clone_from_slice(&values);
            }
            Inst::InstanceOf { dst, object, test } => {
                // Null is an instance of nothing.
                let result = match &locals[object.0 as usize] {
                    Value::Null => false,
                    value => self.instance_of(expect_object(value).class, *test),
                };
                locals[dst.0 as usize] = Value::Bool(result);
            }
            Inst::Null { dst } => locals[dst.0 as usize] = Value::Null,
            Inst::IsNull { dst, src } => {
                locals[dst.0 as usize] = Value::Bool(locals[src.0 as usize] == Value::Null)
            }
            Inst::Wrap { dst, src } | Inst::Unwrap { dst, src } => {
                locals[dst.0 as usize] = get(locals, *src)
            }
            Inst::CheckNull { src } => {
                if locals[src.0 as usize] == Value::Null {
                    return Err(Trap::Null);
                }
            }
            Inst::CheckCast { object, test } => {
                let class = expect_object(&locals[object.0 as usize]).class;
                if !self.instance_of(class, *test) {
                    let target = match test {
                        TypeTest::Class(c) => &self.program.classes[c.0 as usize].name,
                        TypeTest::Interface(i) => &self.program.interfaces[i.0 as usize].name,
                    };
                    let class = &self.program.classes[class.0 as usize].name;
                    return Err(Trap::Cast(class.clone(), target.clone()));
                }
            }
        }
        Ok(())
    }
}

fn expect_array(value: &Value) -> &Rc<RefCell<Vec<Value>>> {
    match value {
        Value::Array(elements) => elements,
        other => unreachable!("validated: an array, found {other:?}"),
    }
}

/// The same message as the C runtime's `lynx_index_out_of_bounds`.
fn checked_index(elements: &[Value], index: Value) -> Result<usize, Trap> {
    let Value::Int(index) = index else {
        unreachable!("validated: integer index")
    };
    if index < 0 || index >= elements.len() as i128 {
        return Err(Trap::IndexOutOfBounds(format!(
            "index {index} is out of range for an array of length {}",
            elements.len()
        )));
    }
    Ok(index as usize)
}

/// The same message as the C runtime's `lynx_array_copy`.
fn copy_range(start: i128, count: i128, len: usize) -> Result<(), Trap> {
    if start < 0 || count < 0 || start + count > len as i128 {
        return Err(Trap::IndexOutOfBounds(format!(
            "cannot copy {count} elements at index {start} of an array of length {len}"
        )));
    }
    Ok(())
}

fn expect_object(value: &Value) -> &Rc<Object> {
    match value {
        Value::Object(object) => object,
        other => unreachable!("validated: an object, found {other:?}"),
    }
}

/// ASCII whitespace, the characters `trim()` removes (Specification §4.3).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0B}' | '\u{0C}')
}

fn string_op(op: StrOp, args: &[Value]) -> Result<Value, Trap> {
    let text = |i: usize| match &args[i] {
        Value::Str(s) => s.clone(),
        other => unreachable!("validated: string argument, found {other:?}"),
    };
    let int = |i: usize| match &args[i] {
        Value::Int(v) => *v,
        other => unreachable!("validated: integer argument, found {other:?}"),
    };
    let s = text(0);
    let str_value = |s: &str| Value::Str(Rc::from(s));
    Ok(match op {
        StrOp::Length => Value::Int(s.len() as i128),
        StrOp::IsEmpty => Value::Bool(s.is_empty()),
        StrOp::Trim => str_value(s.trim_matches(is_space)),
        StrOp::ToUpperCase => str_value(&s.to_ascii_uppercase()),
        StrOp::ToLowerCase => str_value(&s.to_ascii_lowercase()),
        StrOp::Contains => Value::Bool(s.contains(&*text(1))),
        StrOp::StartsWith => Value::Bool(s.starts_with(&*text(1))),
        StrOp::EndsWith => Value::Bool(s.ends_with(&*text(1))),
        StrOp::IndexOf => Value::Int(s.find(&*text(1)).map_or(-1, |i| i as i128)),
        StrOp::CompareTo => Value::Int(match s.as_bytes().cmp(text(1).as_bytes()) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }),
        StrOp::Substring => {
            let (start, end) = (int(1), int(2));
            if start < 0 || end > s.len() as i128 || start > end {
                return Err(Trap::IndexOutOfBounds(format!(
                    "substring({start}, {end}) is out of range for a string of length {}",
                    s.len()
                )));
            }
            let (start, end) = (start as usize, end as usize);
            if !s.is_char_boundary(start) || !s.is_char_boundary(end) {
                return Err(Trap::IndexOutOfBounds(format!(
                    "substring({start}, {end}) does not start and end at character boundaries"
                )));
            }
            str_value(&s[start..end])
        }
    })
}

/// Rounds a float result to the precision of its type.
fn float(value: f64, ty: Type) -> Value {
    Value::Float(if ty == Type::F32 {
        f64::from(value as f32)
    } else {
        value
    })
}

fn unary(op: UnOp, value: Value, ty: Type, overflow: Overflow) -> Result<Value, Trap> {
    Ok(match (op, value) {
        (UnOp::Neg, Value::Int(v)) => {
            let (bits, signed) = ty.int().expect("integer type");
            let result = -v;
            if overflow == Overflow::Trap && !fits(result, bits, signed) {
                return Err(Trap::Overflow);
            }
            Value::Int(wrap(result, bits, signed))
        }
        (UnOp::Neg, Value::Float(v)) => float(-v, ty),
        (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
        (UnOp::BitNot, Value::Int(v)) => {
            let (bits, signed) = ty.int().expect("integer type");
            Value::Int(wrap(!v, bits, signed))
        }
        (op, value) => unreachable!("validated: {op:?} on {value:?}"),
    })
}

fn binary(
    op: BinOp,
    left: Value,
    right: Value,
    ty: Type,
    overflow: Overflow,
) -> Result<Value, Trap> {
    use BinOp as B;
    Ok(match (left, right) {
        // Enum ordinals only compare for equality.
        (Value::Int(a), Value::Int(b)) if matches!(ty, Type::Enum(_)) => Value::Bool(match op {
            B::Eq => a == b,
            B::Ne => a != b,
            _ => unreachable!("validated: {op:?} on enums"),
        }),
        (Value::Int(a), Value::Int(b)) => {
            let (bits, signed) = ty.int().expect("integer operands");
            let checked = |result: Option<i128>| -> Result<Value, Trap> {
                match result {
                    Some(r) if fits(r, bits, signed) => Ok(Value::Int(r)),
                    _ if overflow == Overflow::Trap => Err(Trap::Overflow),
                    // Wrapping: compute modulo 2^128 and keep the low bits.
                    _ => Ok(Value::Int(wrap(wrapping(op, a, b), bits, signed))),
                }
            };
            match op {
                B::Add => checked(a.checked_add(b))?,
                B::Sub => checked(a.checked_sub(b))?,
                B::Mul => checked(a.checked_mul(b))?,
                B::Div | B::Rem if b == 0 => return Err(Trap::DivisionByZero),
                // MIN / -1 overflows; MIN % -1 is 0 (Java and C# agree).
                B::Div => checked(a.checked_div(b))?,
                B::Rem => Value::Int(a % b),
                B::BitAnd => Value::Int(wrap(a & b, bits, signed)),
                B::BitOr => Value::Int(wrap(a | b, bits, signed)),
                B::BitXor => Value::Int(wrap(a ^ b, bits, signed)),
                B::Shl => {
                    let count = (b as u128 as u32) & (bits - 1);
                    Value::Int(wrap(((a as u128) << count) as i128, bits, signed))
                }
                B::Shr => {
                    let count = (b as u128 as u32) & (bits - 1);
                    Value::Int(a >> count) // arithmetic for signed; unsigned values are non-negative
                }
                B::Eq => Value::Bool(a == b),
                B::Ne => Value::Bool(a != b),
                B::Lt => Value::Bool(a < b),
                B::Le => Value::Bool(a <= b),
                B::Gt => Value::Bool(a > b),
                B::Ge => Value::Bool(a >= b),
            }
        }
        (Value::Float(a), Value::Float(b)) => match op {
            B::Add => float(a + b, ty),
            B::Sub => float(a - b, ty),
            B::Mul => float(a * b, ty),
            B::Div => float(a / b, ty),
            B::Rem => float(a % b, ty), // fmod semantics, like C
            B::Eq => Value::Bool(a == b),
            B::Ne => Value::Bool(a != b),
            B::Lt => Value::Bool(a < b),
            B::Le => Value::Bool(a <= b),
            B::Gt => Value::Bool(a > b),
            B::Ge => Value::Bool(a >= b),
            _ => unreachable!("validated: {op:?} on floats"),
        },
        (Value::Bool(a), Value::Bool(b)) => Value::Bool(match op {
            B::BitAnd => a & b,
            B::BitOr => a | b,
            B::BitXor | B::Ne => a != b,
            B::Eq => a == b,
            _ => unreachable!("validated: {op:?} on booleans"),
        }),
        (Value::Char(a), Value::Char(b)) => Value::Bool(match op {
            B::Eq => a == b,
            B::Ne => a != b,
            B::Lt => a < b,
            B::Le => a <= b,
            B::Gt => a > b,
            B::Ge => a >= b,
            _ => unreachable!("validated: {op:?} on characters"),
        }),
        // A nullable object or array compared with null (options never reach `binary`).
        (Value::Null, other) | (other, Value::Null) => Value::Bool(match op {
            B::Eq => other == Value::Null,
            B::Ne => other != Value::Null,
            _ => unreachable!("validated: {op:?} on null"),
        }),
        (Value::Array(a), Value::Array(b)) => Value::Bool(match op {
            B::Eq => Rc::ptr_eq(&a, &b),
            B::Ne => !Rc::ptr_eq(&a, &b),
            _ => unreachable!("validated: {op:?} on arrays"),
        }),
        (Value::Object(a), Value::Object(b)) => Value::Bool(match op {
            B::Eq => Rc::ptr_eq(&a, &b),
            B::Ne => !Rc::ptr_eq(&a, &b),
            _ => unreachable!("validated: {op:?} on objects"),
        }),
        (Value::Str(a), Value::Str(b)) => Value::Bool(match op {
            B::Eq => a == b,
            B::Ne => a != b,
            _ => unreachable!("validated: {op:?} on strings"),
        }),
        (a, b) => unreachable!("validated: {op:?} on {a:?} and {b:?}"),
    })
}

/// Two's-complement result of an arithmetic operation, modulo 2^128.
fn wrapping(op: BinOp, a: i128, b: i128) -> i128 {
    match op {
        BinOp::Add => a.wrapping_add(b),
        BinOp::Sub => a.wrapping_sub(b),
        BinOp::Mul => a.wrapping_mul(b),
        BinOp::Div => a.wrapping_div(b),
        _ => unreachable!("only arithmetic can overflow"),
    }
}

/// Specification §4.2: integers wrap to the target's width, floats truncate toward zero and
/// saturate (NaN becomes 0), and invalid code points become U+FFFD.
fn convert(value: Value, from: Type, to: Type) -> Value {
    match (value, to) {
        (Value::Int(v), to) if to.is_int() => {
            let (bits, signed) = to.int().expect("integer");
            Value::Int(wrap(v, bits, signed))
        }
        (Value::Int(v), to) if to.is_float() => float(v as f64, to),
        (Value::Int(v), Type::Char) => Value::Char(
            u32::try_from(v)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or('\u{FFFD}'),
        ),
        (Value::Float(v), to) if to.is_float() => float(v, to),
        (Value::Float(v), to) if to.is_int() => {
            let (bits, signed) = to.int().expect("integer");
            let (min, max) = if signed {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            // `as i128` truncates toward zero, saturates, and maps NaN to 0.
            Value::Int((v as i128).clamp(min, max))
        }
        (Value::Char(c), to) if to.is_int() => {
            let (bits, signed) = to.int().expect("integer");
            Value::Int(wrap(c as i128, bits, signed))
        }
        (value, to) => unreachable!(
            "validated: convert {value:?} from {} to {}",
            from.name(),
            to.name()
        ),
    }
}

fn to_string(value: &Value, ty: Type) -> String {
    match value {
        Value::Int(v) => v.to_string(),
        Value::Float(v) => format_float(*v, ty == Type::F32),
        Value::Bool(b) => b.to_string(),
        Value::Char(c) => c.to_string(),
        Value::Str(s) => s.to_string(),
        Value::Struct(_) | Value::Object(_) | Value::Array(_) | Value::Null => {
            unreachable!("validated: structs and objects use toString functions")
        }
        Value::Void => "void".to_string(),
    }
}

/// The text of a floating-point number (Specification §4.3): the shortest digits that read
/// back as the same value, as plain decimal for 1e-7 <= |value| < 1e21 and in scientific
/// notation otherwise, with `.0` on whole numbers and `NaN`/`Infinity` spelled out.
///
/// Rust's `{:e}` produces the shortest digits; the C runtime computes the same digits with
/// exact big-integer arithmetic (`lynx_str_from_f64` in runtime/src/lynx_runtime.c).
pub fn format_float(value: f64, single: bool) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }
    let scientific = if single {
        format!("{:e}", (value as f32).abs())
    } else {
        format!("{:e}", value.abs())
    };
    let (mantissa, exponent) = scientific.split_once('e').expect("Rust exponent format");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point: i32 = exponent.parse().expect("exponent digits");
    layout_float(value < 0.0, &digits, point)
}

/// `digits` with the first digit at 10^`point`.
fn layout_float(negative: bool, digits: &str, point: i32) -> String {
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (-7..21).contains(&point) {
        let before = point + 1;
        if before <= 0 {
            out.push_str("0.");
            out.push_str(&"0".repeat((-before) as usize));
            out.push_str(digits);
        } else if before as usize >= digits.len() {
            out.push_str(digits);
            out.push_str(&"0".repeat(before as usize - digits.len()));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..before as usize]);
            out.push('.');
            out.push_str(&digits[before as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        out.push_str(if digits.len() == 1 { "0" } else { &digits[1..] });
        out.push_str(&format!("e{point}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_keeps_low_bits() {
        assert_eq!(wrap(128, 8, true), -128);
        assert_eq!(wrap(-1, 8, false), 255);
        assert_eq!(wrap(300, 8, false), 44);
        assert_eq!(wrap(i64::MAX as i128 + 1, 64, true), i64::MIN as i128);
    }

    #[test]
    fn integer_arithmetic_traps_or_wraps() {
        let max = Value::Int(i32::MAX as i128);
        let one = Value::Int(1);
        assert_eq!(
            binary(
                BinOp::Add,
                max.clone(),
                one.clone(),
                Type::I32,
                Overflow::Trap
            ),
            Err(Trap::Overflow)
        );
        assert_eq!(
            binary(BinOp::Add, max, one, Type::I32, Overflow::Wrap),
            Ok(Value::Int(i32::MIN as i128))
        );
        let min = Value::Int(i32::MIN as i128);
        let minus_one = Value::Int(-1);
        assert_eq!(
            binary(
                BinOp::Div,
                min.clone(),
                minus_one.clone(),
                Type::I32,
                Overflow::Trap
            ),
            Err(Trap::Overflow)
        );
        assert_eq!(
            binary(
                BinOp::Div,
                min.clone(),
                minus_one.clone(),
                Type::I32,
                Overflow::Wrap
            ),
            Ok(Value::Int(i32::MIN as i128))
        );
        assert_eq!(
            binary(BinOp::Rem, min, minus_one, Type::I32, Overflow::Trap),
            Ok(Value::Int(0))
        );
        assert_eq!(
            binary(
                BinOp::Div,
                Value::Int(1),
                Value::Int(0),
                Type::I32,
                Overflow::Wrap
            ),
            Err(Trap::DivisionByZero)
        );
        let big = Value::Int(u64::MAX as i128);
        assert_eq!(
            binary(
                BinOp::Mul,
                big.clone(),
                big.clone(),
                Type::U64,
                Overflow::Wrap
            ),
            Ok(Value::Int(1))
        );
        assert_eq!(
            binary(BinOp::Mul, big.clone(), big, Type::U64, Overflow::Trap),
            Err(Trap::Overflow)
        );
    }

    #[test]
    fn shifts_mask_their_count() {
        assert_eq!(
            binary(
                BinOp::Shl,
                Value::Int(1),
                Value::Int(33),
                Type::I32,
                Overflow::Wrap
            ),
            Ok(Value::Int(2))
        );
        assert_eq!(
            binary(
                BinOp::Shr,
                Value::Int(-8),
                Value::Int(1),
                Type::I32,
                Overflow::Wrap
            ),
            Ok(Value::Int(-4))
        );
        assert_eq!(
            binary(
                BinOp::Shl,
                Value::Int(1),
                Value::Int(31),
                Type::I32,
                Overflow::Wrap
            ),
            Ok(Value::Int(i32::MIN as i128))
        );
    }

    #[test]
    fn conversions_follow_the_specification() {
        assert_eq!(
            convert(Value::Float(9.99), Type::F64, Type::I32),
            Value::Int(9)
        );
        assert_eq!(
            convert(Value::Float(-9.99), Type::F64, Type::I32),
            Value::Int(-9)
        );
        assert_eq!(
            convert(Value::Float(1e20), Type::F64, Type::I32),
            Value::Int(i32::MAX as i128)
        );
        assert_eq!(
            convert(Value::Float(f64::NAN), Type::F64, Type::I32),
            Value::Int(0)
        );
        assert_eq!(
            convert(Value::Float(-5.0), Type::F64, Type::U8),
            Value::Int(0)
        );
        assert_eq!(
            convert(Value::Int(300), Type::I32, Type::U8),
            Value::Int(44)
        );
        assert_eq!(
            convert(Value::Int(65), Type::I32, Type::Char),
            Value::Char('A')
        );
        assert_eq!(
            convert(Value::Int(0xD800), Type::I32, Type::Char),
            Value::Char('\u{FFFD}')
        );
        assert_eq!(
            convert(Value::Char('é'), Type::Char, Type::I32),
            Value::Int(233)
        );
    }

    #[test]
    fn float_text() {
        assert_eq!(format_float(3.0, false), "3.0");
        assert_eq!(format_float(0.1, false), "0.1");
        assert_eq!(format_float(0.1 + 0.2, false), "0.30000000000000004");
        assert_eq!(format_float(1.0 / 3.0, false), "0.3333333333333333");
        assert_eq!(format_float(1e20, false), "100000000000000000000.0");
        assert_eq!(format_float(1e21, false), "1.0e21");
        assert_eq!(format_float(1.5e-7, false), "0.00000015");
        assert_eq!(format_float(1e-8, false), "1.0e-8");
        assert_eq!(format_float(-2.5e-10, false), "-2.5e-10");
        assert_eq!(format_float(123456.0, false), "123456.0");
        assert_eq!(format_float(-0.0, false), "-0.0");
        assert_eq!(format_float(f64::NAN, false), "NaN");
        assert_eq!(format_float(f64::NEG_INFINITY, false), "-Infinity");
        assert_eq!(format_float(f64::MAX, false), "1.7976931348623157e308");
        assert_eq!(format_float(5e-324, false), "5.0e-324");
        assert_eq!(format_float(f64::from(0.1f32), true), "0.1");
        assert_eq!(format_float(f64::from(f32::MAX), true), "3.4028235e38");
    }
}
