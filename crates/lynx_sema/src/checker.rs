//! The type checker: a single module with top-level functions and variables, structs,
//! enums, and statements (docs/TASKS.md Phases 3 to 7). Constructs from later phases are
//! reported as not supported yet (E0014) instead of being half-checked.

mod annotations;
mod arrays;
mod asyncs;
mod classes;
mod closures;
mod exceptions;
mod generics;
mod init;
mod interfaces;
mod modules;
mod nulls;
mod patterns;
mod structs;
mod switch;

use std::collections::{HashMap, HashSet};

use lynx_diagnostics::{Diagnostic, ErrorCode, Span, codes};
use lynx_syntax::ast::{PrimitiveType as P, *};

use crate::consts::{self, Const, ConstError};
use crate::types::{
    IntInfo, Ty, TyKind, Types, as_allowed, common_numeric, int_info, is_float, is_integer,
    is_numeric, widens,
};
pub use annotations::{AnnotationInfo, Applied, ElementInfo, ElementValue};
use generics::TypeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FnId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlobalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnumId(pub u32);

/// Built-in functions from the prelude (Specification §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intrinsic {
    Print,
    Println,
    /// `printError(text)`: a line on standard error. `lynx:core` only.
    PrintError,
    /// `typeName(object)`: the name of an object's class. `lynx:core` only.
    TypeName,
    /// `stackTrace()`: the running functions, innermost first. `lynx:core` only.
    StackTrace,
    /// `uncheckedValue(value)`: a `T?` as a `T`, without a null check, for collections
    /// that keep `T` values in `T?[]` arrays. Standard library only.
    UncheckedValue,
    /// `copyArray(from, fromIndex, to, toIndex, count)`: copies elements between arrays of
    /// one type, or within an array. Standard library only.
    CopyArray,
    /// `clearElement(array, index)`: zeroes an element, so that the array no longer keeps
    /// what it refers to. Nothing may read it before it is set again. Standard library only.
    ClearElement,
}

/// What a name expression refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Local(LocalId),
    Global(GlobalId),
    Function(FnId),
    Intrinsic(Intrinsic),
    /// A method of a built-in type, or a generated one of a struct or enum; recorded on the
    /// callee of a method call.
    Method(BuiltinMethod),
    /// A struct field: on `value.field` expressions, and on plain names that mean
    /// `this.field` inside a struct.
    Field(DefId, u32),
    /// `Direction.NORTH`, by ordinal.
    EnumConstant(EnumId, u32),
}

/// Methods of the built-in types (Specification §4.3, §4.5). Their implementations are
/// compiler intrinsics until `lynx:core` exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinMethod {
    /// `toString()` on every primitive type.
    ToString,
    Length,
    IsEmpty,
    Trim,
    ToUpperCase,
    ToLowerCase,
    Contains,
    StartsWith,
    EndsWith,
    IndexOf,
    Substring,
    /// `name()` of an enum value.
    Name,
    /// `ordinal()` of an enum value.
    Ordinal,
    /// `Enum.values()`: every constant, in order.
    Values,
    /// `compareTo(other)` of numbers, characters, and strings: -1, 0, or 1.
    CompareTo,
    /// `hashCode()` of every value that is not an object (objects have `Object.hashCode`).
    HashCode,
    /// `equals(other)` of every value that is not an object: the same as `==`.
    Equals,
    /// `chars()` of a string: its characters, as a `character[]`.
    Chars,
    /// Integer arithmetic that wraps, gives `null`, or stops at the type's limits on
    /// overflow, in every build (Specification §4.1).
    Wrapping(ArithmeticOp),
    Checked(ArithmeticOp),
    Saturating(ArithmeticOp),
}

/// The operations of `wrappingAdd` and its relatives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithmeticOp {
    Add,
    Sub,
    Mul,
}

impl BuiltinMethod {
    /// The methods of every enum value.
    pub const ENUM: [(&'static str, BuiltinMethod); 5] = [
        ("toString", BuiltinMethod::ToString),
        ("name", BuiltinMethod::Name),
        ("ordinal", BuiltinMethod::Ordinal),
        ("hashCode", BuiltinMethod::HashCode),
        ("equals", BuiltinMethod::Equals),
    ];

    /// What every value that is not an object has.
    pub const VALUE: [(&'static str, BuiltinMethod); 3] = [
        ("toString", BuiltinMethod::ToString),
        ("hashCode", BuiltinMethod::HashCode),
        ("equals", BuiltinMethod::Equals),
    ];

    const ORDERED: [(&'static str, BuiltinMethod); 4] = [
        ("toString", BuiltinMethod::ToString),
        ("hashCode", BuiltinMethod::HashCode),
        ("equals", BuiltinMethod::Equals),
        ("compareTo", BuiltinMethod::CompareTo),
    ];

    const INTEGER: [(&'static str, BuiltinMethod); 13] = [
        ("toString", BuiltinMethod::ToString),
        ("hashCode", BuiltinMethod::HashCode),
        ("equals", BuiltinMethod::Equals),
        ("compareTo", BuiltinMethod::CompareTo),
        ("wrappingAdd", BuiltinMethod::Wrapping(ArithmeticOp::Add)),
        ("wrappingSub", BuiltinMethod::Wrapping(ArithmeticOp::Sub)),
        ("wrappingMul", BuiltinMethod::Wrapping(ArithmeticOp::Mul)),
        ("checkedAdd", BuiltinMethod::Checked(ArithmeticOp::Add)),
        ("checkedSub", BuiltinMethod::Checked(ArithmeticOp::Sub)),
        ("checkedMul", BuiltinMethod::Checked(ArithmeticOp::Mul)),
        (
            "saturatingAdd",
            BuiltinMethod::Saturating(ArithmeticOp::Add),
        ),
        (
            "saturatingSub",
            BuiltinMethod::Saturating(ArithmeticOp::Sub),
        ),
        (
            "saturatingMul",
            BuiltinMethod::Saturating(ArithmeticOp::Mul),
        ),
    ];

    const STRING: [(&'static str, BuiltinMethod); 15] = [
        ("hashCode", BuiltinMethod::HashCode),
        ("equals", BuiltinMethod::Equals),
        ("chars", BuiltinMethod::Chars),
        ("compareTo", BuiltinMethod::CompareTo),
        ("toString", BuiltinMethod::ToString),
        ("length", BuiltinMethod::Length),
        ("isEmpty", BuiltinMethod::IsEmpty),
        ("trim", BuiltinMethod::Trim),
        ("toUpperCase", BuiltinMethod::ToUpperCase),
        ("toLowerCase", BuiltinMethod::ToLowerCase),
        ("contains", BuiltinMethod::Contains),
        ("startsWith", BuiltinMethod::StartsWith),
        ("endsWith", BuiltinMethod::EndsWith),
        ("indexOf", BuiltinMethod::IndexOf),
        ("substring", BuiltinMethod::Substring),
    ];

    /// The methods of a primitive type, by name.
    pub fn of(receiver: P) -> &'static [(&'static str, BuiltinMethod)] {
        match receiver {
            P::Void => &[],
            P::String => &Self::STRING,
            p if crate::types::is_integer(p) => &Self::INTEGER,
            p if crate::types::is_numeric(p) || p == P::Character => &Self::ORDERED,
            _ => &Self::VALUE,
        }
    }
}

/// Who can use a member (Specification §11.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    Private,
    Protected,
    Public,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefKind {
    Struct,
    Class,
    Interface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnKind {
    /// A top-level function.
    Function,
    /// A struct method; it receives `this` as a hidden first parameter.
    Method,
    /// A `static` struct method.
    Static,
    /// A struct constructor; it returns the new value.
    Constructor,
}

#[derive(Debug)]
pub struct FnSig {
    pub name: String,
    pub params: Vec<Ty>,
    /// The struct itself for constructors.
    pub ret: Ty,
    /// The declared name, which identifies the declaration.
    pub span: Span,
    pub kind: FnKind,
    pub owner: Option<DefId>,
    pub access: Access,
    /// The local that holds `this` in methods and constructors, once the body is checked.
    pub this: Option<LocalId>,
    /// Declared without a body, to be implemented by subclasses.
    pub is_abstract: bool,
    /// An `async` function or method (Specification §21.1): its body returns the value of
    /// the `Task` it is declared to return.
    pub is_async: bool,
    pub is_final: bool,
    /// The vtable slot of a virtual method.
    pub slot: Option<u32>,
    /// Written by the compiler: `Object`'s methods and implicit constructors.
    pub implicit: bool,
    /// The function's own type parameters; a method also has its owner's.
    pub type_params: Vec<u32>,
}

/// A type parameter of a generic declaration.
#[derive(Debug)]
pub struct TypeParamDef {
    pub name: String,
    pub span: Span,
    /// What the type argument must extend or implement (Specification §15.2).
    pub bounds: Vec<Ty>,
}

#[derive(Debug)]
pub struct GlobalVar {
    /// `Counter.count` for static fields.
    pub name: String,
    pub ty: Ty,
    pub is_final: bool,
    pub span: Span,
    pub constant: Option<Const>,
    pub init: Option<ExprId>,
    /// The struct or class of a static field.
    pub owner: Option<DefId>,
    pub access: Access,
}

#[derive(Debug)]
pub struct Field {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
    pub access: Access,
    pub is_final: bool,
    /// The initializer, evaluated for each new value that does not set the field.
    pub init: Option<ExprId>,
}

/// A struct, class, or interface.
#[derive(Debug)]
pub struct TypeDef {
    pub kind: DefKind,
    pub name: String,
    pub span: Span,
    pub ty: Ty,
    /// The superclass of a class (`Object` for classes without `extends`).
    pub parent: Option<DefId>,
    /// The superclass with its type arguments.
    pub parent_ty: Option<Ty>,
    /// The interfaces with their type arguments.
    pub interface_tys: Vec<Ty>,
    /// Interfaces a class or struct implements, or an interface extends.
    pub interfaces: Vec<DefId>,
    pub is_abstract: bool,
    pub is_final: bool,
    /// Instance fields declared here, in declaration order. A class's objects also hold its
    /// superclasses' fields, before these.
    pub fields: Vec<Field>,
    /// Instance and static methods by name, with their overloads.
    pub methods: HashMap<String, Vec<FnId>>,
    pub constructors: Vec<FnId>,
    pub statics: HashMap<String, GlobalId>,
    /// A declared `string toString()`, which replaces the generated one.
    pub to_string: Option<FnId>,
    /// A class's virtual methods by slot: inherited slots first, each with the implementation
    /// objects of this class run. For an interface: its own instance methods, which are the
    /// slots of its method table.
    pub vtable: Vec<FnId>,
    /// For a class or struct: each interface it implements, directly or not, with the method
    /// that runs for each of the interface's slots (`None` only in abstract classes).
    pub itables: Vec<(DefId, Vec<Option<FnId>>)>,
    /// For the class of a lambda or anonymous class: the enclosing locals its code uses,
    /// which each object holds (Specification §18.2). `this` counts as a local.
    pub captures: Vec<LocalId>,
    /// Type parameters. Closure classes have those of the code around them.
    pub type_params: Vec<u32>,
    /// Every superclass and interface, directly or not, with type arguments written in this
    /// definition's own type parameters: `ArrayList<T>`'s include `List<T>`.
    pub supertypes: Vec<Ty>,
}

impl TypeDef {
    pub fn field(&self, name: &str) -> Option<u32> {
        self.fields
            .iter()
            .position(|f| f.name == name)
            .map(|i| i as u32)
    }

    fn has_private_fields(&self) -> bool {
        self.fields.iter().any(|f| f.access != Access::Public)
    }
}

#[derive(Debug)]
pub struct EnumInfo {
    pub name: String,
    pub span: Span,
    pub ty: Ty,
    pub constants: Vec<String>,
}

#[derive(Debug)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub is_final: bool,
    pub is_param: bool,
    pub span: Span,
    pub constant: Option<Const>,
    /// Loop nesting where the variable was declared; assigning a `final` variable from a
    /// deeper loop could assign it more than once.
    loop_depth: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The module is a program's entry point and needs a `main` function.
    pub require_main: bool,
}

/// Everything the type checker learned about a module.
#[derive(Debug, Default)]
pub struct Checked {
    pub types: Types,
    /// Type parameters, by the `id` of `TyKind::Param`.
    pub type_params: Vec<TypeParamDef>,
    /// `annotation` declarations (Specification §22.2).
    pub annotations: Vec<AnnotationInfo>,
    /// The annotations on each declaration, by the declaration's name.
    pub applied: HashMap<Span, Vec<Applied>>,
    /// Functions and methods marked `@Test` (lynx:testing).
    pub tests: Vec<FnId>,
    /// The type arguments of each call of a generic function or method, and of each `new`
    /// of a generic class or struct: the owner's type parameters first, then the
    /// function's own. Keyed like `resolutions`: by the callee, or by the `new` expression.
    pub type_args: HashMap<ExprId, Vec<Ty>>,
    /// The class each lambda and anonymous class expression creates an object of.
    pub closures: HashMap<ExprId, DefId>,
    /// Locals some lambda or anonymous class uses.
    pub captured: HashSet<LocalId>,
    /// Locals assigned after their declaration. Captured ones live in a heap cell that
    /// the function and its closures share.
    pub mutated: HashSet<LocalId>,
    /// The type each written type (`TypeId`) resolved to.
    pub resolved_types: HashMap<TypeId, Ty>,
    /// Written types whose name was not found: in an outline, those that an annotation
    /// processor may still generate.
    pub unresolved_types: HashSet<TypeId>,
    /// Top-level and static variables in the order their initializers run
    /// (Specification §19.6).
    pub init_order: Vec<GlobalId>,
    pub expr_types: HashMap<ExprId, Ty>,
    /// Implicit conversions: the expression's value is converted to this type.
    pub coercions: HashMap<ExprId, Ty>,
    /// What each name expression (including callees) refers to.
    pub resolutions: HashMap<ExprId, Resolution>,
    pub functions: Vec<FnSig>,
    pub globals: Vec<GlobalVar>,
    pub locals: Vec<Local>,
    pub defs: Vec<TypeDef>,
    pub enums: Vec<EnumInfo>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Checked {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }
}

pub fn check_module(module: &Module, options: Options) -> Checked {
    check(module, options, false)
}

/// Checks a program's outline for annotation processors (docs/AnnotationProcessors.md
/// §6.1): declarations, signatures, constants, and annotations, but no bodies. Its
/// diagnostics are not final, because a processor may generate what is missing.
pub fn check_outline(module: &Module) -> Checked {
    check(
        module,
        Options {
            require_main: false,
        },
        true,
    )
}

/// Adds to a diagnostic about generated code which declaration the code comes from.
pub fn explain_generated(module: &Module, diagnostic: &mut Diagnostic) {
    let from = diagnostic
        .primary_span()
        .and_then(|span| module.generated.get(&span.file));
    if let Some(from) = from {
        diagnostic.labels.push(lynx_diagnostics::Label {
            span: from.span,
            message: format!(
                "`{}` generated this code for this declaration",
                from.processor
            ),
            primary: false,
        });
        diagnostic
            .notes
            .push("`lynxc expand` prints the generated code".to_string());
    }
}

fn check(module: &Module, options: Options, outline: bool) -> Checked {
    let mut checker = Checker {
        ast: &module.ast,
        out: Checked::default(),
        modules: HashMap::new(),
        current: module.file,
        homes: module
            .generated
            .iter()
            .map(|(&file, from)| (file, from.module))
            .collect(),
        outline,
        core: module.core,
        build_script: module.build_script,
        ref_owner: None,
        annotation_decls: HashMap::new(),
        library: module.library.clone(),
        deprecated: HashMap::new(),
        uses: Vec::new(),
        testing: module
            .units
            .iter()
            .flat_map(|u| &u.imports)
            .find(|i| i.source.value == "lynx:testing")
            .and_then(|i| module.links.get(&(i.source.span.file, i.source.span.start)))
            .copied(),
        refs: HashMap::new(),
        type_names: HashSet::new(),
        recursive: HashSet::new(),
        context: None,
        override_marks: HashMap::new(),
        reported_reads: HashSet::new(),
        is_bindings: HashMap::new(),
        null_safe_receiver: false,
        finally_depth: 0,
        closures: Vec::new(),
        closure_modified: HashSet::new(),
        closure_count: 0,
        type_scope: Vec::new(),
        infer_owner: false,
        lambda_unknowns: Vec::new(),
        bound_checks: Vec::new(),
        scopes: Vec::new(),
        flow: Flow::default(),
        loops: Vec::new(),
        return_type: None,
        in_async: false,
        async_bodies: Vec::new(),
    };
    checker.module(module, options);
    if !outline {
        checker.out.diagnostics.extend(crate::docs::check(module));
    }
    if !module.generated.is_empty() {
        for diagnostic in &mut checker.out.diagnostics {
            explain_generated(module, diagnostic);
        }
    }
    checker
        .out
        .diagnostics
        .sort_by_key(|d| d.primary_span().map_or(u32::MAX, |s| s.start));
    checker.out
}

#[derive(Clone, Debug)]
enum TopLevel {
    Var(GlobalId),
    Functions(Vec<FnId>),
}

/// Definite assignment and reachability at one point in a function.
#[derive(Clone, Debug, Default)]
struct Flow {
    reachable: bool,
    /// An "unreachable code" warning was already given for this dead region.
    dead_reported: bool,
    /// Definitely assigned on every path.
    assigned: Vec<bool>,
    /// Assigned on at least one path (for `final` variables).
    maybe: Vec<bool>,
    /// Nullable locals known to be non-null on every path (narrowing, Specification §7.3).
    nonnull: Vec<bool>,
}

impl Flow {
    fn start() -> Flow {
        Flow {
            reachable: true,
            ..Flow::default()
        }
    }

    fn dead(&self) -> Flow {
        Flow {
            reachable: false,
            ..self.clone()
        }
    }

    fn get(bits: &[bool], local: LocalId) -> bool {
        bits.get(local.0 as usize).copied().unwrap_or(false)
    }

    fn set(bits: &mut Vec<bool>, local: LocalId) {
        let index = local.0 as usize;
        if bits.len() <= index {
            bits.resize(index + 1, false);
        }
        bits[index] = true;
    }

    /// Code that cannot run counts every variable as assigned.
    fn is_assigned(&self, local: LocalId) -> bool {
        !self.reachable || Flow::get(&self.assigned, local)
    }

    fn merge(a: &Flow, b: &Flow) -> Flow {
        if !a.reachable {
            return b.clone();
        }
        if !b.reachable {
            return a.clone();
        }
        let length = a.assigned.len().max(b.assigned.len());
        let bit = |bits: &[bool], i: usize| bits.get(i).copied().unwrap_or(false);
        Flow {
            reachable: true,
            dead_reported: false,
            assigned: (0..length)
                .map(|i| bit(&a.assigned, i) && bit(&b.assigned, i))
                .collect(),
            maybe: (0..a.maybe.len().max(b.maybe.len()))
                .map(|i| bit(&a.maybe, i) || bit(&b.maybe, i))
                .collect(),
            nonnull: (0..a.nonnull.len().max(b.nonnull.len()))
                .map(|i| bit(&a.nonnull, i) && bit(&b.nonnull, i))
                .collect(),
        }
    }
}

#[derive(Default)]
struct LoopContext {
    breaks: Option<Flow>,
    continues: Option<Flow>,
    /// A switch statement: `break` leaves it, `continue` belongs to the loop around it.
    is_switch: bool,
}

/// A struct, class, interface, or enum declared in the module (or `Object`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypeRef {
    Def(DefId),
    Enum(EnumId),
}

/// The struct whose members are being checked.
#[derive(Clone, Debug)]
struct StructContext {
    id: DefId,
    /// `None` in static methods and field initializers.
    this: Option<LocalId>,
    is_constructor: bool,
    /// In constructors: hidden locals tracking fields that have no default value and must
    /// be assigned before `this` is complete.
    pending_fields: Vec<Option<LocalId>>,
    /// The `this(...)` or `super(...)` call a constructor may start with.
    constructor_call: Option<ExprId>,
}

fn merge_into(slot: &mut Option<Flow>, flow: &Flow) {
    *slot = Some(match slot.take() {
        Some(existing) => Flow::merge(&existing, flow),
        None => flow.clone(),
    });
}

/// Common Java/C names for Lynx's built-in types, for "did you mean" help.
const TYPE_HINTS: &[(&str, &str)] = &[
    ("int", "integer"),
    ("Integer", "integer"),
    ("bool", "boolean"),
    ("Boolean", "boolean"),
    ("char", "character"),
    ("String", "string"),
    ("str", "string"),
    ("Long", "long"),
    ("Double", "double"),
    ("Float", "float"),
];

/// Prelude types that arrive in later phases (Specification §5.3).
const PRELUDE_TYPES: &[&str] = &[
    "Object",
    "Exception",
    "Task",
    "Iterable",
    "Iterator",
    "Comparable",
    "Closeable",
    "Action",
    "Function",
    "Predicate",
    "Supplier",
    "Consumer",
];

struct Checker<'a> {
    ast: &'a Ast,
    out: Checked,
    /// Each module's top-level names, exports, and imports (Specification §19).
    modules: HashMap<lynx_diagnostics::FileId, modules::ModuleScope>,
    /// The module whose names are being looked up.
    current: lynx_diagnostics::FileId,
    /// The module each generated file is part of.
    homes: HashMap<lynx_diagnostics::FileId, lynx_diagnostics::FileId>,
    /// Checking declarations only (`check_outline`).
    outline: bool,
    /// `lynx:core`, whose exports every module sees (Specification §5.3).
    core: Option<lynx_diagnostics::FileId>,
    /// A build file and lynx:build, whose exports it sees like the prelude.
    build_script: Option<(lynx_diagnostics::FileId, lynx_diagnostics::FileId)>,
    /// The code whose uses of variables and functions are being recorded.
    ref_owner: Option<init::RefOwner>,
    /// The name of each annotation declaration, by its number.
    annotation_decls: HashMap<u32, Span>,
    /// Declarations marked `@Deprecated`, by their name.
    deprecated: HashMap<Span, annotations::Deprecation>,
    /// Each use of a declaration: where, and the declaration's name.
    uses: Vec<(Span, Span)>,
    /// `lynx:testing`, when the program imports it.
    testing: Option<lynx_diagnostics::FileId>,
    /// Standard-library files, which may use library intrinsics.
    library: Vec<lynx_diagnostics::FileId>,
    /// What each initializer, function, and set of field initializers uses.
    refs: HashMap<init::RefOwner, init::Refs>,
    /// Classes, interfaces, structs, enums, and annotations declared in any module.
    type_names: HashSet<String>,
    /// Structs that contain themselves (already reported).
    recursive: HashSet<DefId>,
    context: Option<StructContext>,
    /// Methods marked `@Override`, with the annotation's span.
    override_marks: HashMap<FnId, Span>,
    /// Constructor fields already reported as read before assignment.
    reported_reads: HashSet<LocalId>,
    /// The local each `x is T name` binds.
    is_bindings: HashMap<ExprId, LocalId>,
    /// Checking the object of `?.`, which may be null.
    null_safe_receiver: bool,
    /// Inside `finally` blocks, where `return` is not allowed.
    finally_depth: u32,
    /// The lambdas and anonymous class methods being checked, innermost last.
    closures: Vec<closures::ClosureFrame>,
    /// Names of the current function's variables that a closure assigns: they are never
    /// narrowed (Specification §7.3).
    closure_modified: HashSet<String>,
    /// Numbers the generated names of closure classes.
    closure_count: u32,
    /// Type parameters that are in scope, by name.
    type_scope: Vec<(String, Ty)>,
    /// Set by `new Box<>(...)`: the next overload resolution infers the class's type
    /// arguments.
    infer_owner: bool,
    /// Type parameters of a generic call that the next lambda checked may decide.
    lambda_unknowns: Vec<u32>,
    /// Written generic types whose arguments must satisfy their bounds, checked once every
    /// bound is known.
    bound_checks: Vec<(Ty, Span)>,
    /// Locals of the current function, one list per block scope.
    scopes: Vec<Vec<LocalId>>,
    flow: Flow,
    loops: Vec<LoopContext>,
    return_type: Option<Ty>,
    /// Inside the body of an `async` function, where `await` is allowed.
    in_async: bool,
    /// The bodies of `async` functions, for the `wait()` warning.
    async_bodies: Vec<Span>,
}

impl Checker<'_> {
    fn push(&mut self, diagnostic: Diagnostic) {
        self.out.diagnostics.push(diagnostic);
    }

