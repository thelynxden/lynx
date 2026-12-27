//! The registry of diagnostic codes.
//!
//! Every user-facing error and warning has a stable code. Rules:
//! - Add new codes at the end, with the next free number.
//! - Never remove, renumber, or reuse a code. Retire one by starting its title with "retired:".
//! - Every code needs a test in `tests/errors/`, and an explanation in
//!   `explanations/<code>.md` for `lynxc --explain` (the crate does not build without it).

use std::fmt;

/// A stable diagnostic code such as `E0001`, with a short title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ErrorCode {
    pub code: &'static str,
    pub title: &'static str,
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

macro_rules! error_codes {
    ($($name:ident: $title:literal,)*) => {
        $(
            #[doc = $title]
            pub const $name: ErrorCode = ErrorCode { code: stringify!($name), title: $title };
        )*

        /// Every registered code, in order.
        pub const ALL: &[ErrorCode] = &[$($name,)*];

        /// The long explanation of a code, in Markdown, for `lynxc --explain`. Its ```lynx
        /// examples are checked by the language tests.
        pub fn explanation(code: ErrorCode) -> &'static str {
            match code.code {
                $(stringify!($name) => include_str!(concat!("../explanations/", stringify!($name), ".md")),)*
                _ => unreachable!("every code is registered by this macro"),
            }
        }
    };
}

error_codes! {
    E0001: "source file is not valid UTF-8",
    E0002: "unknown character",
    E0003: "integer literal is too large",
    E0004: "invalid number literal",
    E0005: "unterminated string literal",
    E0006: "unterminated character literal",
    E0007: "invalid escape sequence",
    E0008: "invalid character literal",
    E0009: "unterminated block comment",
    E0010: "syntax error",
    E0011: "duplicate modifier",
    E0012: "`try` without `catch` or `finally`",
    E0013: "code is nested too deeply",
    E0014: "construct is not supported yet",
    E0015: "imports must come before declarations",
    E0100: "cannot find a name",
    E0101: "name is already declared",
    E0102: "variable shadows another variable",
    E0103: "mismatched types",
    E0104: "operator cannot be applied to these types",
    E0105: "condition is not `boolean`",
    E0106: "no matching function for this call",
    E0107: "ambiguous call",
    E0108: "missing return",
    E0109: "wrong kind of `return`",
    E0110: "`break` or `continue` outside a loop",
    E0111: "variable used before it is assigned",
    E0112: "invalid assignment to a `final` variable",
    E0113: "cannot infer a type with `var`",
    E0114: "number does not fit in its type",
    E0115: "invalid constant expression",
    E0116: "missing or invalid `main` function",
    E0117: "invalid assignment target",
    E0118: "not a function",
    E0119: "unknown type",
    E0120: "invalid `as` conversion",
    E0121: "unreachable code",
    E0122: "modifier not allowed here",
    E0123: "missing function body",
    E0124: "unknown method",
    E0125: "struct contains itself",
    E0126: "unknown field or member",
    E0127: "struct literal field missing or given twice",
    E0128: "switch is not exhaustive",
    E0129: "invalid switch",
    E0130: "member is private",
    E0131: "invalid struct member or use of `this`",
    E0132: "missing or misplaced `@Override`",
    E0133: "invalid override",
    E0134: "abstract class or method used incorrectly",
    E0135: "invalid superclass",
    E0136: "value may be null",
    E0137: "invalid catch clause",
    E0138: "invalid throw or resource",
    E0139: "`return` inside `finally`",
    E0140: "lambda without a functional interface",
    E0141: "invalid type arguments or bounds",
    E0142: "cannot infer type arguments",
    E0143: "unbounded generic instantiation",
    E0144: "cannot resolve a module",
    E0145: "invalid import or export",
    E0146: "initialization cycle",
    E0147: "invalid annotation",
    E0148: "use of a deprecated declaration",
    E0149: "invalid `async` function or `await`",
    E0150: "blocking wait inside an `async` function",
    E0151: "invalid documentation comment",
    E0152: "annotation processor failed",
    E0153: "reported by an annotation processor",
}

/// Looks up a code by its text, such as `"E0001"`.
pub fn lookup(code: &str) -> Option<ErrorCode> {
    ALL.iter().copied().find(|entry| entry.code == code)
}

/// Looks up a code as a person might type it: `E0001`, `e0001`, or `0001`.
pub fn lookup_loose(code: &str) -> Option<ErrorCode> {
    let code = code.trim();
    let digits = code
        .strip_prefix('E')
        .or_else(|| code.strip_prefix('e'))
        .unwrap_or(code);
    lookup(&format!("E{digits}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(code: &str) -> u32 {
        assert!(
            code.len() == 5
                && code.starts_with('E')
                && code[1..].bytes().all(|b| b.is_ascii_digit()),
            "`{code}` is not of the form E0000"
        );
        code[1..].parse().unwrap()
    }

    #[test]
    fn codes_are_well_formed_unique_and_in_order() {
        let numbers: Vec<u32> = ALL.iter().map(|entry| number(entry.code)).collect();
        for pair in numbers.windows(2) {
            assert!(
                pair[0] < pair[1],
                "codes must be unique and in ascending order: E{:04} then E{:04}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn titles_are_lowercase_sentences_without_final_period() {
        for entry in ALL {
            assert!(!entry.title.is_empty(), "{} has no title", entry.code);
            assert!(
                !entry.title.ends_with('.'),
                "{} title ends with a period",
                entry.code
            );
            assert!(
                !entry.title.starts_with(char::is_uppercase),
                "{} title should start lowercase, like compiler messages",
                entry.code
            );
        }
    }

    #[test]
    fn lookup_finds_registered_codes() {
        assert_eq!(lookup("E0002"), Some(E0002));
        assert_eq!(lookup("E9999"), None);
        assert_eq!(lookup_loose("e0103"), Some(E0103));
        assert_eq!(lookup_loose("0103"), Some(E0103));
        assert_eq!(lookup_loose("x0103"), None);
    }

    #[test]
    fn every_explanation_starts_with_its_code_and_title() {
        for entry in ALL {
            let first = explanation(*entry).lines().next().unwrap_or("");
            assert_eq!(
                first,
                format!("# {}: {}", entry.code, entry.title),
                "explanations/{}.md must start with its code and title",
                entry.code
            );
        }
    }

    #[test]
    fn every_explanation_file_is_a_registered_code() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("explanations");
        for file in std::fs::read_dir(dir).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            let code = name.strip_suffix(".md").unwrap_or(&name);
            assert!(
                lookup(code).is_some(),
                "explanations/{name} is not a registered code"
            );
        }
    }
}
