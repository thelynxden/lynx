//! The targets the LLVM backend supports, and the C calling convention for calls between
//! generated code and the C runtime (Architecture §5).
//!
//! Lynx functions call each other with LLVM's own convention, passing strings and structs
//! as first-class aggregates. Only calls into the runtime and `native` functions, and the
//! two functions the runtime calls (`lynx_raise`, `lynx_program_main`), cross into C, and
//! of the values that cross, only `lynx_str` (a 16-byte struct) needs the platform's rules
//! for small structs.

use lynx_ir::ir::Type;

/// How a target passes a 16-byte struct of two words to and from C functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    /// Windows x64: arguments by reference to a copy, results through a hidden pointer.
    Win64,
    /// System V x86-64 (Linux, macOS): in two integer registers, while they last.
    SysV,
    /// AArch64 (AAPCS64 on Linux and macOS, and Windows on Arm): as `[2 x i64]`.
    Aarch64,
}

/// How exceptions unwind (docs/TASKS.md T18.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eh {
    /// Windows structured exception handling, with `__C_specific_handler`.
    Seh,
    /// The Itanium C++ ABI unwinder, with the runtime's `lynx_personality`.
    Itanium,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub triple: String,
    pub abi: Abi,
    pub eh: Eh,
}

impl Target {
    /// A target from an LLVM triple such as `x86_64-pc-windows-msvc`.
    pub fn from_triple(triple: &str) -> Result<Target, String> {
        let arch = triple.split('-').next().unwrap_or_default();
        let windows = triple.contains("windows");
        if windows && !triple.ends_with("msvc") {
            return Err(format!(
                "unsupported target {triple}: on Windows, Lynx targets the MSVC ABI"
            ));
        }
        let abi = match arch {
            "x86_64" if windows => Abi::Win64,
            "x86_64" => Abi::SysV,
            "aarch64" | "arm64" => Abi::Aarch64,
            _ => {
                return Err(format!(
                    "unsupported target {triple}: Lynx supports x86_64 and aarch64"
                ));
            }
        };
        let eh = if windows { Eh::Seh } else { Eh::Itanium };
        Ok(Target {
            triple: triple.to_string(),
            abi,
            eh,
        })
    }
}

/// A C type that crosses between generated code and the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C {
    Void,
    Bool,
    I8,
    U8,
    I16,
    U16,
    I32,
    I64,
    F32,
    F64,
    Ptr,
    Str,
}

impl C {
    /// The C type of a Lynx value, for `native` functions; `None` for structs and
    /// nullable values, which `native` functions cannot take.
    pub fn of(ty: Type) -> Option<C> {
        Some(match ty {
            Type::Void => C::Void,
            Type::Bool => C::Bool,
            Type::I8 => C::I8,
            Type::U8 => C::U8,
            Type::I16 => C::I16,
            Type::U16 => C::U16,
            Type::I32 | Type::U32 | Type::Char | Type::Enum(_) => C::I32,
            Type::I64 | Type::U64 => C::I64,
            Type::F32 => C::F32,
            Type::F64 => C::F64,
            Type::Str => C::Str,
            Type::Object | Type::Array(_) => C::Ptr,
            Type::Struct(_) | Type::Option(_) => return None,
        })
    }

    /// The LLVM type of the value inside generated code.
    pub fn internal(self) -> &'static str {
        match self {
            C::Void => "void",
            C::Bool => "i1",
            C::I8 | C::U8 => "i8",
            C::I16 | C::U16 => "i16",
            C::I32 => "i32",
            C::I64 => "i64",
            C::F32 => "float",
            C::F64 => "double",
            C::Ptr => "ptr",
            C::Str => "%lynx.str",
        }
    }

    /// Small integers are widened by the caller, as C compilers expect.
    fn extension(self) -> &'static str {
        match self {
            C::Bool | C::U8 | C::U16 => " zeroext",
            C::I8 | C::I16 => " signext",
            _ => "",
        }
    }

    fn uses_int_register(self) -> bool {
        !matches!(self, C::F32 | C::F64 | C::Void)
    }
}

/// How one argument is passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arg {
    /// As itself: the LLVM type with its attributes.
    Direct(C),
    /// A pointer to a copy (Windows x64).
    StrByRef,
    /// The data pointer and the length as two arguments (System V).
    StrSplit,
    /// On the stack (System V, when the registers ran out).
    StrByVal,
    /// As `[2 x i64]` (AArch64).
    StrArray,
}

/// How the result comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ret {
    Direct(C),
    /// Through a hidden first argument pointing to the result (Windows x64).
    StrSret,
    /// As `{ ptr, i64 }` (System V).
    StrPair,
    /// As `[2 x i64]` (AArch64).
    StrArray,
}

