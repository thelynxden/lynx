//! The Lynx intermediate representation (docs/TASKS.md T4.1).
//!
//! Typed and non-SSA: every value lives in a function-local slot (`%n`), and functions are
//! lists of basic blocks that end in a terminator. This is easy to emit as C and to give to
//! LLVM later, whose `mem2reg` pass builds SSA form.

use lynx_diagnostics::Span;

/// Value types. `isize`/`usize` are lowered to 64-bit integers (every target is 64-bit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    /// A Unicode scalar value.
    Char,
    /// An immutable UTF-8 string.
    Str,
    /// A struct value: its fields, stored inline.
    Struct(StructId),
    /// An enum value: its constant's ordinal.
    Enum(EnumId),
    /// A reference to an object: of a class, of a class implementing an interface, or a
    /// boxed struct. Like LLVM's `ptr`, the type does not say which; instructions that need
    /// the layout name the class.
    Object,
    /// A reference to an array; `Program::arrays` gives its element type.
    Array(ArrayId),
    /// A nullable value type (Specification §7.5): the value and a presence flag, without
    /// allocation. `Program::options` gives the value's type. Nullable objects and arrays
    /// are `Object` and `Array`, with the null pointer for null.
    Option(OptionId),
}

impl Type {
    /// Bit width and signedness of an integer type.
    pub fn int(self) -> Option<(u32, bool)> {
        Some(match self {
            Type::I8 => (8, true),
            Type::I16 => (16, true),
            Type::I32 => (32, true),
            Type::I64 => (64, true),
            Type::U8 => (8, false),
            Type::U16 => (16, false),
            Type::U32 => (32, false),
            Type::U64 => (64, false),
            _ => return None,
        })
    }

    pub fn is_int(self) -> bool {
        self.int().is_some()
    }

    pub fn is_float(self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }

    pub fn is_numeric(self) -> bool {
        self.is_int() || self.is_float()
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::Void => "void",
            Type::Bool => "bool",
            Type::I8 => "i8",
            Type::I16 => "i16",
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::U8 => "u8",
            Type::U16 => "u16",
            Type::U32 => "u32",
            Type::U64 => "u64",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::Char => "char",
            Type::Str => "str",
            Type::Struct(_) => "struct",
            Type::Enum(_) => "enum",
            Type::Object => "object",
            Type::Array(_) => "array",
            Type::Option(_) => "option",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FuncId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlobalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StructId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnumId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClassId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InterfaceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArrayId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OptionId(pub u32);

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    /// An integer value that fits the destination's type, or an enum constant's ordinal.
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    /// The shift count is masked to the operand's bit width (Specification §8.2).
    Shl,
    /// Arithmetic for signed operands, logical for unsigned ones.
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div => "div",
            BinOp::Rem => "rem",
            BinOp::BitAnd => "and",
            BinOp::BitOr => "or",
            BinOp::BitXor => "xor",
            BinOp::Shl => "shl",
            BinOp::Shr => "shr",
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "lt",
            BinOp::Le => "le",
            BinOp::Gt => "gt",
            BinOp::Ge => "ge",
        }
    }
}

/// String methods (Specification §4.3). The receiver is the first argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrOp {
    /// Length in bytes.
    Length,
    IsEmpty,
    /// Removes ASCII whitespace from both ends.
    Trim,
    /// ASCII letters only.
    ToUpperCase,
    /// ASCII letters only.
    ToLowerCase,
    Contains,
    StartsWith,
    EndsWith,
    /// Byte index of the first occurrence, or -1.
    IndexOf,
    /// Bytes `start..end`; stops with `IndexOutOfBoundsException` when out of range or not
    /// on character boundaries.
    Substring,
    /// Byte-wise order: -1, 0, or 1.
    CompareTo,
}