    fn error(
        &mut self,
        code: ErrorCode,
        span: Span,
        message: impl Into<String>,
        label: impl Into<String>,
    ) {
        self.push(
            Diagnostic::error(message)
                .with_code(code)
                .with_primary(span, label),
        );
    }

    fn unsupported(&mut self, span: Span, what: &str, phase: &str) {
        self.push(
            Diagnostic::error(format!(
                "{what} {} not supported yet",
                if what.ends_with('s') { "are" } else { "is" }
            ))
            .with_code(codes::E0014)
            .with_primary(span, "not supported by this version of the compiler")
            .with_note(format!("this arrives in {phase} of docs/TASKS.md")),
        );
    }

    fn show(&self, ty: Ty) -> String {
        format!("`{}`", self.out.types.display(ty))
    }

    fn prim(&mut self, p: P) -> Ty {
        self.out.types.prim(p)
    }

    fn error_ty(&mut self) -> Ty {
        self.out.types.error()
    }

    fn is_error(&self, ty: Ty) -> bool {
        self.out.types.is_error(ty)
    }

    fn module(&mut self, module: &Module, options: Options) {
        self.declare_exports(module);
        // Type names first, so any signature can use any struct, class, or enum. `Object`
        // belongs to lynx:core: placed in the entry file, it was a type that file declares
        // without exporting, which an exported class there could not extend.
        self.declare_object(module.core.unwrap_or(module.file));
        let mut structs = Vec::new();
        for item in &module.items {
            let Item::Decl { decl, .. } = item else {
                continue;
            };
            let Some(name) = type_decl_name(decl) else {
                continue;
            };
            self.enter_file(name.span.file);
            let previous = self.scope().and_then(|s| s.types.get(&name.name)).copied();
            let previous_annotation = self
                .scope()
                .and_then(|s| s.annotations.get(&name.name))
                .and_then(|id| self.annotation_decls.get(id))
                .copied();
            if let Some(span) = previous_annotation {
                self.already_declared(name, span);
                continue;
            }
            if let Some(previous) = previous {
                let span = self.type_ref_span(previous);
                self.already_declared(name, span);
                continue;
            }
            self.type_names.insert(name.name.clone());
            match decl {
                Decl::Struct(d) => structs.push((d, self.declare_def(d, DefKind::Struct))),
                Decl::Class(d) => structs.push((d, self.declare_def(d, DefKind::Class))),
                Decl::Interface(d) => structs.push((d, self.declare_def(d, DefKind::Interface))),
                Decl::Enum(e) => self.declare_enum(e),
                Decl::Annotation(a) => self.declare_annotation(a),
                _ => {}
            }
        }

        // Imported types, which signatures may use.
        self.bind_imports(module, false);

        // Bounds of the definitions' type parameters, which may name any type.
        for &(decl, id) in &structs {
            self.enter_def(id);
            let ids = self.out.defs[id.0 as usize].type_params.clone();
            self.resolve_bounds(&decl.type_params, &ids);
        }
        self.type_scope.clear();

        // Then signatures, so functions can call functions declared later.
        let mut functions = Vec::new();
        let mut variables = Vec::new();
        for item in &module.items {
            match item {
                Item::ReExport { .. } => {}
                Item::Decl { decl, .. } => {
                    self.enter_file(decl.span().file);
                    match decl {
                        Decl::Function(function) => {
                            let id = self.declare_function(function);
                            functions.push((function, id));
                        }
                        Decl::Variable(variable) => {
                            if let Some(id) = self.declare_global(variable) {
                                variables.push(id);
                            }
                        }
                        Decl::Struct(_)
                        | Decl::Class(_)
                        | Decl::Interface(_)
                        | Decl::Enum(_)
                        | Decl::Annotation(_) => {}
                    }
                }
            }
        }
        let classes: Vec<(&TypeDecl, DefId)> = structs
            .iter()
            .copied()
            .filter(|&(_, id)| self.is_class_def(id))
            .collect();
        // Every import, now that functions and variables are declared.
        self.bind_imports(module, true);
        let class_order = self.resolve_parents(&classes);
        self.resolve_interfaces(&structs);
        for index in 0..self.out.defs.len() {
            self.compute_supertypes(DefId(index as u32));
        }
        let mut members = Vec::new();
        for &(decl, id) in &structs {
            members.extend(self.declare_members(&decl.members, id));
        }
        self.check_recursive_structs();
        for &(_, id) in &structs {
            if self.out.defs[id.0 as usize].kind == DefKind::Interface {
                self.build_interface(id);
            }
        }
        for &class in &class_order {
            self.build_vtable(class);
        }
        for &(_, id) in &structs {
            if self.out.defs[id.0 as usize].kind != DefKind::Interface {
                self.build_itables(id);
            }
        }
        for &class in &class_order {
            self.check_implicit_constructor(class);
        }
        self.type_scope.clear();
        self.check_bounds();

        // Static fields are globals too, so this checks every top-level and static variable.
        let statics: Vec<GlobalId> = (0..self.out.globals.len() as u32)
            .map(GlobalId)
            .filter(|&g| self.out.globals[g.0 as usize].owner.is_some())
            .collect();
        for id in variables.into_iter().chain(statics) {
            self.check_global(id);
        }
        for &(_, id) in &structs {
            self.check_field_initializers(id);
        }
        // Annotations, now that constants have their values (Specification §22).
        self.check_annotation_decls(module);
        self.check_all_annotations(module);
        if self.outline {
            return;
        }
        for (function, id) in functions {
            self.check_function(function, id);
        }
        for member in members {
            match member {
                structs::MemberBody::Method(function, id) => self.check_function(function, id),
                structs::MemberBody::Constructor(constructor, id) => {
                    self.check_constructor(constructor, id)
                }
            }
        }
        self.check_bounds();
        self.check_exposed_types(module);
        self.blocking_wait_warnings();
        self.deprecation_warnings();
        self.init_order(module);
        if options.require_main {
            self.enter_file(module.file);
            self.check_main(module);
        }
    }

