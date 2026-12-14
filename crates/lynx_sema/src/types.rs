//! Interned types and the conversion rules of Specification §4.

use std::collections::HashMap;

use lynx_syntax::ast::PrimitiveType as P;

/// A type, interned in [`Types`]. Equal types have equal handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ty(u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyKind {
    Primitive(P),
    Nullable(Ty),
    Array(Ty),
    /// A struct, by its index in `Checked::defs`, with its type arguments.
    Struct {
        id: u32,
        name: String,
        args: Vec<Ty>,
    },
    /// A class (a reference to one of its objects), by its index in `Checked::defs`, with
    /// its type arguments.
    Class {
        id: u32,
        name: String,
        args: Vec<Ty>,
    },
    /// An interface, by its index in `Checked::defs`, with its type arguments.
    Interface {
        id: u32,
        name: String,
        args: Vec<Ty>,
    },
    /// A type parameter, by its index in `Checked::type_params`.
    Param {
        id: u32,
        name: String,
    },
    /// An enum, by its index in `Checked::enums`.
    Enum {
        id: u32,
        name: String,
    },
    /// The type of the `null` literal before it meets a target.
    Null,
    /// A type that failed to check. Operations on it report nothing, which stops one
    /// mistake from causing a cascade of errors.
    Error,
}

/// The type interner.
#[derive(Clone, Debug)]
pub struct Types {
    kinds: Vec<TyKind>,
    ids: HashMap<TyKind, Ty>,
}

impl Default for Types {
    fn default() -> Self {
        Types::new()
    }
}

impl Types {
    pub fn new() -> Self {
        Types {
            kinds: Vec::new(),
            ids: HashMap::new(),
        }
    }

    pub fn intern(&mut self, kind: TyKind) -> Ty {
        // T?? is T? (Specification §7.4).
        let kind = match kind {
            TyKind::Nullable(inner) if matches!(self.kind(inner), TyKind::Nullable(_)) => {
                return inner;
            }
            other => other,
        };
        if let Some(&ty) = self.ids.get(&kind) {
            return ty;
        }
        let ty = Ty(self.kinds.len() as u32);
        self.kinds.push(kind.clone());
        self.ids.insert(kind, ty);
        ty
    }

    pub fn kind(&self, ty: Ty) -> &TyKind {
        &self.kinds[ty.0 as usize]
    }

    /// Every type, in the order they were made: a type's parts come before it.
    pub fn all(&self) -> impl Iterator<Item = (Ty, &TyKind)> {
        self.kinds
            .iter()
            .enumerate()
            .map(|(i, kind)| (Ty(i as u32), kind))
    }

    pub fn prim(&mut self, primitive: P) -> Ty {
        self.intern(TyKind::Primitive(primitive))
    }

    pub fn error(&mut self) -> Ty {
        self.intern(TyKind::Error)
    }

    pub fn array(&mut self, element: Ty) -> Ty {
        self.intern(TyKind::Array(element))
    }

    pub fn nullable(&mut self, inner: Ty) -> Ty {
        self.intern(TyKind::Nullable(inner))
    }

    pub fn primitive(&self, ty: Ty) -> Option<P> {
        match self.kind(ty) {
            TyKind::Primitive(p) => Some(*p),
            _ => None,
        }
    }

    /// The type arguments of a struct, class, or interface type.
    pub fn args(&self, ty: Ty) -> &[Ty] {
        match self.kind(ty) {
            TyKind::Struct { args, .. }
            | TyKind::Class { args, .. }
            | TyKind::Interface { args, .. } => args,
            _ => &[],
        }
    }

    /// The struct, class, or interface definition of a type.
    pub fn def_of(&self, ty: Ty) -> Option<u32> {
        match self.kind(ty) {
            TyKind::Struct { id, .. } | TyKind::Class { id, .. } | TyKind::Interface { id, .. } => {
                Some(*id)
            }
            _ => None,
        }
    }

    /// The same struct, class, or interface type with other type arguments.
    pub fn with_args(&mut self, ty: Ty, new_args: Vec<Ty>) -> Ty {
        let kind = match self.kind(ty).clone() {
            TyKind::Struct { id, name, .. } => TyKind::Struct {
                id,
                name,
                args: new_args,
            },
            TyKind::Class { id, name, .. } => TyKind::Class {
                id,
                name,
                args: new_args,
            },
            TyKind::Interface { id, name, .. } => TyKind::Interface {
                id,
                name,
                args: new_args,
            },
            _ => return ty,
        };
        self.intern(kind)
    }