impl StrOp {
    pub fn name(self) -> &'static str {
        match self {
            StrOp::Length => "length",
            StrOp::IsEmpty => "is_empty",
            StrOp::Trim => "trim",
            StrOp::ToUpperCase => "to_upper",
            StrOp::ToLowerCase => "to_lower",
            StrOp::Contains => "contains",
            StrOp::StartsWith => "starts_with",
            StrOp::EndsWith => "ends_with",
            StrOp::IndexOf => "index_of",
            StrOp::Substring => "substring",
            StrOp::CompareTo => "compare",
        }
    }

    /// Argument types after the receiver.
    pub fn params(self) -> &'static [Type] {
        match self {
            StrOp::Contains
            | StrOp::StartsWith
            | StrOp::EndsWith
            | StrOp::IndexOf
            | StrOp::CompareTo => &[Type::Str],
            StrOp::Substring => &[Type::I32, Type::I32],
            _ => &[],
        }
    }

    pub fn result(self) -> Type {
        match self {
            StrOp::Length | StrOp::IndexOf | StrOp::CompareTo => Type::I32,
            StrOp::IsEmpty | StrOp::Contains | StrOp::StartsWith | StrOp::EndsWith => Type::Bool,
            StrOp::Trim | StrOp::ToUpperCase | StrOp::ToLowerCase | StrOp::Substring => Type::Str,
        }
    }
}

/// The runtime type an object is tested against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeTest {
    /// The class or one of its subclasses.
    Class(ClassId),
    /// Any class implementing the interface.
    Interface(InterfaceId),
}