    fn already_declared(&mut self, name: &Ident, previous: Span) {
        self.push(
            Diagnostic::error(format!("`{}` is already declared", name.name))
                .with_code(codes::E0101)
                .with_primary(name.span, "declared again here")
                .with_secondary(previous, "first declared here"),
        );
    }

    fn declare_function(&mut self, function: &Function) -> FnId {
        for &(modifier, span) in &function.modifiers.list {
            match modifier {
                Modifier::Native => {}
                Modifier::Async => {}
                Modifier::Public | Modifier::Protected | Modifier::Private => self.push(
                    Diagnostic::error(format!(
                        "`{}` is not allowed on a top-level function",
                        modifier.as_str()
                    ))
                    .with_code(codes::E0122)
                    .with_primary(span, "remove this")
                    .with_help("top-level declarations are shared with other modules by `export`"),
                ),
                _ => self.error(
                    codes::E0122,
                    span,
                    format!(
                        "`{}` is not allowed on a top-level function",
                        modifier.as_str()
                    ),
                    "remove this",
                ),
            }
        }
        self.misplaced_override(&function.modifiers, "a top-level function");
        let is_native = function.modifiers.has(Modifier::Native);
        if function.body.is_none() && !is_native {
            self.push(
                Diagnostic::error(format!("function `{}` has no body", function.name.name))
                    .with_code(codes::E0123)
                    .with_primary(function.name.span, "add a body in `{ }`")
                    .with_note("only `native` functions are declared without a body"),
            );
        }
        self.type_scope.clear();
        let own = self.declare_type_params(&function.type_params);
        self.push_type_params(&own);
        self.resolve_bounds(&function.type_params, &own);
        let params: Vec<Ty> = function
            .params
            .iter()
            .map(|param| self.resolve_type(param.ty))
            .collect();
        let ret = self.resolve_type(function.return_type);
        let is_async = function.modifiers.has(Modifier::Async);
        if is_async {
            self.async_return(ret, function.name.span);
        }
        self.type_scope.clear();
        let id = FnId(self.out.functions.len() as u32);
        self.out.functions.push(FnSig {
            name: function.name.name.clone(),
            params: params.clone(),
            ret,
            span: function.name.span,
            kind: FnKind::Function,
            owner: None,
            access: Access::Public,
            this: None,
            is_abstract: false,
            is_async,
            is_final: false,
            slot: None,
            implicit: false,
            type_params: own,
        });

        let existing = self
            .scope()
            .and_then(|s| s.names.get(&function.name.name))
            .cloned();
        match existing {
            None => {
                self.scope_mut()
                    .names
                    .insert(function.name.name.clone(), TopLevel::Functions(vec![id]));
            }
            Some(TopLevel::Functions(mut overloads)) => {
                let duplicate = overloads
                    .iter()
                    .find(|&&other| self.out.functions[other.0 as usize].params == params);
                if let Some(&other) = duplicate {
                    let first = self.out.functions[other.0 as usize].span;
                    self.push(
                        Diagnostic::error(format!(
                            "`{}` is already declared with the same parameter types",
                            function.name.name
                        ))
                        .with_code(codes::E0101)
                        .with_primary(function.name.span, "declared again here")
                        .with_secondary(first, "first declared here")
                        .with_note(
                            "overloads must differ in the number or types of their parameters",
                        ),
                    );
                } else {
                    overloads.push(id);
                    self.scope_mut()
                        .names
                        .insert(function.name.name.clone(), TopLevel::Functions(overloads));
                }
            }
            Some(TopLevel::Var(global)) => {
                let previous = self.out.globals[global.0 as usize].span;
                self.already_declared(&function.name, previous);
            }
        }
        id
    }

    fn declare_global(&mut self, variable: &VarDecl) -> Option<GlobalId> {
        let mut is_final = false;
        for &(modifier, span) in &variable.modifiers.list {
            if modifier == Modifier::Final {
                is_final = true;
            } else {
                self.error(
                    codes::E0122,
                    span,
                    format!(
                        "`{}` is not allowed on a top-level variable",
                        modifier.as_str()
                    ),
                    "remove this",
                );
            }
        }
        let ty = match variable.ty {
            Some(ty) => self.resolve_type(ty),
            None => {
                self.error(
                    codes::E0113,
                    variable.name.span,
                    "`var` is only for local variables",
                    "write the type of this top-level variable",
                );
                self.error_ty()
            }
        };
        let id = GlobalId(self.out.globals.len() as u32);
        self.out.globals.push(GlobalVar {
            name: variable.name.name.clone(),
            ty,
            is_final,
            span: variable.name.span,
            constant: None,
            init: variable.init,
            owner: None,
            access: Access::Public,
        });
        let previous = self
            .scope()
            .and_then(|s| s.names.get(&variable.name.name))
            .cloned();
        if let Some(previous) = previous {
            let previous_span = match previous {
                TopLevel::Var(global) => self.out.globals[global.0 as usize].span,
                TopLevel::Functions(overloads) => self.out.functions[overloads[0].0 as usize].span,
            };
            self.already_declared(&variable.name, previous_span);
            return None;
        }
        self.scope_mut()
            .names
            .insert(variable.name.name.clone(), TopLevel::Var(id));
        Some(id)
    }

    fn check_global(&mut self, id: GlobalId) {
        let file = self.out.globals[id.0 as usize].span.file;
        self.enter_file(file);
        self.ref_owner = Some(init::RefOwner::Global(id));
        let global = &self.out.globals[id.0 as usize];
        let (ty, is_final, init, span, owner) = (
            global.ty,
            global.is_final,
            global.init,
            global.span,
            global.owner,
        );
        let name = global.name.clone();
        self.flow = Flow::start();
        self.scopes = vec![Vec::new()];
        self.context = owner.map(|id| StructContext {
            id,
            this: None,
            is_constructor: false,
            pending_fields: Vec::new(),
            constructor_call: None,
        });
        match init {
            Some(init) => {
                self.check_expr(init, Some(ty));
                if self.coerce(init, ty, "the variable's type") && is_final {
                    self.out.globals[id.0 as usize].constant = self.constant(init);
                }
            }
            None if is_final => self.error(
                codes::E0112,
                span,
                format!(
                    "final {} `{name}` needs an initializer",
                    if owner.is_some() {
                        "static field"
                    } else {
                        "top-level variable"
                    }
                ),
                "add `= value`",
            ),
            None => {
                if !self.has_default(ty) {
                    self.error(
                        codes::E0111,
                        span,
                        format!(
                            "`{name}` needs an initializer: {} has no default value",
                            self.show(ty)
                        ),
                        "add `= value`",
                    );
                }
            }
        }
        self.context = None;
        self.scopes.clear();
    }

    /// Specification §4.6.
    fn has_default(&self, ty: Ty) -> bool {
        match self.out.types.kind(ty) {
            TyKind::Primitive(p) => *p != P::Void,
            TyKind::Nullable(_) | TyKind::Error => true,
            TyKind::Struct { id, .. } => {
                let id = DefId(*id);
                // A struct that contains itself was reported; do not recurse forever.
                self.recursive.contains(&id)
                    || self.out.defs[id.0 as usize]
                        .fields
                        .iter()
                        .all(|f| f.init.is_some() || self.has_default(f.ty))
            }
            TyKind::Array(_)
            | TyKind::Null
            | TyKind::Enum { .. }
            | TyKind::Class { .. }
            | TyKind::Param { .. }
            | TyKind::Interface { .. } => false,
        }
    }

