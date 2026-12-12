//! Tokens produced by the lexer (Specification §3, Grammar §2).

use lynx_diagnostics::Span;

macro_rules! keywords {
    ($($variant:ident = $text:literal,)*) => {
        /// Reserved words (Specification §3.4). `from` is contextual and lexes as an identifier.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Keyword {
            $($variant,)*
        }

        impl Keyword {
            pub const ALL: &[Keyword] = &[$(Keyword::$variant,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Keyword::$variant => $text,)*
                }
            }

            pub fn from_ident(text: &str) -> Option<Keyword> {
                match text {
                    $($text => Some(Keyword::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

keywords! {
    Abstract = "abstract",
    Annotation = "annotation",
    As = "as",
    Async = "async",
    Await = "await",
    Boolean = "boolean",
    Break = "break",
    Byte = "byte",
    Case = "case",
    Catch = "catch",
    Character = "character",
    Class = "class",
    Continue = "continue",
    Default = "default",
    Do = "do",
    Double = "double",
    Else = "else",
    Enum = "enum",
    Export = "export",
    Extends = "extends",
    False = "false",
    Final = "final",
    Finally = "finally",
    Float = "float",
    For = "for",
    If = "if",
    Implements = "implements",
    Import = "import",
    Integer = "integer",
    Interface = "interface",
    Is = "is",
    Isize = "isize",
    Long = "long",
    Native = "native",
    New = "new",
    Null = "null",
    Private = "private",
    Protected = "protected",
    Public = "public",
    Return = "return",
    Short = "short",
    Static = "static",
    String = "string",
    Struct = "struct",
    Super = "super",
    Switch = "switch",
    This = "this",
    Throw = "throw",
    True = "true",
    Try = "try",
    Ubyte = "ubyte",
    Uinteger = "uinteger",
    Ulong = "ulong",
    Ushort = "ushort",
    Usize = "usize",
    Var = "var",
    Void = "void",
    While = "while",
}

/// Suffix of an integer literal (Specification §3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntSuffix {
    None,
    /// `L`: `long`
    Long,
    /// `u`: `uinteger`
    Unsigned,
    /// `uL`: `ulong`
    UnsignedLong,
}

/// Suffix of a floating-point literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatSuffix {
    /// No suffix: `double`
    None,
    /// `f`: `float`
    Float,
}

/// Index of a string literal's decoded value in [`crate::Lexed::strings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StringId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Ident,
    Keyword(Keyword),

    /// The value is exact; range checks against the target type happen later.
    Int {
        value: u64,
        suffix: IntSuffix,
    },
    /// The value is parsed from the token text (without `_`) when needed.
    Float {
        suffix: FloatSuffix,
    },
    Char(char),
    Str(StringId),

    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
    Colon,
    Question,
    At,
    Tilde,

    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusPlus,
    MinusMinus,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,

    Eq,
    EqEq,
    Bang,
    BangEq,
    /// `!!`, the non-null assertion. In prefix position the parser reads it as two `!`.
    BangBang,
    Lt,
    LtEq,
    Shl,
    ShlEq,
    /// Always a single `>`. The parser joins adjacent `>`/`=` tokens into `>>`, `>=`, and
    /// `>>=` in expression position, so `List<List<integer>>` closes two lists (Grammar §2).
    Gt,

    Amp,
    AmpAmp,
    AmpEq,
    Pipe,
    PipePipe,
    PipeEq,
    Caret,
    CaretEq,

    Arrow,
    QuestionDot,
    QuestionQuestion,
    QuestionQuestionEq,

    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    /// True when `next` starts exactly where this token ends, with no space or comment between.
    pub fn is_joined_to(&self, next: &Token) -> bool {
        self.span.end == next.span.start
    }
}
