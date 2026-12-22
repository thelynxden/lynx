//! The Lynx C runtime (runtime/) and the garbage collector it uses (runtime/bdwgc), embedded
//! so `lynxc` can compile them with whichever C compiler builds the program. The driver
//! compiles them once per compiler and caches the object files.

/// `runtime/include/lynx.h`, included by generated code.
pub const LYNX_H: &str = include_str!("../../../runtime/include/lynx.h");

/// `runtime/src/lynx_runtime.c`.
pub const RUNTIME_C: &str = include_str!("../../../runtime/src/lynx_runtime.c");

/// `runtime/src/lynx_gc.c`: the collector of LLVM builds, which the runtime includes.
pub const GC_C: &str = include_str!("../../../runtime/src/lynx_gc.c");

/// `runtime/msvc/atomic_ops.h`: the atomic operations the collector needs with threads,
/// for MSVC, which has no `__atomic` builtins.
pub const MSVC_ATOMIC_OPS_H: &str = include_str!("../../../runtime/msvc/atomic_ops.h");

include!(concat!(env!("OUT_DIR"), "/bdwgc.rs"));