    fn check_main(&mut self, module: &Module) {
        let mains: Vec<&Function> = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Decl {
                    decl: Decl::Function(f),
                    ..
                } if f.name.name == "main" && f.name.span.file == module.file => Some(f),
                _ => None,
            })
            .collect();
        let Some(first) = mains.first() else {
            self.push(
                Diagnostic::error("no `main` function found")
                    .with_code(codes::E0116)
                    .with_help("a program starts at a top-level `void main()`"),
            );
            return;
        };
        if mains.len() > 1 {
            self.push(
                Diagnostic::error("a program can have only one `main` function")
                    .with_code(codes::E0116)
                    .with_primary(mains[1].name.span, "second `main` here")
                    .with_secondary(first.name.span, "first `main` here"),
            );
        }
        for main in mains {
            // `async` versions return `Task<void>` or `Task<integer>`.
            let returns_ok = if main.modifiers.has(Modifier::Async) {
                match &self.ast[main.return_type].kind {
                    TypeKind::Named { name, args }
                        if name.parts.len() == 1 && name.parts[0].name == "Task" =>
                    {
                        args.as_ref().is_some_and(|args| {
                            args.len() == 1
                                && matches!(
                                    self.ast[args[0]].kind,
                                    TypeKind::Primitive(P::Void | P::Integer)
                                )
                        })
                    }
                    _ => false,
                }
            } else {
                matches!(
                    self.ast[main.return_type].kind,
                    TypeKind::Primitive(P::Void | P::Integer)
                )
            };
            let params_ok = match main.params.as_slice() {
                [] => true,
                [param] => match &self.ast[param.ty].kind {
                    TypeKind::Array(element) => {
                        matches!(self.ast[*element].kind, TypeKind::Primitive(P::String))
                    }
                    _ => false,
                },
                _ => false,
            };
            if !returns_ok || !params_ok {
                self.push(
                    Diagnostic::error("invalid signature for `main`")
                        .with_code(codes::E0116)
                        .with_primary(main.name.span, "this `main` cannot start a program")
                        .with_note(
                            "valid forms: `void main()`, `integer main()`, `void main(string[] args)`, \
                             `integer main(string[] args)`, and their `async` versions returning `Task`",
                        ),
                );
            }
        }
    }

    fn resolve_type(&mut self, id: TypeId) -> Ty {
        let ty = self.resolve_type_uncached(id);
        self.out.resolved_types.insert(id, ty);
        if self.is_error(ty) && matches!(self.ast[id].kind, TypeKind::Named { .. }) {
            self.out.unresolved_types.insert(id);
        }
        ty
    }

    fn resolve_type_uncached(&mut self, id: TypeId) -> Ty {
        let ast = self.ast;
        match &ast[id].kind {
            TypeKind::Primitive(p) => self.prim(*p),
            TypeKind::Nullable(inner) => {
                let inner = self.resolve_type(*inner);
                self.out.types.nullable(inner)
            }
            TypeKind::Array(element) => {
                let element = self.resolve_type(*element);
                self.out.types.array(element)
            }
            TypeKind::Named { name, args } => {
                let first = &name.parts[0].name;
                if name.parts.len() > 1 {
                    // `Files.Reader`: a type through a namespace import.
                    return match self.qualified_type(name) {
                        Some(found) => self.type_ref_ty(found, args, ast[id].span),
                        None => self.error_ty(),
                    };
                } else if let Some(param) = self.find_type_param(first) {
                    if args.is_some() {
                        self.error(
                            codes::E0141,
                            name.span,
                            format!("type parameter `{first}` takes no type arguments"),
                            "remove the `<...>`",
                        );
                        return self.error_ty();
                    }
                    return param;
                } else if let Some(found) = self.find_type(first) {
                    let declared = self.type_ref_span(found);
                    self.note_use(name.span, declared);
                    return self.type_ref_ty(found, args, ast[id].span);
                } else if self.type_names.contains(first) || PRELUDE_TYPES.contains(&first.as_str())
                {
                    self.unsupported(name.span, "this type", "a later phase");
                } else {
                    let mut diagnostic = Diagnostic::error(format!("cannot find type `{first}`"))
                        .with_code(codes::E0119)
                        .with_primary(name.span, "unknown type");
                    const PRIMITIVES: [&str; 16] = [
                        "void",
                        "boolean",
                        "byte",
                        "short",
                        "integer",
                        "long",
                        "ubyte",
                        "ushort",
                        "uinteger",
                        "ulong",
                        "isize",
                        "usize",
                        "float",
                        "double",
                        "character",
                        "string",
                    ];
                    if let Some((_, lynx)) = TYPE_HINTS.iter().find(|(other, _)| other == first) {
                        diagnostic = diagnostic.with_help(format!("Lynx calls this type `{lynx}`"));
                    } else if let Some(suggestion) = suggest(first, PRIMITIVES.into_iter()) {
                        diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
                    }
                    self.push(diagnostic);
                }
                self.error_ty()
            }
            TypeKind::Error => self.error_ty(),
        }
    }

    fn check_function(&mut self, function: &Function, id: FnId) {
        let Some(body) = &function.body else {
            return;
        };
        let (params, ret, kind, owner) = {
            let sig = &self.out.functions[id.0 as usize];
            (sig.params.clone(), sig.ret, sig.kind, sig.owner)
        };
        self.enter_function(id);
        self.ref_owner = Some(init::RefOwner::Function(id));
        // An `async` function's body returns the value of its task (Specification §21.1).
        let is_async = self.out.functions[id.0 as usize].is_async;
        let ret = if is_async {
            self.async_bodies.push(body.span);
            self.task_value(ret).unwrap_or_else(|| self.error_ty())
        } else {
            ret
        };
        self.in_async = is_async;
        self.return_type = Some(ret);
        self.flow = Flow::start();
        self.loops.clear();
        self.scopes = vec![Vec::new()];
        self.closure_modified = self.assigned_in_closures(&body.stmts);
        self.context = owner.map(|id| StructContext {
            id,
            this: None,
            is_constructor: false,
            pending_fields: Vec::new(),
            constructor_call: None,
        });
        if kind == FnKind::Method {
            // Methods cannot change `this` (Specification §13.3), so it is `final`.
            let this = self.declare_this(id, function.name.span, true);
            if let Some(context) = &mut self.context {
                context.this = this;
            }
        }
        for (param, ty) in function.params.iter().zip(params) {
            let local = self.declare_local(&param.name, ty, param.is_final, true);
            if let Some(local) = local {
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
            }
        }
        self.block(body);
        let void = self.prim(P::Void);
        if self.flow.reachable && ret != void && !self.is_error(ret) {
            let end = Span::new(
                body.span.file,
                body.span.end.saturating_sub(1),
                body.span.end,
            );
            self.push(
                Diagnostic::error(format!(
                    "`{}` does not return a value on every path",
                    function.name.name
                ))
                .with_code(codes::E0108)
                .with_primary(
                    end,
                    format!(
                        "this point can be reached without returning a {}",
                        self.show(ret)
                    ),
                )
                .with_secondary(
                    function.name.span,
                    format!("declared to return {}", self.show(ret)),
                ),
            );
        }
        self.scopes.clear();
        self.return_type = None;
        self.in_async = false;
        self.context = None;
    }

    /// Declares the `this` local of a method or constructor, as an assigned parameter.
    fn declare_this(&mut self, function: FnId, span: Span, is_final: bool) -> Option<LocalId> {
        let owner = self.out.functions[function.0 as usize]
            .owner
            .expect("methods have an owner");
        let ty = self.out.defs[owner.0 as usize].ty;
        let name = Ident {
            name: "this".to_string(),
            span,
        };
        let local = self.declare_local(&name, ty, is_final, true)?;
        Flow::set(&mut self.flow.assigned, local);
        Flow::set(&mut self.flow.maybe, local);
        self.out.functions[function.0 as usize].this = Some(local);
        Some(local)
    }

    /// Declares a local in the current scope. Reports shadowing (Specification §6.3).
    fn declare_local(
        &mut self,
        name: &Ident,
        ty: Ty,
        is_final: bool,
        is_param: bool,
    ) -> Option<LocalId> {
        let existing = self
            .scopes
            .iter()
            .flatten()
            .rev()
            .find(|&&local| self.out.locals[local.0 as usize].name == name.name)
            .copied()
            // An anonymous class method has its own `this` inside the enclosing method.
            .filter(|_| name.name != "this");
        if let Some(existing) = existing {
            let previous = &self.out.locals[existing.0 as usize];
            let what = if previous.is_param {
                "parameter"
            } else {
                "variable"
            };
            let previous_span = previous.span;
            self.push(
                Diagnostic::error(format!(
                    "`{}` is already a {what} in this function",
                    name.name
                ))
                .with_code(codes::E0102)
                .with_primary(name.span, "declared again here")
                .with_secondary(previous_span, format!("the {what} is declared here"))
                .with_note("a local variable cannot shadow another local variable or parameter"),
            );
            return None;
        }
        let id = LocalId(self.out.locals.len() as u32);
        self.out.locals.push(Local {
            name: name.name.clone(),
            ty,
            is_final,
            is_param,
            span: name.span,
            constant: None,
            loop_depth: self.loop_depth(),
        });
        self.scopes.last_mut().expect("a scope is open").push(id);
        Some(id)
    }

    fn block(&mut self, block: &Block) {
        self.scopes.push(Vec::new());
        for &stmt in &block.stmts {
            self.statement(stmt);
        }
        self.scopes.pop();
    }

    /// A statement used as the body of `if`, `while`, or `for` gets its own scope.
    fn body(&mut self, stmt: StmtId) {
        self.scopes.push(Vec::new());
        self.statement(stmt);
        self.scopes.pop();
    }

    fn statement(&mut self, id: StmtId) {
        let ast = self.ast;
        let stmt = &ast[id];
        if !self.flow.reachable && !self.flow.dead_reported && !matches!(stmt.kind, StmtKind::Empty)
        {
            self.flow.dead_reported = true;
            self.push(
                Diagnostic::warning("unreachable code")
                    .with_code(codes::E0121)
                    .with_primary(stmt.span, "this statement can never run"),
            );
        }
        match &stmt.kind {
            StmtKind::Block(block) => self.block(block),
            StmtKind::Var(decl) => {
                self.apply_annotations(
                    &decl.modifiers.annotations,
                    annotations::Kind::Variable,
                    decl.name.span,
                    decl.span,
                );
                self.local_var(decl)
            }
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                // `is` bindings in the condition live in the statement's own scope, and have
                // a value only where the condition is true.
                self.scopes.push(Vec::new());
                self.condition(*cond);
                let before = self.flow.clone();
                self.assume_true(*cond);
                self.assume_not_null(*cond, true);
                self.body(*then);
                let after_then = std::mem::replace(&mut self.flow, before);
                self.assume_not_null(*cond, false);
                if let Some(otherwise) = otherwise {
                    self.body(*otherwise);
                }
                self.flow = Flow::merge(&after_then, &self.flow);
                self.scopes.pop();
            }
            StmtKind::While { cond, body } => {
                self.scopes.push(Vec::new());
                let infinite = self.is_true(*cond);
                self.forget_narrowing_in_loop(&[*body], &[*cond]);
                self.condition(*cond);
                // Leaving the loop means the condition was false.
                let mut exit = self.flow.clone();
                std::mem::swap(&mut self.flow, &mut exit);
                self.assume_not_null(*cond, false);
                std::mem::swap(&mut self.flow, &mut exit);
                self.assume_true(*cond);
                self.assume_not_null(*cond, true);
                self.loops.push(LoopContext::default());
                self.body(*body);
                let context = self.loops.pop().expect("loop context");
                self.flow = self.loop_exit(infinite, &exit, context.breaks);
                self.scopes.pop();
            }
            StmtKind::DoWhile { body, cond } => {
                self.forget_narrowing_in_loop(&[*body], &[*cond]);
                self.loops.push(LoopContext::default());
                self.body(*body);
                let context = self.loops.pop().expect("loop context");
                if let Some(continues) = &context.continues {
                    self.flow = Flow::merge(&self.flow, continues);
                }
                let infinite = self.is_true(*cond);
                self.condition(*cond);
                let mut exit = self.flow.clone();
                std::mem::swap(&mut self.flow, &mut exit);
                self.assume_not_null(*cond, false);
                std::mem::swap(&mut self.flow, &mut exit);
                self.flow = self.loop_exit(infinite, &exit, context.breaks);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                self.scopes.push(Vec::new());
                match init {
                    ForInit::None => {}
                    ForInit::Var(decl) => self.local_var(decl),
                    ForInit::Exprs(exprs) => {
                        for &expr in exprs {
                            self.check_expr(expr, None);
                        }
                    }
                }
                let infinite = cond.is_none_or(|cond| self.is_true(cond));
                let mut loop_exprs: Vec<ExprId> = update.clone();
                loop_exprs.extend(*cond);
                self.forget_narrowing_in_loop(&[*body], &loop_exprs);
                if let Some(cond) = cond {
                    self.condition(*cond);
                }
                let mut exit = self.flow.clone();
                if let Some(cond) = cond {
                    std::mem::swap(&mut self.flow, &mut exit);
                    self.assume_not_null(*cond, false);
                    std::mem::swap(&mut self.flow, &mut exit);
                    self.assume_not_null(*cond, true);
                }
                self.loops.push(LoopContext::default());
                self.body(*body);
                if let Some(continues) = &self.loops.last().expect("loop context").continues {
                    self.flow = Flow::merge(&self.flow, continues);
                }
                for &expr in update {
                    self.check_expr(expr, None);
                }
                let context = self.loops.pop().expect("loop context");
                self.flow = self.loop_exit(infinite, &exit, context.breaks);
                self.scopes.pop();
            }
            StmtKind::ForEach {
                is_final,
                ty,
                name,
                iterable,
                body,
            } => self.for_each(*is_final, *ty, name, *iterable, *body),
            StmtKind::Switch(switch) => self.switch_statement(switch),
            StmtKind::Try(attempt) => self.try_statement(attempt),
            StmtKind::Throw(value) => self.throw_value(*value),
            StmtKind::Return(value) => self.return_statement(stmt.span, *value),
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(stmt.kind, StmtKind::Break);
                let flow = self.flow.clone();
                // `break` leaves the innermost loop or switch; `continue` skips switches.
                let target = if is_break {
                    self.loops.last_mut()
                } else {
                    self.loops.iter_mut().rev().find(|c| !c.is_switch)
                };
                match target {
                    Some(context) => {
                        merge_into(
                            if is_break {
                                &mut context.breaks
                            } else {
                                &mut context.continues
                            },
                            &flow,
                        );
                        self.flow = self.flow.dead();
                    }
                    None => self.error(
                        codes::E0110,
                        stmt.span,
                        format!(
                            "`{}` outside a loop",
                            if is_break { "break" } else { "continue" }
                        ),
                        "there is no loop to leave here",
                    ),
                }
            }
            StmtKind::Expr(expr) => {
                self.check_expr(*expr, None);
            }
            StmtKind::Empty | StmtKind::Error => {}
        }
    }

    /// Loops around the current point (switch statements are not loops).
    fn loop_depth(&self) -> u32 {
        self.loops.iter().filter(|c| !c.is_switch).count() as u32
    }

    /// Flow after a loop: through the condition being false (unless it is always true),
    /// or through a `break`.
    fn loop_exit(&self, infinite: bool, exit: &Flow, breaks: Option<Flow>) -> Flow {
        let through_condition = if infinite { exit.dead() } else { exit.clone() };
        match breaks {
            Some(breaks) => Flow::merge(&through_condition, &breaks),
            None => through_condition,
        }
    }

    fn is_true(&self, cond: ExprId) -> bool {
        matches!(self.ast[cond].kind, ExprKind::Literal(Literal::Bool(true)))
    }

    fn condition(&mut self, cond: ExprId) {
        let boolean = self.prim(P::Boolean);
        let ty = self.check_expr(cond, Some(boolean));
        if ty != boolean && !self.is_error(ty) {
            let span = self.ast[cond].span;
            self.push(
                Diagnostic::error(format!(
                    "condition has type {}, not `boolean`",
                    self.show(ty)
                ))
                .with_code(codes::E0105)
                .with_primary(span, "expected a `boolean`")
                .with_note("Lynx has no truthiness: write a comparison such as `count != 0`"),
            );
        }
    }

    fn return_statement(&mut self, span: Span, value: Option<ExprId>) {
        self.check_return_in_finally(span);
        let ret = self.return_type.expect("inside a function");
        let void = self.prim(P::Void);
        match value {
            Some(value) if ret == void => {
                self.check_expr(value, None);
                self.error(
                    codes::E0109,
                    self.ast[value].span,
                    "a `void` function cannot return a value",
                    "remove this value",
                );
            }
            Some(value) => {
                self.check_expr(value, Some(ret));
                self.coerce(value, ret, "the function's return type");
            }
            None if ret != void && !self.is_error(ret) => {
                self.error(
                    codes::E0109,
                    span,
                    format!("missing return value of type {}", self.show(ret)),
                    "add a value",
                );
            }
            None => {}
        }
        self.check_fields_assigned(span);
        self.flow = self.flow.dead();
    }

    fn local_var(&mut self, decl: &VarDecl) {
        let mut is_final = false;
        for &(modifier, span) in &decl.modifiers.list {
            if modifier == Modifier::Final {
                is_final = true;
            } else {
                self.error(
                    codes::E0122,
                    span,
                    format!("`{}` is not allowed on a local variable", modifier.as_str()),
                    "only `final` and annotations are allowed here",
                );
            }
        }
        let void = self.prim(P::Void);
        let ty = match decl.ty {
            Some(ty) => {
                let ty = self.resolve_type(ty);
                if ty == void {
                    self.error(
                        codes::E0103,
                        decl.name.span,
                        "variables cannot have type `void`",
                        "`void` has no values to store",
                    );
                }
                if let Some(init) = decl.init {
                    self.check_expr(init, Some(ty));
                    self.coerce(init, ty, "the variable's type");
                }
                ty
            }
            None => self.infer_var(decl),
        };

        let Some(local) = self.declare_local(&decl.name, ty, is_final, false) else {
            return;
        };
        if let Some(init) = decl.init {
            Flow::set(&mut self.flow.assigned, local);
            Flow::set(&mut self.flow.maybe, local);
            // Rejected initializers (such as `var x = null`) have no type.
            let init_ty = self.out.expr_types.get(&init).copied();
            if init_ty.is_some_and(|ty| !self.may_be_null(ty)) {
                self.narrow(local);
            }
            if is_final {
                self.out.locals[local.0 as usize].constant = self.constant(init);
            }
        }
    }

    /// `var` (Specification §6.2).
    fn infer_var(&mut self, decl: &VarDecl) -> Ty {
        let Some(init) = decl.init else {
            self.error(
                codes::E0113,
                decl.name.span,
                "`var` needs an initializer",
                "nothing to infer the type from",
            );
            return self.error_ty();
        };
        if matches!(self.ast[init].kind, ExprKind::Literal(Literal::Null)) {
            self.error(
                codes::E0113,
                self.ast[init].span,
                "cannot infer a type from `null`",
                "write the type, for example `string? name = null;`",
            );
            return self.error_ty();
        }
        if matches!(self.ast[init].kind, ExprKind::Lambda { .. }) {
            self.error(
                codes::E0113,
                self.ast[init].span,
                "cannot infer a type from a lambda",
                "write the functional interface type instead of `var`",
            );
            return self.error_ty();
        }
        let ty = self.check_expr(init, None);
        if self.out.types.is(ty, P::Void) {
            self.error(
                codes::E0113,
                self.ast[init].span,
                "cannot infer a type: this expression has no value",
                "it has type `void`",
            );
            return self.error_ty();
        }
        ty
    }

    fn lookup(&self, name: &str) -> Option<Resolution> {
        for &local in self.scopes.iter().flatten().rev() {
            if self.out.locals[local.0 as usize].name == name {
                return Some(Resolution::Local(local));
            }
        }
        // Inside a struct, its members can be used without `this.` (Specification §11.1).
        if let Some(context) = &self.context {
            if let Some((owner, field)) = self.find_field(context.id, name) {
                return Some(Resolution::Field(owner, field));
            }
            if let Some(global) = self.find_static(context.id, name) {
                return Some(Resolution::Global(global));
            }
            if let Some(&first) = self.find_methods(context.id, name).first() {
                return Some(Resolution::Function(first));
            }
        }
        match self.top_level(name)? {
            modules::Entity::Var(global) => Some(Resolution::Global(global)),
            modules::Entity::Functions(overloads) => Some(Resolution::Function(overloads[0])),
            modules::Entity::Type(_) | modules::Entity::Annotation(_) => None,
        }
    }

    fn not_found(&mut self, name: &Ident) {
        let mut candidates: Vec<String> = self
            .scopes
            .iter()
            .flatten()
            .map(|&local| self.out.locals[local.0 as usize].name.clone())
            .chain(self.context.iter().flat_map(|context| {
                let info = &self.out.defs[context.id.0 as usize];
                info.fields
                    .iter()
                    .map(|f| f.name.clone())
                    .chain(info.statics.keys().cloned())
                    .chain(info.methods.keys().cloned())
                    .collect::<Vec<_>>()
            }))
            .chain(self.top_level_names())
            .collect();
        candidates.sort();
        candidates.dedup();
        let mut diagnostic =
            Diagnostic::error(format!("cannot find `{}` in this scope", name.name))
                .with_code(codes::E0100)
                .with_primary(name.span, "not found");
        if let Some(suggestion) = suggest(&name.name, candidates.iter().map(String::as_str)) {
            diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
        }
        self.push(diagnostic);
    }

    /// Types an expression. `expected` is a hint for literals; callers that need the
    /// result to have a type call [`Checker::coerce`].
    fn check_expr(&mut self, id: ExprId, expected: Option<Ty>) -> Ty {
        let ty = self.expr_kind(id, expected);
        self.out.expr_types.insert(id, ty);
        ty
    }

    fn expr_kind(&mut self, id: ExprId, expected: Option<Ty>) -> Ty {
        let ast = self.ast;
        let span = ast[id].span;
        match &ast[id].kind {
            ExprKind::Literal(literal) => self.literal(id, literal, expected),
            ExprKind::Name { name, type_args } => {
                if !type_args.is_empty() {
                    self.unsupported(span, "generic calls", "Phase 13");
                    return self.error_ty();
                }
                self.name(id, name)
            }
            ExprKind::This => self.this_value(id, span),
            ExprKind::Super => {
                self.error(
                    codes::E0131,
                    span,
                    "`super` is not a value",
                    "use `super.method(...)`, `super.field`, or `this`",
                );
                self.error_ty()
            }
            ExprKind::Unary { op, operand } => self.unary(*op, *operand, span, expected),
            ExprKind::Postfix { op, operand } => match op {
                PostfixOp::NonNull => self.non_null_assert(*operand),
                PostfixOp::Increment | PostfixOp::Decrement => {
                    self.increment(*operand, op.as_str())
                }
            },
            ExprKind::Binary { op, lhs, rhs } => self.binary(id, *op, *lhs, *rhs, span, expected),
            ExprKind::Assign { op, target, value } => self.assign(*op, *target, *value),
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => self.conditional(*cond, *then, *otherwise, expected),
            ExprKind::Is { expr, ty, binding } => self.is_test(id, *expr, *ty, binding.as_ref()),
            ExprKind::As { expr, ty } => self.cast(*expr, *ty),
            ExprKind::Call { callee, args } => self.call(*callee, args, span),
            ExprKind::Member {
                object,
                name,
                null_safe,
                ..
            } => self.member_value(id, *object, name, *null_safe, span),
            ExprKind::Index { object, index } => self.index(*object, *index, span),
            ExprKind::NewArray {
                element,
                len,
                extra_dims,
            } => self.new_array(*element, *len, *extra_dims),
            ExprKind::Array(elements) => self.array_literal(elements, span, expected),
            ExprKind::New { ty, args, body } => {
                self.new_value(id, *ty, args, body.as_deref(), span, expected)
            }
            ExprKind::Struct {
                name,
                type_args,
                fields,
            } => self.struct_literal(name, type_args, fields, span, expected),
            ExprKind::Switch(switch) => self.switch_expression(switch, span, expected),
            ExprKind::Lambda { params, body } => {
                let unknowns = std::mem::take(&mut self.lambda_unknowns);
                self.lambda(id, params, body, span, &unknowns, expected)
            }
            ExprKind::Error => self.error_ty(),
        }
    }

    fn literal(&mut self, id: ExprId, literal: &Literal, expected: Option<Ty>) -> Ty {
        let span = self.ast[id].span;
        match literal {
            Literal::Int { value, suffix } => {
                self.int_literal(*value as i128, *suffix, expected, span)
            }
            Literal::Float { text, suffix } => {
                let p = if *suffix == lynx_syntax::FloatSuffix::Float {
                    P::Float
                } else {
                    P::Double
                };
                let finite = match p {
                    P::Float => text.parse::<f32>().is_ok_and(f32::is_finite),
                    _ => text.parse::<f64>().is_ok_and(f64::is_finite),
                };
                if !finite {
                    self.error(
                        codes::E0114,
                        span,
                        format!("`{text}` is too large for {}", p.as_str()),
                        "out of range",
                    );
                }
                self.prim(p)
            }
            Literal::Char(_) => self.prim(P::Character),
            Literal::String(_) => self.prim(P::String),
            Literal::Bool(_) => self.prim(P::Boolean),
            Literal::Null => self.out.types.intern(TyKind::Null),
        }
    }

    /// The type of an integer literal with the given value (negative for `-literal`).
    fn int_literal(
        &mut self,
        value: i128,
        suffix: lynx_syntax::IntSuffix,
        expected: Option<Ty>,
        span: Span,
    ) -> Ty {
        let typed = match suffix {
            lynx_syntax::IntSuffix::None => None,
            lynx_syntax::IntSuffix::Long => Some(P::Long),
            lynx_syntax::IntSuffix::Unsigned => Some(P::Uinteger),
            lynx_syntax::IntSuffix::UnsignedLong => Some(P::Ulong),
        };
        if let Some(p) = typed {
            return self.fitting_literal(value, p, span);
        }
        // An unsuffixed literal takes its target's type when the value fits; for a `T?`
        // target, `T`'s.
        let expected = expected.map(|ty| self.inner_of(ty).unwrap_or(ty));
        if let Some(target) = expected.and_then(|ty| self.out.types.primitive(ty)) {
            if int_info(target).is_some_and(|info| info.contains(value))
                || exact_in_float(value, target)
            {
                return self.prim(target);
            }
        }
        self.fitting_literal(value, P::Integer, span)
    }

    fn fitting_literal(&mut self, value: i128, p: P, span: Span) -> Ty {
        let info = int_info(p).expect("integer type");
        if info.contains(value) {
            return self.prim(p);
        }
        let mut diagnostic =
            Diagnostic::error(format!("`{value}` does not fit in `{}`", p.as_str()))
                .with_code(codes::E0114)
                .with_primary(span, range_label(p, info));
        if p == P::Integer && int_info(P::Long).expect("long").contains(value) {
            diagnostic = diagnostic.with_help(format!("add `L` for a `long` literal: `{value}L`"));
        } else if p == P::Integer || p == P::Long {
            diagnostic =
                diagnostic.with_help(format!("add `uL` for a `ulong` literal: `{value}uL`"));
        }
        self.push(diagnostic);
        self.error_ty()
    }

    fn name(&mut self, id: ExprId, name: &Ident) -> Ty {
        let Some(resolution) = self.lookup(&name.name) else {
            self.not_found(name);
            return self.error_ty();
        };
        self.out.resolutions.insert(id, resolution);
        match resolution {
            Resolution::Local(local) => {
                self.note_capture(local);
                let info = &self.out.locals[local.0 as usize];
                let (ty, declared) = (info.ty, info.span);
                if !self.flow.is_assigned(local) {
                    self.push(
                        Diagnostic::error(format!("`{}` is used before it is assigned", name.name))
                            .with_code(codes::E0111)
                            .with_primary(name.span, "may not have a value here")
                            .with_secondary(declared, "declared here without a value"),
                    );
                    // Report once per variable.
                    Flow::set(&mut self.flow.assigned, local);
                }
                match self.inner_of(ty) {
                    Some(inner) if self.is_narrowed(local) => inner,
                    _ => ty,
                }
            }
            Resolution::Global(global) => {
                self.note_global(global);
                let declared = self.out.globals[global.0 as usize].span;
                self.note_use(name.span, declared);
                self.out.globals[global.0 as usize].ty
            }
            Resolution::Field(owner, field) => self.this_field(owner, field, name.span),
            Resolution::EnumConstant(..) => unreachable!("plain names never name enum constants"),
            Resolution::Function(_) | Resolution::Intrinsic(_) | Resolution::Method(_) => {
                self.push(
                    Diagnostic::error(format!("`{}` is a function, not a value", name.name))
                        .with_code(codes::E0118)
                        .with_primary(name.span, "functions can only be called")
                        .with_help(format!("call it: `{}(...)`", name.name)),
                );
                self.error_ty()
            }
        }
    }

    fn unary(&mut self, op: UnaryOp, operand: ExprId, span: Span, expected: Option<Ty>) -> Ty {
        // `-` directly before an integer literal is part of the literal, so the most negative
        // value of each type can be written: `-2147483648`, `-9223372036854775808L`.
        if op == UnaryOp::Neg {
            if let ExprKind::Literal(Literal::Int { value, suffix }) = &self.ast[operand].kind {
                let ty = self.int_literal(-(*value as i128), *suffix, expected, span);
                self.out.expr_types.insert(operand, ty);
                return ty;
            }
        }
        match op {
            UnaryOp::Neg | UnaryOp::Plus => {
                // Pass the hint down: `long x = -3000000000;` types the literal as `long`.
                let ty =
                    self.check_expr(operand, expected.filter(|&ty| self.numeric(ty).is_some()));
                if self.is_error(ty) {
                    return ty;
                }
                match self.numeric(ty) {
                    Some(p)
                        if op == UnaryOp::Neg && int_info(p).is_some_and(|info| !info.signed) =>
                    {
                        self.operator_error(
                            span,
                            "-",
                            &[ty],
                            "an unsigned value cannot be negated",
                        );
                        self.error_ty()
                    }
                    Some(_) => ty,
                    None => {
                        self.operator_error(span, op.as_str(), &[ty], "expected a number");
                        self.error_ty()
                    }
                }
            }
            UnaryOp::Not => {
                let boolean = self.prim(P::Boolean);
                let ty = self.check_expr(operand, Some(boolean));
                if ty != boolean && !self.is_error(ty) {
                    self.operator_error(span, "!", &[ty], "expected a `boolean`");
                    return self.error_ty();
                }
                ty
            }
            UnaryOp::BitNot => {
                let ty = self.check_expr(operand, expected);
                if self.is_error(ty) || self.numeric(ty).is_some_and(is_integer) {
                    return ty;
                }
                self.operator_error(span, "~", &[ty], "expected an integer");
                self.error_ty()
            }
            UnaryOp::PreIncrement | UnaryOp::PreDecrement => self.increment(operand, op.as_str()),
            UnaryOp::Await => self.await_expr(operand, span),
        }
    }

    fn increment(&mut self, operand: ExprId, op: &str) -> Ty {
        let Some(ty) = self.assign_target(operand, true) else {
            return self.error_ty();
        };
        if !self.is_error(ty) && !self.numeric(ty).is_some_and(is_integer) {
            let span = self.ast[operand].span;
            self.operator_error(
                span,
                op,
                &[ty],
                "only integer variables can be incremented or decremented",
            );
            return self.error_ty();
        }
        ty
    }

    fn numeric(&self, ty: Ty) -> Option<P> {
        self.out.types.primitive(ty).filter(|&p| is_numeric(p))
    }

    fn operator_error(&mut self, span: Span, op: &str, operands: &[Ty], label: &str) {
        let shown: Vec<String> = operands.iter().map(|&ty| self.show(ty)).collect();
        self.push(
            Diagnostic::error(format!("cannot apply `{op}` to {}", shown.join(" and ")))
                .with_code(codes::E0104)
                .with_primary(span, label),
        );
    }

    /// True for an unsuffixed integer literal, possibly negated: such an operand is typed
    /// after the other operand, so `b + 1` with `byte b` stays `byte`.
    fn is_adaptable_literal(&self, id: ExprId) -> bool {
        match &self.ast[id].kind {
            ExprKind::Literal(Literal::Int {
                suffix: lynx_syntax::IntSuffix::None,
                ..
            }) => true,
            ExprKind::Unary {
                op: UnaryOp::Neg | UnaryOp::Plus,
                operand,
            } => self.is_adaptable_literal(*operand),
            _ => false,
        }
    }

    fn binary(
        &mut self,
        id: ExprId,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        span: Span,
        expected: Option<Ty>,
    ) -> Ty {
        let boolean = self.prim(P::Boolean);
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let left = self.check_expr(lhs, Some(boolean));
                let saved = self.flow.clone();
                if op == BinaryOp::And {
                    self.assume_true(lhs);
                }
                self.assume_not_null(lhs, op == BinaryOp::And);
                let right = self.check_expr(rhs, Some(boolean));
                self.forget_bindings(lhs, &saved);
                self.flow.nonnull = saved.nonnull.clone();
                if self.is_error(left) || self.is_error(right) {
                    return self.error_ty();
                }
                if left != boolean || right != boolean {
                    self.operator_error(
                        span,
                        op.as_str(),
                        &[left, right],
                        "both sides must be `boolean`",
                    );
                    return self.error_ty();
                }
                return boolean;
            }
            BinaryOp::Coalesce => return self.coalesce(lhs, rhs, expected),
            _ => {}
        }

        let (first, second) = if self.is_adaptable_literal(lhs) && !self.is_adaptable_literal(rhs) {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        let first_ty = self.check_expr(first, None);
        let hint = self.numeric(first_ty).map(|_| first_ty);
        let second_ty = self.check_expr(second, hint);
        let (left, right) = if first == lhs {
            (first_ty, second_ty)
        } else {
            (second_ty, first_ty)
        };
        let result = self.binary_types(op, lhs, rhs, left, right, span);
        self.check_constant_range(id, lhs, rhs, result, span);
        result
    }

    /// Integer constant arithmetic is computed exactly, so it must also fit its type:
    /// `2147483647 + 1` is an error, not a silent wrap. Reported once, at the innermost
    /// expression that goes wrong.
    fn check_constant_range(
        &mut self,
        id: ExprId,
        lhs: ExprId,
        rhs: ExprId,
        result: Ty,
        span: Span,
    ) {
        let Some(info) = self.out.types.primitive(result).and_then(int_info) else {
            return;
        };
        let operand_ok = |checker: &Self, id: ExprId| matches!(consts::eval(checker.ast, id, &|e| checker.lookup_constant(e)), Some(Ok(Const::Int(v))) if info.contains(v));
        if !operand_ok(self, lhs) || !operand_ok(self, rhs) {
            return; // not constant, or the problem is inside an operand and already reported
        }
        let whole = Span::new(span.file, self.ast[lhs].span.start, self.ast[rhs].span.end);
        match consts::eval(self.ast, id, &|e| self.lookup_constant(e)) {
            Some(Err(error)) => self.constant_error(whole, error),
            Some(Ok(Const::Int(value))) if !info.contains(value) => {
                let p = self.out.types.primitive(result).expect("integer type");
                self.push(
                    Diagnostic::error(format!(
                        "constant expression overflows `{}`: the result is {value}",
                        p.as_str()
                    ))
                    .with_code(codes::E0114)
                    .with_primary(whole, range_label(p, info)),
                );
            }
            _ => {}
        }
    }

    /// The result type of `left op right`, recording any implicit conversions of the operands.
    fn binary_types(
        &mut self,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        left: Ty,
        right: Ty,
        span: Span,
    ) -> Ty {
        if self.is_error(left) || self.is_error(right) {
            return self.error_ty();
        }
        let boolean = self.prim(P::Boolean);
        let string = self.prim(P::String);
        let void = self.prim(P::Void);
        let (lp, rp) = (
            self.out.types.primitive(left),
            self.out.types.primitive(right),
        );

        let null = self.out.types.intern(TyKind::Null);
        if op == BinaryOp::Add && (left == string || right == string) {
            // A bare `null` concatenates as the text "null".
            for (operand, ty) in [(lhs, left), (rhs, right)] {
                if ty == null {
                    let string_or_null = self.out.types.nullable(string);
                    self.out.coercions.insert(operand, string_or_null);
                }
            }
            if left == void || right == void {
                self.operator_error(
                    span,
                    "+",
                    &[left, right],
                    "a `void` value cannot be added to a string",
                );
                return self.error_ty();
            }
            return string; // the other operand is converted with toString()
        }

        let common = |checker: &mut Self| -> Option<Ty> {
            let (a, b) = (lp?, rp?);
            if !is_numeric(a) || !is_numeric(b) {
                return None;
            }
            let p = common_numeric(a, b)?;
            let ty = checker.prim(p);
            if left != ty {
                checker.out.coercions.insert(lhs, ty);
            }
            if right != ty {
                checker.out.coercions.insert(rhs, ty);
            }
            Some(ty)
        };
        let mixed_signs = |a: Option<P>, b: Option<P>| {
            a.zip(b).is_some_and(|(a, b)| {
                is_numeric(a) && is_numeric(b) && common_numeric(a, b).is_none()
            })
        };

        let result = match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                common(self)
            }
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                if left == boolean && right == boolean {
                    Some(boolean)
                } else if lp.is_some_and(is_integer) && rp.is_some_and(is_integer) {
                    common(self)
                } else {
                    None
                }
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                if lp.is_some_and(is_integer) && rp.is_some_and(is_integer) {
                    Some(left)
                } else {
                    None
                }
            }
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                if lp == Some(P::Character) && rp == Some(P::Character) {
                    Some(boolean)
                } else {
                    common(self).map(|_| boolean)
                }
            }
            BinaryOp::Eq | BinaryOp::NotEq if left == null || right == null => {
                // `x == null` works for any value; it is always false when `x` is never null.
                let other = if left == null { right } else { left };
                (other != void).then_some(boolean)
            }
            BinaryOp::Eq | BinaryOp::NotEq
                if self.inner_of(left).is_some() || self.inner_of(right).is_some() =>
            {
                // `T?` compares with `T` and `T?`: equal when both are null, or both hold
                // equal values.
                let (inner_left, inner_right) = (
                    self.inner_of(left).unwrap_or(left),
                    self.inner_of(right).unwrap_or(right),
                );
                if inner_left == inner_right {
                    let nullable = self.out.types.nullable(inner_left);
                    for (operand, ty) in [(lhs, left), (rhs, right)] {
                        if ty != nullable {
                            self.out.coercions.insert(operand, nullable);
                        }
                    }
                    Some(boolean)
                } else {
                    None
                }
            }
            BinaryOp::Eq | BinaryOp::NotEq => {
                // Structs compare field by field (Specification §13.2); enums by constant.
                let same_simple = left == right
                    && (matches!(lp, Some(P::Boolean | P::Character | P::String))
                        || matches!(
                            self.out.types.kind(left),
                            TyKind::Struct { .. } | TyKind::Enum { .. } | TyKind::Param { .. }
                        ));
                // References compare by identity when one type converts to the other.
                let related = self.is_heap(left)
                    && self.is_heap(right)
                    && (left == right
                        || self.upcast_distance(left, right).is_some()
                        || self.upcast_distance(right, left).is_some());
                if same_simple || related {
                    Some(boolean)
                } else {
                    common(self).map(|_| boolean)
                }
            }
            BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce => {
                unreachable!("handled by binary()")
            }
        };
        result.unwrap_or_else(|| {
            let label = if mixed_signs(lp, rp) {
                "no type holds every value of both sides; convert one side with `as`"
            } else {
                "these operand types are not supported by this operator"
            };
            self.operator_error(span, op.as_str(), &[left, right], label);
            self.error_ty()
        })
    }

    /// Checks an assignment target and returns its type. Reports non-variables and
    /// assignments to `final` variables.
    fn assign_target(&mut self, target: ExprId, reads: bool) -> Option<Ty> {
        let ast = self.ast;
        let span = ast[target].span;
        let name = match &ast[target].kind {
            ExprKind::Name { name, type_args } if type_args.is_empty() => name,
            ExprKind::Member {
                object,
                name,
                null_safe,
                ..
            } => return self.member_target(target, *object, name, *null_safe, reads),
            ExprKind::This => {
                self.error(
                    codes::E0117,
                    span,
                    "cannot assign to `this`",
                    "assign its fields instead",
                );
                return None;
            }
            ExprKind::Index { object, index } => {
                // Elements of an array, even a `final` one, can always be assigned.
                let ty = self.index(*object, *index, span);
                self.out.expr_types.insert(target, ty);
                return (!self.is_error(ty)).then_some(ty);
            }
            ExprKind::Error => return None,
            _ => {
                self.error(
                    codes::E0117,
                    span,
                    "cannot assign to this expression",
                    "only variables can be assigned",
                );
                return None;
            }
        };
        let Some(resolution) = self.lookup(&name.name) else {
            self.not_found(name);
            return None;
        };
        self.out.resolutions.insert(target, resolution);
        let ty = match resolution {
            Resolution::Local(local) => {
                let info = &self.out.locals[local.0 as usize];
                let (ty, is_final, is_param, declared, depth) = (
                    info.ty,
                    info.is_final,
                    info.is_param,
                    info.span,
                    info.loop_depth,
                );
                if reads && !self.flow.is_assigned(local) {
                    self.push(
                        Diagnostic::error(format!("`{}` is used before it is assigned", name.name))
                            .with_code(codes::E0111)
                            .with_primary(name.span, "may not have a value here")
                            .with_secondary(declared, "declared here without a value"),
                    );
                }
                self.note_capture(local);
                self.out.mutated.insert(local);
                if is_final {
                    let problem = if is_param {
                        Some("is a `final` parameter")
                    } else if self.captured_here(local) {
                        Some("is `final`, and a lambda could run more than once")
                    } else if self.flow.reachable && Flow::get(&self.flow.maybe, local) {
                        Some("is `final` and may already be assigned")
                    } else if self.loop_depth() > depth {
                        Some("is `final` and this loop could assign it more than once")
                    } else {
                        None
                    };
                    if let Some(problem) = problem {
                        self.push(
                            Diagnostic::error(format!(
                                "cannot assign to `{}`: it {problem}",
                                name.name
                            ))
                            .with_code(codes::E0112)
                            .with_primary(name.span, "assigned here")
                            .with_secondary(declared, "declared `final` here"),
                        );
                    }
                }
                Flow::set(&mut self.flow.assigned, local);
                Flow::set(&mut self.flow.maybe, local);
                ty
            }
            Resolution::Global(global) => {
                let info = &self.out.globals[global.0 as usize];
                let (ty, is_final, declared) = (info.ty, info.is_final, info.span);
                // An exported variable is read-only outside its module (Specification §19.3).
                if info.owner.is_none() && self.home(declared.file) != self.current {
                    self.push(
                        Diagnostic::error(format!(
                            "cannot assign to `{}`: it is imported",
                            name.name
                        ))
                        .with_code(codes::E0112)
                        .with_primary(name.span, "assigned here")
                        .with_secondary(declared, "declared in another module")
                        .with_help("only the module that declares a variable can assign it"),
                    );
                    return None;
                }
                if is_final {
                    self.push(
                        Diagnostic::error(format!(
                            "cannot assign to `{}`: it is a `final` top-level variable",
                            name.name
                        ))
                        .with_code(codes::E0112)
                        .with_primary(name.span, "assigned here")
                        .with_secondary(declared, "declared `final` here"),
                    );
                }
                ty
            }
            Resolution::Field(owner, field) => {
                return self.field_target(target, None, owner, field, name, reads);
            }
            Resolution::EnumConstant(..) => unreachable!("plain names never name enum constants"),
            Resolution::Function(_) | Resolution::Intrinsic(_) | Resolution::Method(_) => {
                self.error(
                    codes::E0117,
                    name.span,
                    format!("cannot assign to function `{}`", name.name),
                    "not a variable",
                );
                return None;
            }
        };
        self.out.expr_types.insert(target, ty);
        Some(ty)
    }

    fn assign(&mut self, op: AssignOp, target: ExprId, value: ExprId) -> Ty {
        let span = Span::new(
            self.ast[target].span.file,
            self.ast[target].span.start,
            self.ast[value].span.end,
        );
        if op == AssignOp::Coalesce {
            let _ = span;
            return self.coalesce_assign(target, value);
        }
        let Some(target_ty) = self.assign_target(target, op != AssignOp::Assign) else {
            self.check_expr(value, None);
            return self.error_ty();
        };
        if op == AssignOp::Assign {
            let value_ty = self.check_expr(value, Some(target_ty));
            self.coerce(value, target_ty, "the variable's type");
            self.after_assignment(target, !self.may_be_null(value_ty));
            return target_ty;
        }

        let binary_op = match op {
            AssignOp::Add => BinaryOp::Add,
            AssignOp::Sub => BinaryOp::Sub,
            AssignOp::Mul => BinaryOp::Mul,
            AssignOp::Div => BinaryOp::Div,
            AssignOp::Rem => BinaryOp::Rem,
            AssignOp::BitAnd => BinaryOp::BitAnd,
            AssignOp::BitOr => BinaryOp::BitOr,
            AssignOp::BitXor => BinaryOp::BitXor,
            AssignOp::Shl => BinaryOp::Shl,
            AssignOp::Shr => BinaryOp::Shr,
            AssignOp::Assign | AssignOp::Coalesce => unreachable!("handled above"),
        };
        let hint = self.numeric(target_ty).map(|_| target_ty);
        let value_ty = self.check_expr(value, hint);
        let result = self.binary_types(binary_op, target, value, target_ty, value_ty, span);
        // The target itself is never converted; only the value is.
        self.out.coercions.remove(&target);
        if !self.is_error(result) && result != target_ty {
            let p = (
                self.out.types.primitive(result),
                self.out.types.primitive(target_ty),
            );
            if !p.0.zip(p.1).is_some_and(|(r, t)| widens(r, t)) {
                self.push(
                    Diagnostic::error(format!(
                        "`{}` produces {}, which does not fit back into {}",
                        op.as_str(),
                        self.show(result),
                        self.show(target_ty)
                    ))
                    .with_code(codes::E0103)
                    .with_primary(span, "mismatched types")
                    .with_help("convert the right-hand side with `as` first"),
                );
            }
        }
        target_ty
    }

    fn conditional(
        &mut self,
        cond: ExprId,
        then: ExprId,
        otherwise: ExprId,
        expected: Option<Ty>,
    ) -> Ty {
        self.condition(cond);
        let saved = self.flow.clone();
        self.assume_true(cond);
        self.assume_not_null(cond, true);
        if let Some(expected) = expected {
            self.check_expr(then, Some(expected));
            self.forget_bindings(cond, &saved);
            self.flow.nonnull = saved.nonnull.clone();
            self.assume_not_null(cond, false);
            self.check_expr(otherwise, Some(expected));
            let then_ok = self.coerce(then, expected, "the expected type");
            let otherwise_ok = self.coerce(otherwise, expected, "the expected type");
            return if then_ok && otherwise_ok {
                expected
            } else {
                self.error_ty()
            };
        }
        let then_ty = self.check_expr(then, None);
        self.forget_bindings(cond, &saved);
        self.flow.nonnull = saved.nonnull.clone();
        self.assume_not_null(cond, false);
        let hint = self.numeric(then_ty).map(|_| then_ty);
        let otherwise_ty = self.check_expr(otherwise, hint);
        if self.is_error(then_ty) || self.is_error(otherwise_ty) {
            return self.error_ty();
        }
        if then_ty == otherwise_ty {
            return then_ty;
        }
        let common = self
            .numeric(then_ty)
            .zip(self.numeric(otherwise_ty))
            .and_then(|(a, b)| common_numeric(a, b));
        for (sub, sup) in [(then_ty, otherwise_ty), (otherwise_ty, then_ty)] {
            if self.upcast_distance(sub, sup).is_some() {
                let expr = if sub == then_ty { then } else { otherwise };
                self.out.coercions.insert(expr, sup);
                return sup;
            }
        }
        match common {
            Some(p) => {
                let ty = self.prim(p);
                for (expr, expr_ty) in [(then, then_ty), (otherwise, otherwise_ty)] {
                    if expr_ty != ty {
                        self.out.coercions.insert(expr, ty);
                    }
                }
                ty
            }
            None => {
                let span = self.ast[otherwise].span;
                self.push(
                    Diagnostic::error(format!(
                        "the branches of `? :` have different types: {} and {}",
                        self.show(then_ty),
                        self.show(otherwise_ty)
                    ))
                    .with_code(codes::E0103)
                    .with_primary(span, "mismatched types"),
                );
                self.error_ty()
            }
        }
    }

    fn cast(&mut self, expr: ExprId, target: TypeId) -> Ty {
        let from = self.check_expr(expr, None);
        let to = self.resolve_type(target);
        if self.is_error(from) || self.is_error(to) {
            return self.error_ty();
        }
        if self.may_be_null(from) {
            self.push(
                Diagnostic::error(format!(
                    "cannot use `as` on {}, which may be null",
                    self.show(from)
                ))
                .with_code(codes::E0136)
                .with_primary(self.ast[expr].span, "may be null")
                .with_help("check it with `is` or `!= null` first, or use `!!`"),
            );
            return self.error_ty();
        }
        if self.def_of(from).is_some() || self.def_of(to).is_some() {
            let span = Span::new(
                self.ast[expr].span.file,
                self.ast[expr].span.start,
                self.ast[target].span.end,
            );
            return if self.type_test(from, to, span, "`as`") {
                to
            } else {
                self.error_ty()
            };
        }
        let allowed = self
            .out
            .types
            .primitive(from)
            .zip(self.out.types.primitive(to))
            .is_some_and(|(f, t)| as_allowed(f, t));
        if !allowed {
            let span = Span::new(
                self.ast[expr].span.file,
                self.ast[expr].span.start,
                self.ast[target].span.end,
            );
            self.push(
                Diagnostic::error(format!("cannot convert {} to {} with `as`", self.show(from), self.show(to)))
                    .with_code(codes::E0120)
                    .with_primary(span, "invalid conversion")
                    .with_note("`as` converts between numeric types, and between `character` and integer types"),
            );
            return self.error_ty();
        }
        to
    }

    fn call(&mut self, callee: ExprId, args: &[ExprId], span: Span) -> Ty {
        let ast = self.ast;
        let (name, explicit) = match &ast[callee].kind {
            ExprKind::Name { name, type_args } => (name, type_args.as_slice()),
            ExprKind::Member {
                object,
                name,
                null_safe,
                ..
            } => {
                return self.method_call(callee, *object, name, *null_safe, args, span);
            }
            ExprKind::This => return self.constructor_call(callee, false, args, span),
            ExprKind::Super => return self.constructor_call(callee, true, args, span),
            _ => {
                self.check_expr(callee, None);
                self.error(
                    codes::E0118,
                    ast[callee].span,
                    "this expression cannot be called",
                    "not a function",
                );
                return self.error_ty();
            }
        };
        let core_intrinsic = match name.name.as_str() {
            "writeText" => Some(Intrinsic::Print),
            "writeLine" => Some(Intrinsic::Println),
            "printError" => Some(Intrinsic::PrintError),
            "uncheckedValue" => Some(Intrinsic::UncheckedValue),
            "copyArray" => Some(Intrinsic::CopyArray),
            "clearElement" => Some(Intrinsic::ClearElement),
            "typeName" => Some(Intrinsic::TypeName),
            "stackTrace" => Some(Intrinsic::StackTrace),
            _ => None,
        };
        if let Some(intrinsic) = core_intrinsic.filter(|_| self.library.contains(&name.span.file)) {
            self.out
                .resolutions
                .insert(callee, Resolution::Intrinsic(intrinsic));
            return self.intrinsic_call(intrinsic, name, args, span);
        }
        let Some(resolution) = self.lookup(&name.name) else {
            self.not_found(name);
            for &arg in args {
                self.check_expr(arg, None);
            }
            return self.error_ty();
        };
        if !explicit.is_empty() && !matches!(resolution, Resolution::Function(_)) {
            self.error(
                codes::E0141,
                name.span,
                format!("`{}` takes no type arguments", name.name),
                "only generic functions do",
            );
        }
        match resolution {
            Resolution::Local(_) | Resolution::Global(_) | Resolution::Field(..) => {
                self.push(
                    Diagnostic::error(format!("`{}` is a variable, not a function", name.name))
                        .with_code(codes::E0118)
                        .with_primary(name.span, "cannot be called")
                        .with_note("calling functional interfaces arrives in Phase 12"),
                );
                self.error_ty()
            }
            Resolution::Intrinsic(intrinsic) => {
                self.out.resolutions.insert(callee, resolution);
                self.intrinsic_call(intrinsic, name, args, span)
            }
            Resolution::Method(_) | Resolution::EnumConstant(..) => {
                unreachable!("plain names never resolve to methods or enum constants")
            }
            Resolution::Function(function) => {
                let (overloads, receiver) = match self.out.functions[function.0 as usize].owner {
                    Some(_) => {
                        let here = self
                            .context
                            .as_ref()
                            .expect("methods by name are in a type")
                            .id;
                        (
                            self.method_overloads(here, &name.name),
                            Some(self.out.defs[here.0 as usize].ty),
                        )
                    }
                    None => match self.top_level(&name.name) {
                        Some(modules::Entity::Functions(overloads)) => (overloads, None),
                        _ => unreachable!("functions resolve through the overload set"),
                    },
                };
                let ret =
                    self.overloaded_call(callee, name, &overloads, args, span, receiver, explicit);
                self.check_chosen_access(callee, name);
                if let Some(&Resolution::Function(chosen)) = self.out.resolutions.get(&callee) {
                    if self.out.functions[chosen.0 as usize].kind == FnKind::Method {
                        self.implicit_this(name);
                    }
                }
                ret
            }
        }
    }

    fn unknown_method(&mut self, receiver: P, name: &Ident) {
        let methods = BuiltinMethod::of(receiver);
        let mut diagnostic = Diagnostic::error(format!(
            "`{}` has no method `{}`",
            receiver.as_str(),
            name.name
        ))
        .with_code(codes::E0124)
        .with_primary(name.span, "unknown method");
        if let Some(suggestion) = suggest(&name.name, methods.iter().map(|(n, _)| *n)) {
            diagnostic = diagnostic.with_help(format!("did you mean `{suggestion}`?"));
        } else if receiver == P::String {
            diagnostic = diagnostic.with_note(
                "string methods: length, isEmpty, trim, toUpperCase, toLowerCase, contains, startsWith, \
                 endsWith, indexOf, substring, chars, compareTo, hashCode, equals, toString",
            );
        }
        self.push(diagnostic);
    }

    fn intrinsic_call(
        &mut self,
        intrinsic: Intrinsic,
        name: &Ident,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        if intrinsic == Intrinsic::UncheckedValue {
            let [value] = args else {
                self.error(
                    codes::E0106,
                    span,
                    "`uncheckedValue` takes 1 argument",
                    "wrong number of arguments",
                );
                self.check_args(args);
                return self.error_ty();
            };
            let ty = self.check_expr(*value, None);
            return self.inner_of(ty).unwrap_or(ty);
        }
        let (min, max) = match intrinsic {
            Intrinsic::Print | Intrinsic::Println | Intrinsic::PrintError | Intrinsic::TypeName => {
                (1, 1)
            }
            Intrinsic::StackTrace | Intrinsic::UncheckedValue => (0, 0),
            Intrinsic::CopyArray => (5, 5),
            Intrinsic::ClearElement => (2, 2),
        };
        if args.len() < min || args.len() > max {
            let expected = if min == max {
                format!("{min} argument")
            } else {
                format!("{min} or {max} arguments")
            };
            self.error(
                codes::E0106,
                span,
                format!(
                    "`{}` takes {expected}, but {} were given",
                    name.name,
                    args.len()
                ),
                "wrong number of arguments",
            );
        }
        for &arg in args {
            let ty = self.check_expr(arg, None);
            // A bare `null` prints as "null".
            if matches!(self.out.types.kind(ty), TyKind::Null) {
                let string = self.prim(P::String);
                let nullable = self.out.types.nullable(string);
                self.out.coercions.insert(arg, nullable);
            }
            if self.out.types.is(ty, P::Void) {
                self.error(
                    codes::E0103,
                    self.ast[arg].span,
                    "cannot print a `void` value",
                    "this expression has no value",
                );
            }
        }
        match intrinsic {
            Intrinsic::TypeName | Intrinsic::StackTrace => self.prim(P::String),
            _ => self.prim(P::Void),
        }
    }

    /// Overload resolution (Specification §10.3): an exact match beats an implicit
    /// conversion; if no single candidate is best, the call is ambiguous.
    /// Picks an overload and checks the arguments against it. `receiver` is the type whose
    /// member is called (or whose constructor runs), giving the owner's type arguments;
    /// `explicit` holds type arguments written at the call, as in `max<string>(a, b)`.
    #[allow(clippy::too_many_arguments)]
    fn overloaded_call(
        &mut self,
        callee: ExprId,
        name: &Ident,
        overloads: &[FnId],
        args: &[ExprId],
        span: Span,
        receiver: Option<Ty>,
        explicit: &[TypeId],
    ) -> Ty {
        let explicit: Vec<Ty> = explicit.iter().map(|&t| self.resolve_type(t)).collect();
        // `new Box<>(...)` infers the class's type arguments too.
        let infer_owner = std::mem::take(&mut self.infer_owner);
        // Unsuffixed integer constants are typed by the chosen parameter, so `f(5)` can call
        // `f(byte)`; lambdas are typed by it too, and their parameter count picks it.
        // Everything else is typed on its own first.
        let mut natural: Vec<Option<Ty>> = Vec::new();
        let mut literal_values: Vec<Option<i128>> = Vec::new();
        let mut lambda_params: Vec<Option<usize>> = args
            .iter()
            .map(|&arg| match &self.ast[arg].kind {
                ExprKind::Lambda { params, .. } => Some(params.len()),
                _ => None,
            })
            .collect();
        for (i, &arg) in args.iter().enumerate() {
            if lambda_params[i].is_some() {
                natural.push(None);
                literal_values.push(None);
            } else if self.is_adaptable_literal(arg) {
                natural.push(None);
                literal_values.push(
                    consts::eval(self.ast, arg, &|_| None).and_then(|r| match r {
                        Ok(Const::Int(v)) => Some(v),
                        _ => None,
                    }),
                );
            } else {
                natural.push(Some(self.check_expr(arg, None)));
                literal_values.push(None);
            }
        }

        let candidates: Vec<FnId> = overloads
            .iter()
            .copied()
            .filter(|&f| self.out.functions[f.0 as usize].params.len() == args.len())
            .collect();
        // Each candidate's parameter types with type arguments applied, or why it has none.
        let mut instances: HashMap<FnId, Result<(Vec<Ty>, TypeMap), String>> = HashMap::new();
        for &f in &candidates {
            let instance = self.instantiate_candidate(
                f,
                receiver,
                &explicit,
                infer_owner,
                &natural,
                &literal_values,
            );
            instances.insert(f, instance);
        }
        // Type arguments that only lambdas can decide: with one candidate, check each lambda
        // against what is known, then learn the rest from its body.
        if let [only] = candidates.as_slice() {
            if instances[only].is_err() && lambda_params.iter().any(Option::is_some) {
                let (partial, unknowns) = self.partial_instance(
                    *only,
                    receiver,
                    &explicit,
                    infer_owner,
                    &natural,
                    &literal_values,
                );
                for (i, &arg) in args.iter().enumerate() {
                    if lambda_params[i].is_none() {
                        continue;
                    }
                    let param = self.out.functions[only.0 as usize].params[i];
                    let target = self.subst(param, &partial);
                    self.lambda_unknowns = unknowns.clone();
                    let ty = self.check_expr(arg, Some(target));
                    self.lambda_unknowns.clear();
                    natural[i] = Some(ty);
                    lambda_params[i] = None;
                }
                let instance = self.instantiate_candidate(
                    *only,
                    receiver,
                    &explicit,
                    infer_owner,
                    &natural,
                    &literal_values,
                );
                instances.insert(*only, instance);
            }
        }
        let costs = |checker: &Self, f: FnId| -> Option<Vec<u8>> {
            let params = &instances[&f].as_ref().ok()?.0;
            params
                .iter()
                .enumerate()
                .map(|(i, &param)| {
                    if checker.is_error(param) {
                        return Some(0);
                    }
                    let param_p = checker.out.types.primitive(param);
                    if let Some(count) = lambda_params[i] {
                        let target = checker.inner_of(param).unwrap_or(param);
                        let TyKind::Interface { id, .. } = checker.out.types.kind(target) else {
                            return None;
                        };
                        let method = checker.functional_method(DefId(*id)).ok()?;
                        let takes = checker.out.functions[method.0 as usize].params.len();
                        return (takes == count).then_some(0);
                    }
                    match (natural[i], literal_values[i]) {
                        (None, Some(value)) => {
                            let p = param_p?;
                            if p == P::Integer
                                && int_info(p).is_some_and(|info| info.contains(value))
                            {
                                Some(0)
                            } else if int_info(p).is_some_and(|info| info.contains(value))
                                || exact_in_float(value, p)
                            {
                                Some(conversion_cost(p))
                            } else {
                                None
                            }
                        }
                        (None, None) => Some(0), // malformed literal; reported when checked
                        (Some(ty), _) if ty == param || checker.is_error(ty) => Some(0),
                        (Some(ty), _) if checker.inner_of(param).is_some() => {
                            let inner = checker.inner_of(param).expect("nullable");
                            let from = checker.inner_of(ty).unwrap_or(ty);
                            let is_null = matches!(checker.out.types.kind(ty), TyKind::Null);
                            (is_null || from == inner || checker.converts(from, inner)).then_some(1)
                        }
                        (Some(ty), _) if checker.upcast_distance(ty, param).is_some() => checker
                            .upcast_distance(ty, param)
                            .map(|d| d.saturating_add(1)),
                        (Some(ty), _) => {
                            let (from, to) = (checker.out.types.primitive(ty)?, param_p?);
                            if widens(from, to) {
                                Some(conversion_cost(to))
                            } else {
                                None
                            }
                        }
                    }
                })
                .collect()
        };

        let applicable: Vec<(FnId, Vec<u8>)> = candidates
            .iter()
            .filter_map(|&f| costs(self, f).map(|c| (f, c)))
            .collect();
        let chosen = if applicable.is_empty() {
            if let [only] = candidates.as_slice() {
                Some(*only) // check the arguments against it for precise errors
            } else {
                self.no_matching_overload(name, overloads, args, &natural, span);
                // Lambdas without a target would only add errors.
                let error = self.error_ty();
                for (i, &arg) in args.iter().enumerate() {
                    if lambda_params[i].is_some() {
                        self.out.expr_types.insert(arg, error);
                    }
                }
                None
            }
        } else {
            let mut best: Vec<FnId> = applicable
                .iter()
                .filter(|(_, mine)| {
                    !applicable.iter().any(|(_, other)| {
                        other.iter().zip(mine).all(|(o, m)| o <= m)
                            && other.iter().zip(mine).any(|(o, m)| o < m)
                    })
                })
                .map(|(f, _)| *f)
                .collect();
            // A function that is not generic beats a generic one that matches as well.
            let plain: Vec<FnId> = best
                .iter()
                .copied()
                .filter(|&f| self.out.functions[f.0 as usize].type_params.is_empty())
                .collect();
            if plain.len() == 1 && best.len() > 1 {
                best = plain;
            }
            if let [single] = best.as_slice() {
                Some(*single)
            } else {
                let mut diagnostic =
                    Diagnostic::error(format!("call to `{}` is ambiguous", name.name))
                        .with_code(codes::E0107)
                        .with_primary(span, "more than one overload matches equally well");
                for &f in &best {
                    let signature = self.signature(f);
                    diagnostic = diagnostic.with_secondary(
                        self.out.functions[f.0 as usize].span,
                        format!("could be `{signature}`"),
                    );
                }
                self.push(
                    diagnostic.with_help("convert an argument with `as` to choose an overload"),
                );
                None
            }
        };

        let Some(chosen) = chosen else {
            for (i, &arg) in args.iter().enumerate() {
                if natural[i].is_none() && lambda_params[i].is_none() {
                    self.check_expr(arg, None);
                }
            }
            return self.error_ty();
        };
        self.out
            .resolutions
            .insert(callee, Resolution::Function(chosen));
        self.note_function(chosen);
        let declared = self.out.functions[chosen.0 as usize].span;
        self.note_use(name.span, declared);
        let (params, map) = match instances.remove(&chosen).expect("a candidate") {
            Ok(instance) => instance,
            Err(reason) => {
                self.push(
                    Diagnostic::error(format!(
                        "cannot infer the type arguments of `{}`",
                        name.name
                    ))
                    .with_code(codes::E0142)
                    .with_primary(span, reason)
                    .with_help(format!("write them: `{}<...>(...)`", name.name)),
                );
                self.check_args(args);
                return self.error_ty();
            }
        };
        if !map.is_empty() {
            // The owner's type arguments were checked where its type was written.
            let own = &self.out.functions[chosen.0 as usize].type_params;
            let own_args: TypeMap = map
                .iter()
                .copied()
                .filter(|(p, _)| own.contains(p))
                .collect();
            self.check_args_bounds(&own_args, span);
            let values: Vec<Ty> = map.iter().map(|&(_, t)| t).collect();
            self.out.type_args.insert(callee, values);
        }
        for (i, (&arg, &param)) in args.iter().zip(&params).enumerate() {
            if natural[i].is_none() {
                self.check_expr(arg, Some(param));
            }
            self.coerce(arg, param, "the parameter's type");
        }
        let ret = self.out.functions[chosen.0 as usize].ret;
        self.subst(ret, &map)
    }

    /// The type arguments known for a candidate without its lambdas, and those still unknown.
    fn partial_instance(
        &mut self,
        f: FnId,
        receiver: Option<Ty>,
        explicit: &[Ty],
        infer_owner: bool,
        natural: &[Option<Ty>],
        literal_values: &[Option<i128>],
    ) -> (TypeMap, Vec<u32>) {
        let sig = &self.out.functions[f.0 as usize];
        let (owner, kind, own, params) = (
            sig.owner,
            sig.kind,
            sig.type_params.clone(),
            sig.params.clone(),
        );
        let mut map: TypeMap = Vec::new();
        let mut unknowns: Vec<u32> = Vec::new();
        if let (Some(owner), Some(receiver)) = (owner, receiver) {
            if kind != FnKind::Static {
                if infer_owner {
                    unknowns.extend(self.out.defs[owner.0 as usize].type_params.iter().copied());
                } else {
                    map = self.owner_map(receiver, owner);
                }
            }
        }
        if explicit.len() == own.len() && !explicit.is_empty() {
            map.extend(own.iter().copied().zip(explicit.iter().copied()));
        } else {
            unknowns.extend(own.iter().copied());
        }
        let mut found: TypeMap = Vec::new();
        for (i, &param) in params.iter().enumerate() {
            let param = self.subst(param, &map);
            if let Some(arg) = natural[i] {
                self.unify(param, arg, &unknowns, &mut found);
            } else if let Some(value) = literal_values[i] {
                let integer = if int_info(P::Integer).is_some_and(|info| info.contains(value)) {
                    self.prim(P::Integer)
                } else {
                    self.prim(P::Long)
                };
                self.unify(param, integer, &unknowns, &mut found);
            }
        }
        unknowns.retain(|u| !found.iter().any(|(p, _)| p == u));
        map.extend(found);
        (map, unknowns)
    }

    /// A candidate's parameter types with its type arguments: the owner's, from `receiver`
    /// (or inferred, for `new Box<>(...)`), then its own, written or inferred.
    fn instantiate_candidate(
        &mut self,
        f: FnId,
        receiver: Option<Ty>,
        explicit: &[Ty],
        infer_owner: bool,
        natural: &[Option<Ty>],
        literal_values: &[Option<i128>],
    ) -> Result<(Vec<Ty>, TypeMap), String> {
        let sig = &self.out.functions[f.0 as usize];
        let (owner, kind, own, params) = (
            sig.owner,
            sig.kind,
            sig.type_params.clone(),
            sig.params.clone(),
        );
        let mut map: TypeMap = Vec::new();
        let mut unknowns: Vec<u32> = Vec::new();
        if let (Some(owner), Some(receiver)) = (owner, receiver) {
            if kind != FnKind::Static {
                if infer_owner {
                    unknowns.extend(self.out.defs[owner.0 as usize].type_params.iter().copied());
                } else {
                    map = self.owner_map(receiver, owner);
                }
            }
        }
        if !explicit.is_empty() {
            if explicit.len() != own.len() {
                return Err(format!(
                    "`{}` takes {} type argument{}",
                    self.out.functions[f.0 as usize].name,
                    own.len(),
                    if own.len() == 1 { "" } else { "s" }
                ));
            }
            map.extend(own.iter().copied().zip(explicit.iter().copied()));
        } else {
            unknowns.extend(own.iter().copied());
        }
        if !unknowns.is_empty() {
            let mut found: TypeMap = Vec::new();
            let known: Vec<Ty> = params.iter().map(|&p| self.subst(p, &map)).collect();
            for (i, &param) in known.iter().enumerate() {
                if let Some(arg) = natural[i] {
                    if !self.unify(param, arg, &unknowns, &mut found) {
                        let shown = found
                            .iter()
                            .find(|(p, _)| unknowns.contains(p) && self.out.types.has_params(param))
                            .map(|&(p, t)| {
                                format!(
                                    "`{}` could be {} or {}",
                                    self.out.type_params[p as usize].name,
                                    self.show(t),
                                    self.show(arg)
                                )
                            })
                            .unwrap_or_else(|| "the arguments disagree".to_string());
                        return Err(shown);
                    }
                }
            }
            // An integer constant passed as `T` makes `T` an `integer` (or `long`), unless
            // another argument already made it a number, which the constant then becomes.
            for (i, &param) in known.iter().enumerate() {
                if let (None, Some(value)) = (natural[i], literal_values[i]) {
                    let integer = if int_info(P::Integer).is_some_and(|info| info.contains(value)) {
                        self.prim(P::Integer)
                    } else {
                        self.prim(P::Long)
                    };
                    let mut attempt = found.clone();
                    if self.unify(param, integer, &unknowns, &mut attempt) {
                        // Keep a type the other arguments chose: `f(aByte, 3)` stays `byte`.
                        for (p, t) in attempt {
                            if !found.iter().any(|(q, _)| *q == p) {
                                found.push((p, t));
                            }
                        }
                    } else if let TyKind::Param { id, .. } = self.out.types.kind(param).clone() {
                        let known = found.iter().find(|(p, _)| *p == id).map(|&(_, t)| t);
                        if let Some(known) = known.filter(|&t| {
                            self.out
                                .types
                                .primitive(t)
                                .is_none_or(|p| !crate::types::is_numeric(p))
                        }) {
                            return Err(format!(
                                "`{}` could be {} or {}",
                                self.out.type_params[id as usize].name,
                                self.show(known),
                                self.show(integer)
                            ));
                        }
                    }
                }
            }
            let has_error = natural.iter().flatten().any(|&t| self.is_error(t));
            let has_null = natural
                .iter()
                .flatten()
                .any(|&t| matches!(self.out.types.kind(t), TyKind::Null));
            for &unknown in &unknowns {
                match found.iter().find(|(p, _)| *p == unknown) {
                    Some(&(p, t)) if self.out.types.is(t, P::Void) => {
                        let _ = p;
                        return Err("`void` has no values to pass".to_string());
                    }
                    Some(&pair) => map.push(pair),
                    // An argument that failed to check was reported already.
                    None if has_error => {
                        let error = self.error_ty();
                        map.push((unknown, error));
                    }
                    // Only `null` was passed: `T` is `Object?`, like any nullable object.
                    None if has_null => {
                        let object = self.out.defs[classes::OBJECT.0 as usize].ty;
                        let nullable = self.out.types.nullable(object);
                        map.push((unknown, nullable));
                    }
                    None => {
                        return Err(format!(
                            "nothing here says what `{}` is",
                            self.out.type_params[unknown as usize].name
                        ));
                    }
                }
            }
        }
        // The owner's type arguments come first, then the function's own.
        let order: Vec<u32> = owner
            .filter(|_| kind != FnKind::Static)
            .map(|o| self.out.defs[o.0 as usize].type_params.clone())
            .unwrap_or_default()
            .into_iter()
            .chain(own)
            .collect();
        map.sort_by_key(|(p, _)| order.iter().position(|q| q == p));
        let params = params.iter().map(|&p| self.subst(p, &map)).collect();
        Ok((params, map))
    }

    fn signature(&self, f: FnId) -> String {
        let sig = &self.out.functions[f.0 as usize];
        let params: Vec<String> = sig
            .params
            .iter()
            .map(|&p| self.out.types.display(p))
            .collect();
        format!("{}({})", sig.name, params.join(", "))
    }

    fn no_matching_overload(
        &mut self,
        name: &Ident,
        overloads: &[FnId],
        args: &[ExprId],
        natural: &[Option<Ty>],
        span: Span,
    ) {
        let shown: Vec<String> = natural
            .iter()
            .zip(args)
            .map(|(ty, &arg)| match ty {
                Some(ty) => self.out.types.display(*ty),
                None if matches!(self.ast[arg].kind, ExprKind::Lambda { .. }) => {
                    "lambda".to_string()
                }
                None => "integer".to_string(),
            })
            .collect();
        let mut diagnostic = Diagnostic::error(format!(
            "no overload of `{}` takes ({})",
            name.name,
            shown.join(", ")
        ))
        .with_code(codes::E0106)
        .with_primary(
            span,
            format!(
                "called with {} argument{}",
                args.len(),
                if args.len() == 1 { "" } else { "s" }
            ),
        );
        for &f in overloads {
            let signature = self.signature(f);
            diagnostic = diagnostic.with_secondary(
                self.out.functions[f.0 as usize].span,
                format!("candidate: `{signature}`"),
            );
        }
        self.push(diagnostic);
    }

    /// The constant value of an already-checked expression, if it is one.
    fn constant(&self, expr: ExprId) -> Option<Const> {
        consts::eval(self.ast, expr, &|id| self.lookup_constant(id))?.ok()
    }

    /// Checks that the already-typed `expr` can be used where `target` is required,
    /// recording an implicit conversion if needed. Reports and returns `false` if not.
    fn coerce(&mut self, expr: ExprId, target: Ty, context: &str) -> bool {
        let actual = *self
            .out
            .expr_types
            .get(&expr)
            .expect("expression was checked");
        if actual == target || self.is_error(actual) || self.is_error(target) {
            return true;
        }
        let span = self.ast[expr].span;
        let (from, to) = (
            self.out.types.primitive(actual),
            self.out.types.primitive(target),
        );

        // A class converts to its superclasses.
        if self.upcast_distance(actual, target).is_some() {
            self.out.coercions.insert(expr, target);
            return true;
        }
        // `null` and every `T` convert to `T?` (Specification §7.1), as do values that
        // convert to `T`, and `S?` when `S` converts to `T`.
        if let TyKind::Nullable(inner) = self.out.types.kind(target).clone() {
            let from = self.inner_of(actual).unwrap_or(actual);
            if matches!(self.out.types.kind(actual), TyKind::Null) || self.converts(from, inner) {
                self.out.coercions.insert(expr, target);
                return true;
            }
        }
        if matches!(self.out.types.kind(actual), TyKind::Null) {
            self.push(
                Diagnostic::error(format!("{} cannot be null", self.show(target)))
                    .with_code(codes::E0136)
                    .with_primary(span, format!("this does not match {context}"))
                    .with_help(format!(
                        "make the type nullable: `{}?`",
                        self.out.types.display(target)
                    )),
            );
            return false;
        }
        if let Some(inner) = self.inner_of(actual) {
            if self.converts(inner, target) {
                self.push(
                    Diagnostic::error(format!(
                        "expected {}, found {}, which may be null",
                        self.show(target),
                        self.show(actual)
                    ))
                    .with_code(codes::E0136)
                    .with_primary(span, format!("this does not match {context}"))
                    .with_help("check it with `!= null` first, or use `??` or `!!`"),
                );
                return false;
            }
        }
        if let (Some(from), Some(to)) = (from, to) {
            if widens(from, to) {
                self.out.coercions.insert(expr, target);
                return true;
            }
            // Integer constants convert to any type that holds their value (C#-style).
            if from == P::Integer {
                match consts::eval(self.ast, expr, &|id| self.lookup_constant(id)) {
                    Some(Ok(Const::Int(value))) => {
                        if int_info(to).is_some_and(|info| info.contains(value))
                            || exact_in_float(value, to)
                        {
                            self.out.coercions.insert(expr, target);
                            return true;
                        }
                        if let Some(info) = int_info(to) {
                            self.push(
                                Diagnostic::error(format!(
                                    "`{value}` does not fit in `{}`",
                                    to.as_str()
                                ))
                                .with_code(codes::E0114)
                                .with_primary(span, range_label(to, info)),
                            );
                            return false;
                        }
                    }
                    Some(Err(error)) => {
                        self.constant_error(span, error);
                        return false;
                    }
                    _ => {}
                }
            }
        }

        let mut diagnostic = Diagnostic::error(format!(
            "expected {}, found {}",
            self.show(target),
            self.show(actual)
        ))
        .with_code(codes::E0103)
        .with_primary(span, format!("this does not match {context}"));
        if from.zip(to).is_some_and(|(f, t)| as_allowed(f, t)) {
            diagnostic = diagnostic.with_help(format!(
                "convert explicitly if the value is known to fit: `... as {}`",
                to.expect("primitive").as_str()
            ));
        }
        self.push(diagnostic);
        false
    }

    fn lookup_constant(&self, id: ExprId) -> Option<Const> {
        match self.out.resolutions.get(&id)? {
            Resolution::Local(local) => self.out.locals[local.0 as usize].constant.clone(),
            Resolution::Global(global) => self.out.globals[global.0 as usize].constant.clone(),
            _ => None,
        }
    }

    fn constant_error(&mut self, span: Span, error: ConstError) {
        let (message, label) = match error {
            ConstError::DivisionByZero => (
                "division by zero in a constant expression",
                "this always divides by zero",
            ),
            ConstError::Overflow => ("constant expression overflows", "the result is too large"),
        };
        self.error(codes::E0115, span, message, label);
    }
}

