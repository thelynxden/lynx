//! The Lynx C runtime (runtime/), embedded so `lynxc` can compile it alongside each program.
//!
//! shortcut: the runtime is compiled together with every program instead of being shipped
//! as a prebuilt static library; that changes when the garbage collector needs a native
//! library in Phase 8.

/// `runtime/include/lynx.h`, included by generated code.
pub const LYNX_H: &str = include_str!("../../../runtime/include/lynx.h");

/// `runtime/src/lynx_runtime.c`.
pub const RUNTIME_C: &str = include_str!("../../../runtime/src/lynx_runtime.c");
