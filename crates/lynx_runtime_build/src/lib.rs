//! The Lynx C runtime (runtime/) and the garbage collector it uses (runtime/bdwgc), embedded
//! so `lynxc` can compile them with whichever C compiler builds the program. The driver
//! compiles them once per compiler and caches the object files.

/// `runtime/include/lynx.h`, included by generated code.
pub const LYNX_H: &str = include_str!("../../../runtime/include/lynx.h");

/// `runtime/src/lynx_runtime.c`.
pub const RUNTIME_C: &str = include_str!("../../../runtime/src/lynx_runtime.c");

include!(concat!(env!("OUT_DIR"), "/bdwgc.rs"));