/// A C function's signature, lowered for one target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub ret: Ret,
    pub args: Vec<Arg>,
}

impl Target {
    pub fn lower(&self, ret: C, params: &[C]) -> Lowered {
        let ret = match (ret, self.abi) {
            (C::Str, Abi::Win64) => Ret::StrSret,
            (C::Str, Abi::SysV) => Ret::StrPair,
            (C::Str, Abi::Aarch64) => Ret::StrArray,
            (other, _) => Ret::Direct(other),
        };
        // System V has six integer argument registers.
        let mut registers = 6usize;
        let args = params
            .iter()
            .map(|&param| match (param, self.abi) {
                (C::Str, Abi::Win64) => Arg::StrByRef,
                (C::Str, Abi::Aarch64) => Arg::StrArray,
                (C::Str, Abi::SysV) if registers >= 2 => {
                    registers -= 2;
                    Arg::StrSplit
                }
                (C::Str, Abi::SysV) => Arg::StrByVal,
                (other, _) => {
                    if other.uses_int_register() {
                        registers = registers.saturating_sub(1);
                    }
                    Arg::Direct(other)
                }
            })
            .collect();
        Lowered { ret, args }
    }
}

impl Lowered {
    /// The LLVM return type, with attributes, as in a declaration.
    pub fn ret_type(&self) -> String {
        match &self.ret {
            Ret::Direct(c) => match c.extension() {
                "" => c.internal().to_string(),
                extension => format!("{} {}", extension.trim(), c.internal()),
            },
            Ret::StrSret => "void".to_string(),
            Ret::StrPair => "{ ptr, i64 }".to_string(),
            Ret::StrArray => "[2 x i64]".to_string(),
        }
    }

    /// The parameter types of a declaration.
    pub fn param_types(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ret == Ret::StrSret {
            out.push("ptr sret(%lynx.str) align 8".to_string());
        }
        for arg in &self.args {
            match arg {
                Arg::Direct(c) => out.push(format!("{}{}", c.internal(), c.extension())),
                Arg::StrByRef => out.push("ptr".to_string()),
                Arg::StrSplit => {
                    out.push("ptr".to_string());
                    out.push("i64".to_string());
                }
                Arg::StrByVal => out.push("ptr byval(%lynx.str) align 8".to_string()),
                Arg::StrArray => out.push("[2 x i64]".to_string()),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_from_triples() {
        let windows = Target::from_triple("x86_64-pc-windows-msvc").unwrap();
        assert_eq!((windows.abi, windows.eh), (Abi::Win64, Eh::Seh));
        let linux = Target::from_triple("x86_64-unknown-linux-gnu").unwrap();
        assert_eq!((linux.abi, linux.eh), (Abi::SysV, Eh::Itanium));
        let mac = Target::from_triple("arm64-apple-darwin24.1.0").unwrap();
        assert_eq!((mac.abi, mac.eh), (Abi::Aarch64, Eh::Itanium));
        let arm_windows = Target::from_triple("aarch64-pc-windows-msvc").unwrap();
        assert_eq!((arm_windows.abi, arm_windows.eh), (Abi::Aarch64, Eh::Seh));
        assert!(Target::from_triple("x86_64-pc-windows-gnu").is_err());
        assert!(Target::from_triple("riscv64-unknown-linux-gnu").is_err());
    }

    #[test]
    fn strings_follow_each_platform_convention() {
        let lower = |triple: &str| {
            Target::from_triple(triple)
                .unwrap()
                .lower(C::Str, &[C::Str, C::I32, C::Bool])
        };
        let windows = lower("x86_64-pc-windows-msvc");
        assert_eq!(windows.ret, Ret::StrSret);
        assert_eq!(
            windows.param_types(),
            ["ptr sret(%lynx.str) align 8", "ptr", "i32", "i1 zeroext"]
        );
        let linux = lower("x86_64-unknown-linux-gnu");
        assert_eq!(linux.ret_type(), "{ ptr, i64 }");
        assert_eq!(linux.param_types(), ["ptr", "i64", "i32", "i1 zeroext"]);
        let arm = lower("aarch64-apple-darwin");
        assert_eq!(arm.ret_type(), "[2 x i64]");
        assert_eq!(arm.param_types(), ["[2 x i64]", "i32", "i1 zeroext"]);
    }

    #[test]
    fn system_v_strings_go_on_the_stack_when_registers_run_out() {
        let target = Target::from_triple("x86_64-unknown-linux-gnu").unwrap();
        let lowered = target.lower(C::Void, &[C::Str, C::Str, C::Ptr, C::Str]);
        assert_eq!(
            lowered.args,
            [
                Arg::StrSplit,
                Arg::StrSplit,
                Arg::Direct(C::Ptr),
                Arg::StrByVal
            ]
        );
    }
}
