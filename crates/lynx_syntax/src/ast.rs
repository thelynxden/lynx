//! The abstract syntax tree (Grammar §3).
//!
//! Expressions, statements, and types live in arenas inside [`Ast`] and are referred to by
//! typed IDs; declarations own their parts directly. Every node has a span.

use std::ops::Index;

use lynx_diagnostics::{FileId, Span};

use crate::token::{FloatSuffix, IntSuffix};

macro_rules! arena_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);
    };
}

arena_id!(ExprId);
arena_id!(StmtId);
arena_id!(TypeId);

/// Storage for the expressions, statements, and types of one module.
#[derive(Debug, Default)]
pub struct Ast {
    pub exprs: Vec<Expr>,
    pub stmts: Vec<Stmt>,
    pub types: Vec<TypeExpr>,
    /// Expressions written in parentheses, which the formatter keeps.
    pub parenthesized: std::collections::HashSet<ExprId>,
}

impl Ast {
    pub fn alloc_expr(&mut self, kind: ExprKind, span: Span) -> ExprId {
        self.exprs.push(Expr { kind, span });
        ExprId(self.exprs.len() as u32 - 1)
    }

    pub fn alloc_stmt(&mut self, kind: StmtKind, span: Span) -> StmtId {
        self.stmts.push(Stmt { kind, span });
        StmtId(self.stmts.len() as u32 - 1)
    }

    pub fn alloc_type(&mut self, kind: TypeKind, span: Span) -> TypeId {
        self.types.push(TypeExpr { kind, span });
        TypeId(self.types.len() as u32 - 1)
    }
}

impl Index<ExprId> for Ast {
    type Output = Expr;
    fn index(&self, id: ExprId) -> &Expr {
        &self.exprs[id.0 as usize]
    }
}

impl Index<StmtId> for Ast {
    type Output = Stmt;
    fn index(&self, id: StmtId) -> &Stmt {
        &self.stmts[id.0 as usize]
    }
}

