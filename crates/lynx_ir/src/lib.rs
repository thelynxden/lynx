//! The Lynx intermediate representation (Phase 4 of docs/TASKS.md).
//!
//! - [`ir`]: the data structures.
//! - [`lower`]: from the type-checked syntax tree to IR, without unused functions and
//!   classes, then optimized (crate::opt).
//! - [`validate`]: consistency checks.
//! - [`print_program`]: text form for `--dump-ir`.
//! - [`interp`]: the reference interpreter.

mod asyncs;
pub mod interp;
pub mod ir;
mod lower;
pub mod natives;
mod opt;
mod print;
mod prune;
mod validate;

pub use lower::{LowerOptions, lower};
pub use print::print_program;
pub use validate::validate;