/// What integer arithmetic does when the result does not fit (Specification §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// Release builds: keep the low bits.
    Wrap,
    /// Debug builds: stop with `OverflowException`.
    Trap,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inst {
    Const {
        dst: LocalId,
        value: Const,
    },
    Copy {
        dst: LocalId,
        src: LocalId,
    },
    Unary {
        dst: LocalId,
        op: UnOp,
        src: LocalId,
        overflow: Overflow,
    },
    /// Arithmetic and bitwise operations have operands and result of one type (shifts:
    /// the count may be any integer type). Comparisons produce `bool`. Integer division
    /// by zero always stops with `ArithmeticException`.
    Binary {
        dst: LocalId,
        op: BinOp,
        lhs: LocalId,
        rhs: LocalId,
        overflow: Overflow,
    },
    /// Numeric and character conversion to the destination's type (Specification §4.2), and
    /// enum to its ordinal.
    Convert {
        dst: LocalId,
        src: LocalId,
    },
    /// A primitive value to its `toString()` text. Structs and enums use generated functions.
    ToString {
        dst: LocalId,
        src: LocalId,
    },
    Concat {
        dst: LocalId,
        lhs: LocalId,
        rhs: LocalId,
    },
    /// A string method; `args[0]` is the receiver.
    StrOp {
        dst: LocalId,
        op: StrOp,
        args: Vec<LocalId>,
    },
    /// `print`/`println` of a string; `println()` has no `src`. `error` writes to standard
    /// error instead of standard output.
    Print {
        src: Option<LocalId>,
        newline: bool,
        error: bool,
    },
    Call {
        dst: Option<LocalId>,
        func: FuncId,
        args: Vec<LocalId>,
    },
    LoadGlobal {
        dst: LocalId,
        global: GlobalId,
    },
    /// A new struct value from its fields, in declaration order.
    Struct {
        dst: LocalId,
        fields: Vec<LocalId>,
    },
    /// Reads a field of a struct value.
    Field {
        dst: LocalId,
        src: LocalId,
        field: u32,
    },
    /// Changes one field of the struct value in `dst`, in place.
    SetField {
        dst: LocalId,
        field: u32,
        src: LocalId,
    },
    /// A new object of `class`, with every field zeroed; its constructor sets them.
    New {
        dst: LocalId,
        class: ClassId,
    },
    /// Reads field `field` (counting inherited fields first) of an object of `class` or a
    /// subclass.
    GetField {
        dst: LocalId,
        object: LocalId,
        class: ClassId,
        field: u32,
    },
    PutField {
        object: LocalId,
        class: ClassId,
        field: u32,
        src: LocalId,
    },
    /// Calls the method in vtable slot `slot` of the object `args[0]`'s class. `method` is
    /// the method the call names, when there is one: every class that can run the call
    /// inherits it or overrides it, which lets the optimizer turn the call into a direct one.
    CallVirtual {
        dst: Option<LocalId>,
        slot: u32,
        args: Vec<LocalId>,
        method: Option<FuncId>,
    },
    /// Calls the method in slot `slot` of the object `args[0]`'s table for `interface`.
    CallInterface {
        dst: Option<LocalId>,
        interface: InterfaceId,
        slot: u32,
        args: Vec<LocalId>,
    },
    /// `Object.toString()`: the class name, `@`, and the identity hash in hexadecimal.
    ObjectToString {
        dst: LocalId,
        object: LocalId,
    },
    /// `Object.hashCode()`: a number fixed when the object is created.
    IdentityHash {
        dst: LocalId,
        object: LocalId,
    },
    /// `hashCode()` of a number, `boolean`, `character`, or string: the same in every
    /// backend. Numbers fold their 64 bits to 32; `-0.0` hashes like `0.0`, and every NaN
    /// alike. Strings use 32-bit FNV-1a over their bytes.
    Hash {
        dst: LocalId,
        src: LocalId,
    },
    /// `string.chars()`: the characters, as a new `character[]`.
    StringChars {
        dst: LocalId,
        src: LocalId,
    },
    /// Integer `+`, `-`, or `*` that reports overflow instead of stopping: `dst` gets the
    /// wrapped result and `overflowed` whether it did not fit.
    CheckedBinary {
        dst: LocalId,
        overflowed: LocalId,
        op: BinOp,
        lhs: LocalId,
        rhs: LocalId,
    },
    /// `object is T`.
    InstanceOf {
        dst: LocalId,
        object: LocalId,
        test: TypeTest,
    },
    /// `object as T`: stops with `CastException` unless the object is a `T`.
    CheckCast {
        object: LocalId,
        test: TypeTest,
    },
    /// A new array of `len` elements, each zero (the caller stores other defaults). A
    /// negative length stops with `IndexOutOfBoundsException`. With `unset`, elements without
    /// pointers may hold anything: the library sets each one before it reads it.
    NewArray {
        dst: LocalId,
        len: LocalId,
        unset: bool,
    },
    /// `array[index]`, stopping with `IndexOutOfBoundsException` when out of range.
    ArrayGet {
        dst: LocalId,
        array: LocalId,
        index: LocalId,
    },
    ArraySet {
        array: LocalId,
        index: LocalId,
        src: LocalId,
    },
    ArrayLength {
        dst: LocalId,
        array: LocalId,
    },
    /// Copies elements between arrays of one type, or within one array, whose ranges may
    /// overlap: `args` are the source array, its first index, the target array, its first
    /// index, and the number of elements. Stops with `IndexOutOfBoundsException` when a
    /// range does not fit.
    ArrayCopy {
        args: [LocalId; 5],
    },
    /// Null, for an option, object, or array type.
    Null {
        dst: LocalId,
    },
    IsNull {
        dst: LocalId,
        src: LocalId,
    },
    /// A value as a present option: `T` to `T?`.
    Wrap {
        dst: LocalId,
        src: LocalId,
    },
    /// The value of an option, or an object or array as non-null, without a check: the
    /// caller already knows it is not null.
    Unwrap {
        dst: LocalId,
        src: LocalId,
    },
    /// Stops with `NullException` when `src` is null (`!!`, and a switch without
    /// `case null`).
    CheckNull {
        src: LocalId,
    },
    /// Starts a protected region: an exception thrown until the matching `TryExit` jumps to
    /// `handler` (Specification §20.1). Regions nest, and every path out of one runs
    /// `TryExit` first.
    TryEnter {
        handler: BlockId,
    },
    TryExit,
    /// In a handler block: the exception that was thrown.
    CatchValue {
        dst: LocalId,
    },
    /// The name of an object's class.
    TypeName {
        dst: LocalId,
        object: LocalId,
    },
    /// The running functions, innermost first, as `\n    at name` lines; empty when the
    /// program does not record them.
    StackTrace {
        dst: LocalId,
    },
    StoreGlobal {
        global: GlobalId,
        src: LocalId,
    },
    /// `await task` in an `async` function, before the lowering turns the function into a
    /// state machine (crate::asyncs); no finished program contains it. `is_done`, `result`,
    /// and `then` are the task's methods `isDone`, `__result`, and `__then`.
    Await {
        dst: Option<LocalId>,
        task: LocalId,
        is_done: FuncId,
        result: FuncId,
        then: FuncId,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: LocalId,
        then: BlockId,
        otherwise: BlockId,
    },
    Return(Option<LocalId>),
    /// Throws an exception object to the innermost enclosing handler, in this function or
    /// a caller.
    Throw(LocalId),
    /// The end of a block that control can never reach.
    Unreachable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub insts: Vec<Inst>,
    pub terminator: Terminator,
    /// The source statement of each instruction, for debug information; empty when
    /// unknown (code the compiler writes).
    pub spans: Vec<Option<Span>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalDecl {
    pub ty: Type,
    /// The source name, for locals that are Lynx variables or parameters.
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    /// The Lynx name, for diagnostics and dumps.
    pub name: String,
    /// The linker symbol: mangled for Lynx functions, the plain name for `native` ones.
    pub symbol: String,
    pub params: Vec<LocalId>,
    pub ret: Type,
    pub locals: Vec<LocalDecl>,
    /// Empty for `native` and abstract functions. Block 0 is the entry.
    pub blocks: Vec<Block>,
    pub native: bool,
    /// An abstract method: only a vtable slot, never called directly.
    pub is_abstract: bool,
    /// The declaration, for debug information.
    pub span: Option<Span>,
}

impl Function {
    pub fn local_type(&self, local: LocalId) -> Type {
        self.locals[local.0 as usize].ty
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Global {
    pub name: String,
    pub symbol: String,
    pub ty: Type,
    /// The value before module initialization runs; the type's default when `None`.
    pub init: Option<Const>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldDef {
    pub name: String,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StructDef {
    pub name: String,
    /// In declaration order, which is also the memory layout order (Specification §13.3).
    pub fields: Vec<FieldDef>,
}

/// A class: its object layout and runtime type information.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassDef {
    pub name: String,
    pub parent: Option<ClassId>,
    /// Every field of an object, the superclass's first, so a subclass object starts with the
    /// layout of its superclass.
    pub fields: Vec<FieldDef>,
    /// The method each virtual slot runs for objects of this class; `None` for abstract
    /// methods.
    pub vtable: Vec<Option<FuncId>>,
    /// For each interface the class implements, directly or not: the method each of the
    /// interface's slots runs.
    pub itables: Vec<(InterfaceId, Vec<Option<FuncId>>)>,
    pub is_abstract: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InterfaceDef {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnumDef {
    pub name: String,
    pub constants: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub func: FuncId,
    /// `integer main()`: its result is the process exit code.
    pub returns_exit_code: bool,
    /// `main(string[] args)`: it receives the command-line arguments.
    pub takes_args: bool,
}

/// What the optimizer (crate::opt) proved, for the backends to use.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Facts {
    /// `New` instructions, by function and destination local, whose object never outlives
    /// the call: it can live on the stack.
    pub stack: std::collections::HashSet<(FuncId, LocalId)>,
    /// `ArrayGet` and `ArraySet` instructions, by function, block, and index in the block,
    /// whose index is always in range.
    pub in_bounds: std::collections::HashSet<(FuncId, BlockId, u32)>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    /// Class 0 is `Object`.
    pub classes: Vec<ClassDef>,
    /// The element type of each array type.
    pub arrays: Vec<Type>,
    /// The value type of each option type.
    pub options: Vec<Type>,
    pub interfaces: Vec<InterfaceDef>,
    /// `__raise(kind, message)` in `lynx:core`: throws the exception for a runtime error
    /// (0 arithmetic, 1 overflow, 2 index out of bounds, 3 null, 4 cast).
    pub raise: Option<FuncId>,
    /// `__reportUncaught(error)` in `lynx:core`: prints an exception that reached the top.
    pub uncaught: Option<FuncId>,
    /// `__runThread(thread)` in `lynx:threading`: what a new thread runs (Specification
    /// §21.3), when the program uses threads.
    pub run_thread: Option<FuncId>,
    /// Record the running functions for stack traces (debug builds).
    pub traces: bool,
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
    /// Runs the top-level variable initializers that are not constants, before `main`.
    pub init: Option<FuncId>,
    pub entry: Option<Entry>,
    pub facts: Facts,
}

impl Program {
    /// The element type of an array type.
    pub fn element(&self, array: ArrayId) -> Type {
        self.arrays[array.0 as usize]
    }

    /// The value type of an option type.
    pub fn option_value(&self, option: OptionId) -> Type {
        self.options[option.0 as usize]
    }

    /// The name of a type, with struct and enum names spelled out.
    pub fn type_name(&self, ty: Type) -> String {
        match ty {
            Type::Struct(id) => self.structs[id.0 as usize].name.clone(),
            Type::Enum(id) => self.enums[id.0 as usize].name.clone(),
            Type::Array(id) => format!("{}[]", self.type_name(self.arrays[id.0 as usize])),
            Type::Option(id) => format!("{}?", self.type_name(self.options[id.0 as usize])),
            other => other.name().to_string(),
        }
    }
}