impl Index<TypeId> for Ast {
    type Output = TypeExpr;
    fn index(&self, id: TypeId) -> &TypeExpr {
        &self.types[id.0 as usize]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// `a.b.c`, used for types reached through namespace imports and for annotations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualifiedName {
    pub parts: Vec<Ident>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Module {
    /// The entry file, which has `main`.
    pub file: FileId,
    /// The entry file's imports.
    pub imports: Vec<Import>,
    /// The items of every file, file by file.
    pub items: Vec<Item>,
    pub ast: Ast,
    /// Each file of the program (Specification §19.1): one module each.
    pub units: Vec<Unit>,
    /// `lynx:core`, when the program includes it.
    pub core: Option<FileId>,
    /// The standard-library modules (`lynx:` specifiers, `lynx:core` included), which may
    /// use the compiler's library intrinsics.
    pub library: Vec<FileId>,
    /// A generated test or build runner, which may import declarations that are not
    /// exported.
    pub test_runner: Option<FileId>,
    /// A build file (`lynx.build.lynx`) and lynx:build, whose exports the build file sees
    /// like the prelude (Architecture §8).
    pub build_script: Option<(FileId, FileId)>,
    /// The file each module specifier names, by the position of its string: from imports
    /// and re-exports.
    pub links: std::collections::HashMap<(FileId, u32), FileId>,
    /// Units that annotation processors generated (Specification §22.6): each is part of
    /// the module of another file.
    pub generated: std::collections::HashMap<FileId, Generated>,
    /// Every documentation comment, parsed (LynxDoc), by its span: the `doc` of
    /// [`Modifiers`] and of enum constants are keys.
    pub docs: std::collections::HashMap<Span, crate::doc::Doc>,
}

impl Module {
    /// The file of the module that `file` belongs to: itself, unless it was generated.
    pub fn home(&self, file: FileId) -> FileId {
        self.generated.get(&file).map_or(file, |g| g.module)
    }
}

/// Where a generated unit comes from.
#[derive(Clone, Debug)]
pub struct Generated {
    /// The file of the module it is part of.
    pub module: FileId,
    /// The class of the annotation processor.
    pub processor: String,
    /// The declaration it was generated for: its name, and where that is.
    pub declaration: String,
    pub span: Span,
}

/// One file of a program.
#[derive(Debug)]
pub struct Unit {
    pub file: FileId,
    pub imports: Vec<Import>,
    /// Its items in `Module::items`.
    pub items: std::ops::Range<usize>,
}

#[derive(Debug)]
pub struct Import {
    pub kind: ImportKind,
    pub source: StringLit,
    pub span: Span,
}

#[derive(Debug)]
pub enum ImportKind {
    /// `import "./setup.lynx";`
    SideEffect,
    /// `import Database from "./database.lynx";`
    Default(Ident),
    /// `import { A, B as C } from "...";`
    Named(Vec<ImportSpec>),
    /// `import * as Files from "lynx:filesystem";`
    Namespace(Ident),
}

#[derive(Debug)]
pub struct ImportSpec {
    pub name: Ident,
    pub alias: Option<Ident>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct StringLit {
    pub value: String,
    pub span: Span,
}

#[derive(Debug)]
pub enum Item {
    Decl {
        export: Export,
        decl: Decl,
    },
    /// `export { A, B as C } from "...";`
    ReExport {
        specs: Vec<ImportSpec>,
        source: StringLit,
        span: Span,
    },
}

impl Item {
    /// Where the item's declaration starts in the source.
    pub fn start(&self) -> u32 {
        match self {
            // Annotations come before the declaration's span (and before `export`).
            Item::Decl { decl, .. } => decl
                .modifiers()
                .annotations
                .first()
                .map_or(decl.span().start, |a| a.span.start.min(decl.span().start)),
            Item::ReExport { span, .. } => span.start,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Export {
    None,
    Named,
    Default,
}

#[derive(Debug)]
pub enum Decl {
    Function(Function),
    Class(TypeDecl),
    Interface(TypeDecl),
    Struct(TypeDecl),
    Enum(EnumDecl),
    Annotation(AnnotationDecl),
    Variable(VarDecl),
}

impl Decl {
    pub fn modifiers(&self) -> &Modifiers {
        match self {
            Decl::Function(f) => &f.modifiers,
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => &d.modifiers,
            Decl::Enum(e) => &e.modifiers,
            Decl::Annotation(a) => &a.modifiers,
            Decl::Variable(v) => &v.modifiers,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Decl::Function(f) => f.span,
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => d.span,
            Decl::Enum(e) => e.span,
            Decl::Annotation(a) => a.span,
            Decl::Variable(v) => v.span,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Public,
    Protected,
    Private,
    Static,
    Final,
    Abstract,
    Default,
    Async,
    Native,
}

impl Modifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Modifier::Public => "public",
            Modifier::Protected => "protected",
            Modifier::Private => "private",
            Modifier::Static => "static",
            Modifier::Final => "final",
            Modifier::Abstract => "abstract",
            Modifier::Default => "default",
            Modifier::Async => "async",
            Modifier::Native => "native",
        }
    }
}

#[derive(Debug, Default)]
pub struct Modifiers {
    /// The `/** ... */` comment directly before the declaration.
    pub doc: Option<Span>,
    pub annotations: Vec<Annotation>,
    pub list: Vec<(Modifier, Span)>,
}

impl Modifiers {
    pub fn has(&self, modifier: Modifier) -> bool {
        self.list.iter().any(|&(m, _)| m == modifier)
    }
}

#[derive(Debug)]
pub struct Annotation {
    pub name: QualifiedName,
    pub args: AnnotationArgs,
    pub span: Span,
}

#[derive(Debug)]
pub enum AnnotationArgs {
    /// `@Override`
    None,
    /// `@Owner("team")`: sets the element `value`.
    Value(ExprId),
    /// `@Deprecated(message = "...", since = "1.0")`
    Named(Vec<(Ident, ExprId)>),
}

#[derive(Debug)]
pub struct TypeParam {
    pub name: Ident,
    pub bounds: Vec<TypeId>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Param {
    pub annotations: Vec<Annotation>,
    pub is_final: bool,
    pub ty: TypeId,
    pub name: Ident,
    pub span: Span,
}

#[derive(Debug)]
pub struct Function {
    pub modifiers: Modifiers,
    pub return_type: TypeId,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    /// `None` for abstract, interface, and `native` methods ending in `;`.
    pub body: Option<Block>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Constructor {
    pub modifiers: Modifiers,
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Block,
    pub span: Span,
}

/// Classes, interfaces, and structs. Interfaces list their parents in `extends`;
/// classes have at most one entry there.
#[derive(Debug)]
pub struct TypeDecl {
    pub modifiers: Modifiers,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub extends: Vec<TypeId>,
    pub implements: Vec<TypeId>,
    pub members: Vec<Member>,
    pub span: Span,
}

#[derive(Debug)]
pub enum Member {
    Field(VarDecl),
    Method(Function),
    Constructor(Constructor),
}

impl Member {
    pub fn span(&self) -> Span {
        match self {
            Member::Field(field) => field.span,
            Member::Method(method) => method.span,
            Member::Constructor(constructor) => constructor.span,
        }
    }
}

#[derive(Debug)]
pub struct EnumDecl {
    pub modifiers: Modifiers,
    pub name: Ident,
    pub constants: Vec<Ident>,
    /// The `/** ... */` comment before each constant.
    pub constant_docs: Vec<Option<Span>>,
    pub span: Span,
}

#[derive(Debug)]
pub struct AnnotationDecl {
    pub modifiers: Modifiers,
    pub name: Ident,
    pub elements: Vec<AnnotationElement>,
    pub span: Span,
}

#[derive(Debug)]
pub struct AnnotationElement {
    pub ty: TypeId,
    pub name: Ident,
    pub default: Option<ExprId>,
    pub span: Span,
}

/// Top-level variables, fields, and local variables.
#[derive(Debug)]
pub struct VarDecl {
    pub modifiers: Modifiers,
    /// `None` for `var`.
    pub ty: Option<TypeId>,
    pub name: Ident,
    pub init: Option<ExprId>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<StmtId>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Block(Block),
    Var(VarDecl),
    If {
        cond: ExprId,
        then: StmtId,
        otherwise: Option<StmtId>,
    },
    While {
        cond: ExprId,
        body: StmtId,
    },
    DoWhile {
        body: StmtId,
        cond: ExprId,
    },
    For {
        init: ForInit,
        cond: Option<ExprId>,
        update: Vec<ExprId>,
        body: StmtId,
    },
    ForEach {
        is_final: bool,
        /// `None` for `var`.
        ty: Option<TypeId>,
        name: Ident,
        iterable: ExprId,
        body: StmtId,
    },
    Switch(Switch),
    Try(Try),
    Return(Option<ExprId>),
    Throw(ExprId),
    Break,
    Continue,
    Expr(ExprId),
    Empty,
    /// A statement that failed to parse; its errors are already reported.
    Error,
}

#[derive(Debug)]
pub enum ForInit {
    None,
    Var(VarDecl),
    Exprs(Vec<ExprId>),
}

#[derive(Debug)]
pub struct Try {
    pub resources: Vec<VarDecl>,
    pub body: Block,
    pub catches: Vec<Catch>,
    pub finally: Option<Block>,
}

#[derive(Debug)]
pub struct Catch {
    pub types: Vec<TypeId>,
    pub name: Ident,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug)]
pub struct Switch {
    pub scrutinee: ExprId,
    pub arms: Vec<SwitchArm>,
}

#[derive(Debug)]
pub struct SwitchArm {
    /// Empty for `default`.
    pub patterns: Vec<Pattern>,
    pub body: ArmBody,
    pub span: Span,
}

#[derive(Debug)]
pub enum Pattern {
    /// A literal, including `null` and negative numbers.
    Literal(ExprId),
    /// An enum constant, written without the enum name.
    Name(Ident),
    /// `Circle c`
    Type { ty: TypeId, binding: Ident },
}

#[derive(Debug)]
pub enum ArmBody {
    Expr(ExprId),
    Block(Block),
    Throw(ExprId),
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Literal(Literal),
    /// A name, with type arguments only in a generic call such as `max<integer>(a, b)`.
    Name {
        name: Ident,
        type_args: Vec<TypeId>,
    },
    This,
    Super,
    Unary {
        op: UnaryOp,
        operand: ExprId,
    },
    Postfix {
        op: PostfixOp,
        operand: ExprId,
    },
    Binary {
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
    },
    Assign {
        op: AssignOp,
        target: ExprId,
        value: ExprId,
    },
    Conditional {
        cond: ExprId,
        then: ExprId,
        otherwise: ExprId,
    },
    Is {
        expr: ExprId,
        ty: TypeId,
        binding: Option<Ident>,
    },
    As {
        expr: ExprId,
        ty: TypeId,
    },
    Member {
        object: ExprId,
        name: Ident,
        type_args: Vec<TypeId>,
        /// `?.` instead of `.`
        null_safe: bool,
    },
    Call {
        callee: ExprId,
        args: Vec<ExprId>,
    },
    Index {
        object: ExprId,
        index: ExprId,
    },
    /// `new T(args)`, optionally with an anonymous class body.
    New {
        ty: TypeId,
        args: Vec<ExprId>,
        body: Option<Vec<Member>>,
    },
    /// `new T[len]` with `extra_dims` trailing `[]`.
    NewArray {
        element: TypeId,
        len: ExprId,
        extra_dims: u32,
    },
    Array(Vec<ExprId>),
    Struct {
        name: QualifiedName,
        type_args: Vec<TypeId>,
        fields: Vec<(Ident, ExprId)>,
    },
    Switch(Switch),
    Lambda {
        params: Vec<LambdaParam>,
        body: LambdaBody,
    },
    /// An expression that failed to parse; its errors are already reported.
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int {
        value: u64,
        suffix: IntSuffix,
    },
    /// Digits as written, without `_` separators or the suffix.
    Float {
        text: String,
        suffix: FloatSuffix,
    },
    Char(char),
    String(String),
    Bool(bool),
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Plus,
    Not,
    BitNot,
    PreIncrement,
    PreDecrement,
    Await,
}

impl UnaryOp {
    pub fn as_str(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Plus => "+",
            UnaryOp::Not => "!",
            UnaryOp::BitNot => "~",
            UnaryOp::PreIncrement => "++",
            UnaryOp::PreDecrement => "--",
            UnaryOp::Await => "await ",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostfixOp {
    Increment,
    Decrement,
    /// `!!`
    NonNull,
}

impl PostfixOp {
    pub fn as_str(self) -> &'static str {
        match self {
            PostfixOp::Increment => "++",
            PostfixOp::Decrement => "--",
            PostfixOp::NonNull => "!!",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Coalesce,
    Or,
    And,
    BitOr,
    BitXor,
    BitAnd,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl BinaryOp {
    pub fn as_str(self) -> &'static str {
        match self {
            BinaryOp::Coalesce => "??",
            BinaryOp::Or => "||",
            BinaryOp::And => "&&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::BitAnd => "&",
            BinaryOp::Eq => "==",
            BinaryOp::NotEq => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::LtEq => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::GtEq => ">=",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
        }
    }

    /// Binding strength, following Specification §8.1 (higher binds tighter).
    /// `is` shares the level of the comparison operators.
    pub fn precedence(self) -> u8 {
        match self {
            BinaryOp::Coalesce => 1,
            BinaryOp::Or => 2,
            BinaryOp::And => 3,
            BinaryOp::BitOr => 4,
            BinaryOp::BitXor => 5,
            BinaryOp::BitAnd => 6,
            BinaryOp::Eq | BinaryOp::NotEq => 7,
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => 8,
            BinaryOp::Shl | BinaryOp::Shr => 9,
            BinaryOp::Add | BinaryOp::Sub => 10,
            BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 11,
        }
    }

    pub fn is_right_associative(self) -> bool {
        self == BinaryOp::Coalesce
    }
}

/// Precedence of `is` (same as comparisons).
pub const IS_PRECEDENCE: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Coalesce,
}

impl AssignOp {
    pub fn as_str(self) -> &'static str {
        match self {
            AssignOp::Assign => "=",
            AssignOp::Add => "+=",
            AssignOp::Sub => "-=",
            AssignOp::Mul => "*=",
            AssignOp::Div => "/=",
            AssignOp::Rem => "%=",
            AssignOp::BitAnd => "&=",
            AssignOp::BitOr => "|=",
            AssignOp::BitXor => "^=",
            AssignOp::Shl => "<<=",
            AssignOp::Shr => ">>=",
            AssignOp::Coalesce => "??=",
        }
    }
}

#[derive(Debug)]
pub struct LambdaParam {
    /// `None` when the type is inferred from the target.
    pub ty: Option<TypeId>,
    pub name: Ident,
    pub span: Span,
}

#[derive(Debug)]
pub enum LambdaBody {
    Expr(ExprId),
    Block(Block),
}

#[derive(Debug)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeKind {
    Primitive(PrimitiveType),
    Named {
        name: QualifiedName,
        /// `None` without `<...>`; `Some(vec![])` for the diamond `<>` in `new Box<>(...)`.
        args: Option<Vec<TypeId>>,
    },
    Nullable(TypeId),
    Array(TypeId),
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    Void,
    Boolean,
    Byte,
    Short,
    Integer,
    Long,
    Ubyte,
    Ushort,
    Uinteger,
    Ulong,
    Isize,
    Usize,
    Float,
    Double,
    Character,
    String,
}

impl PrimitiveType {
    pub fn as_str(self) -> &'static str {
        match self {
            PrimitiveType::Void => "void",
            PrimitiveType::Boolean => "boolean",
            PrimitiveType::Byte => "byte",
            PrimitiveType::Short => "short",
            PrimitiveType::Integer => "integer",
            PrimitiveType::Long => "long",
            PrimitiveType::Ubyte => "ubyte",
            PrimitiveType::Ushort => "ushort",
            PrimitiveType::Uinteger => "uinteger",
            PrimitiveType::Ulong => "ulong",
            PrimitiveType::Isize => "isize",
            PrimitiveType::Usize => "usize",
            PrimitiveType::Float => "float",
            PrimitiveType::Double => "double",
            PrimitiveType::Character => "character",
            PrimitiveType::String => "string",
        }
    }
}