/// Cost of an implicit conversion to `to` during overload resolution: converting to a
/// smaller type is better, so `byte` picks `f(integer)` over `f(long)` and `f(double)`.
fn conversion_cost(to: P) -> u8 {
    const ORDER: [P; 12] = [
        P::Byte,
        P::Ubyte,
        P::Short,
        P::Ushort,
        P::Integer,
        P::Uinteger,
        P::Long,
        P::Ulong,
        P::Isize,
        P::Usize,
        P::Float,
        P::Double,
    ];
    1 + ORDER.iter().position(|&p| p == to).unwrap_or(ORDER.len()) as u8
}

fn type_decl_name(decl: &Decl) -> Option<&Ident> {
    match decl {
        Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => Some(&d.name),
        Decl::Enum(e) => Some(&e.name),
        Decl::Annotation(a) => Some(&a.name),
        Decl::Function(_) | Decl::Variable(_) => None,
    }
}

/// An integer constant converts implicitly to `float` or `double` when it is exactly
/// representable (Specification §4.2).
fn exact_in_float(value: i128, p: P) -> bool {
    let limit: i128 = match p {
        P::Float => 1 << 24,
        P::Double => 1 << 53,
        _ => return false,
    };
    is_float(p) && value.abs() <= limit
}

fn range_label(p: P, info: IntInfo) -> String {
    format!("`{}` holds {} to {}", p.as_str(), info.min(), info.max())
}

/// The closest candidate within a few typos of `name`, for "did you mean" help.
fn suggest<'c>(name: &str, candidates: impl Iterator<Item = &'c str>) -> Option<&'c str> {
    candidates
        .filter(|&candidate| candidate != name)
        .map(|candidate| (edit_distance(candidate, name), candidate))
        // About one typo per three characters; a swapped pair counts as two.
        .filter(|&(distance, candidate)| distance <= candidate.len().max(name.len()).div_ceil(3))
        .min()
        .map(|(_, candidate)| candidate)
}

/// Levenshtein distance, for "did you mean" suggestions.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, &cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::edit_distance;

    #[test]
    fn suggestions() {
        use super::suggest;
        let names = ["count", "total", "println"];
        assert_eq!(suggest("cuont", names.into_iter()), Some("count"));
        assert_eq!(suggest("prinln", names.into_iter()), Some("println"));
        assert_eq!(suggest("xyz", names.into_iter()), None);
        assert_eq!(
            suggest("intger", ["integer", "long"].into_iter()),
            Some("integer")
        );
    }

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("prinln", "println"), 1);
        assert_eq!(edit_distance("count", "count"), 0);
        assert_eq!(edit_distance("", "abc"), 3);
    }
}