    /// Replaces type parameters: `map` gives a parameter's type, or `None` to keep it.
    pub fn substitute(&mut self, ty: Ty, map: &dyn Fn(u32) -> Option<Ty>) -> Ty {
        match self.kind(ty).clone() {
            TyKind::Param { id, .. } => map(id).unwrap_or(ty),
            TyKind::Nullable(inner) => {
                let inner = self.substitute(inner, map);
                self.nullable(inner)
            }
            TyKind::Array(element) => {
                let element = self.substitute(element, map);
                self.array(element)
            }
            TyKind::Struct { args, .. }
            | TyKind::Class { args, .. }
            | TyKind::Interface { args, .. }
                if !args.is_empty() =>
            {
                let args = args.iter().map(|&a| self.substitute(a, map)).collect();
                self.with_args(ty, args)
            }
            _ => ty,
        }
    }

    /// Whether a type mentions a type parameter.
    pub fn has_params(&self, ty: Ty) -> bool {
        match self.kind(ty) {
            TyKind::Param { .. } => true,
            TyKind::Nullable(inner) | TyKind::Array(inner) => self.has_params(*inner),
            TyKind::Struct { args, .. }
            | TyKind::Class { args, .. }
            | TyKind::Interface { args, .. } => args.iter().any(|&a| self.has_params(a)),
            _ => false,
        }
    }

    /// How deeply type arguments nest: `Box<Box<integer>>` is 2.
    pub fn depth(&self, ty: Ty) -> usize {
        match self.kind(ty) {
            TyKind::Nullable(inner) | TyKind::Array(inner) => self.depth(*inner),
            TyKind::Struct { args, .. }
            | TyKind::Class { args, .. }
            | TyKind::Interface { args, .. } => {
                1 + args.iter().map(|&a| self.depth(a)).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    pub fn is_error(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), TyKind::Error)
    }

    pub fn is(&self, ty: Ty, primitive: P) -> bool {
        self.primitive(ty) == Some(primitive)
    }

    pub fn display(&self, ty: Ty) -> String {
        match self.kind(ty) {
            TyKind::Primitive(p) => p.as_str().to_string(),
            TyKind::Nullable(inner) => format!("{}?", self.display(*inner)),
            TyKind::Array(element) => format!("{}[]", self.display(*element)),
            TyKind::Struct { name, args, .. }
            | TyKind::Class { name, args, .. }
            | TyKind::Interface { name, args, .. }
                if !args.is_empty() =>
            {
                let args: Vec<String> = args.iter().map(|&a| self.display(a)).collect();
                format!("{name}<{}>", args.join(", "))
            }
            // `Task<void>` is `Task<__Void>` inside (lynx:core).
            TyKind::Class { name, .. } if name == "__Void" => "void".to_string(),
            TyKind::Struct { name, .. }
            | TyKind::Class { name, .. }
            | TyKind::Interface { name, .. }
            | TyKind::Param { name, .. }
            | TyKind::Enum { name, .. } => name.clone(),
            TyKind::Null => "null".to_string(),
            TyKind::Error => "{error}".to_string(),
        }
    }
}

/// Bit width and signedness of an integer type. `isize` and `usize` are 64-bit: every
/// release target (x64 and ARM64) is a 64-bit platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntInfo {
    pub bits: u32,
    pub signed: bool,
}

impl IntInfo {
    pub fn min(self) -> i128 {
        if self.signed {
            -(1i128 << (self.bits - 1))
        } else {
            0
        }
    }

    pub fn max(self) -> i128 {
        if self.signed {
            (1i128 << (self.bits - 1)) - 1
        } else {
            (1i128 << self.bits) - 1
        }
    }

    pub fn contains(self, value: i128) -> bool {
        (self.min()..=self.max()).contains(&value)
    }
}

pub fn int_info(p: P) -> Option<IntInfo> {
    let (bits, signed) = match p {
        P::Byte => (8, true),
        P::Short => (16, true),
        P::Integer => (32, true),
        P::Long | P::Isize => (64, true),
        P::Ubyte => (8, false),
        P::Ushort => (16, false),
        P::Uinteger => (32, false),
        P::Ulong | P::Usize => (64, false),
        _ => return None,
    };
    Some(IntInfo { bits, signed })
}

pub fn is_integer(p: P) -> bool {
    int_info(p).is_some()
}

pub fn is_float(p: P) -> bool {
    matches!(p, P::Float | P::Double)
}

pub fn is_numeric(p: P) -> bool {
    is_integer(p) || is_float(p)
}

/// Implicit conversion between primitives: only when no information can be lost
/// (Specification §4.2).
pub fn widens(from: P, to: P) -> bool {
    if from == to {
        return true;
    }
    match (int_info(from), int_info(to)) {
        (Some(f), Some(t)) => {
            if f.signed {
                t.signed && t.bits > f.bits
            } else {
                t.bits > f.bits
            }
        }
        (Some(f), None) => to == P::Double && f.bits <= 32,
        (None, _) => from == P::Float && to == P::Double,
    }
}

/// Candidate types for mixed arithmetic, smallest first.
const NUMERIC_ORDER: [P; 12] = [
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

/// The smallest numeric type both operands widen to (Specification §8.2), if any.
/// `integer + uinteger` is `long`; `long + ulong` has none.
pub fn common_numeric(a: P, b: P) -> Option<P> {
    if widens(a, b) {
        return Some(b);
    }
    if widens(b, a) {
        return Some(a);
    }
    NUMERIC_ORDER
        .into_iter()
        .find(|&candidate| widens(a, candidate) && widens(b, candidate))
}

/// Explicit numeric conversion with `as` (Specification §4.2); `character` converts to
/// and from the integer types.
pub fn as_allowed(from: P, to: P) -> bool {
    let numeric_or_char = |p: P| is_numeric(p) || p == P::Character;
    (is_numeric(from) && is_numeric(to))
        || (from == P::Character && is_integer(to))
        || (is_integer(from) && to == P::Character)
        || (from == to && numeric_or_char(from))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [P; 14] = [
        P::Byte,
        P::Short,
        P::Integer,
        P::Long,
        P::Ubyte,
        P::Ushort,
        P::Uinteger,
        P::Ulong,
        P::Isize,
        P::Usize,
        P::Float,
        P::Double,
        P::Character,
        P::Boolean,
    ];

    /// T3.4: every implicit conversion, as a table. `x` marks an allowed conversion.
    #[test]
    fn implicit_conversion_table() {
        let mut table = String::from("from \\ to  ");
        for to in ALL {
            table.push_str(&format!("{:>5}", &to.as_str()[..to.as_str().len().min(4)]));
        }
        table.push('\n');
        for from in ALL {
            table.push_str(&format!("{:<11}", from.as_str()));
            for to in ALL {
                table.push_str(if widens(from, to) { "    x" } else { "    ." });
            }
            table.push('\n');
        }
        insta::assert_snapshot!(table);
    }

    #[test]
    fn widening_follows_the_specification() {
        assert!(widens(P::Integer, P::Long));
        assert!(
            widens(P::Ubyte, P::Short),
            "unsigned to strictly wider signed"
        );
        assert!(!widens(P::Ushort, P::Short), "not strictly wider");
        assert!(
            !widens(P::Integer, P::Uinteger),
            "signed never widens to unsigned"
        );
        assert!(widens(P::Uinteger, P::Double));
        assert!(
            !widens(P::Long, P::Double),
            "64-bit integers lose precision in double"
        );
        assert!(
            !widens(P::Integer, P::Float),
            "integers widen only to double"
        );
        assert!(widens(P::Float, P::Double));
        assert!(!widens(P::Double, P::Float));
        assert!(!widens(P::Long, P::Isize) && !widens(P::Isize, P::Long));
        assert!(!widens(P::Character, P::Integer), "character needs `as`");
        assert!(!widens(P::Boolean, P::Integer));
    }

    #[test]
    fn common_types_for_mixed_arithmetic() {
        assert_eq!(common_numeric(P::Byte, P::Integer), Some(P::Integer));
        assert_eq!(common_numeric(P::Integer, P::Uinteger), Some(P::Long));
        assert_eq!(common_numeric(P::Ubyte, P::Byte), Some(P::Short));
        assert_eq!(common_numeric(P::Float, P::Integer), Some(P::Double));
        assert_eq!(common_numeric(P::Long, P::Ulong), None);
        assert_eq!(common_numeric(P::Long, P::Double), None);
        assert_eq!(common_numeric(P::Double, P::Double), Some(P::Double));
    }

    #[test]
    fn as_conversions() {
        assert!(as_allowed(P::Double, P::Integer));
        assert!(as_allowed(P::Long, P::Ubyte));
        assert!(as_allowed(P::Character, P::Integer));
        assert!(as_allowed(P::Integer, P::Character));
        assert!(!as_allowed(P::Character, P::Double));
        assert!(!as_allowed(P::Boolean, P::Integer));
        assert!(!as_allowed(P::String, P::Integer));
    }

    #[test]
    fn integer_ranges() {
        let byte = int_info(P::Byte).unwrap();
        assert_eq!((byte.min(), byte.max()), (-128, 127));
        let ulong = int_info(P::Ulong).unwrap();
        assert_eq!(ulong.max(), u64::MAX as i128);
        assert!(!int_info(P::Ubyte).unwrap().contains(-1));
    }

    #[test]
    fn nullable_of_nullable_collapses() {
        let mut types = Types::new();
        let string = types.prim(P::String);
        let nullable = types.nullable(string);
        assert_eq!(types.nullable(nullable), nullable);
        let array = types.array(nullable);
        assert_eq!(types.display(array), "string?[]");
    }
}
