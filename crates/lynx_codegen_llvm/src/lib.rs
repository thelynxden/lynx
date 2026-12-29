//! The LLVM backend (docs/TASKS.md Phase 18): Lynx IR to LLVM IR text, then to an object
//! file through LLVM. The object links with the same C runtime as the C backend's output,
//! compiled with `LYNX_UNWIND` for zero-cost exceptions.

pub mod abi;
pub mod debug;
mod emit;
pub mod object;

pub use abi::Target;
pub use debug::Sources;

use lynx_ir::ir::Program;

/// How to compile.
pub struct Options<'a> {
    /// An LLVM target triple; the host's when `None`.
    pub triple: Option<String>,
    /// Run LLVM's optimization pipeline (Release builds).
    pub optimize: bool,
    /// Emit debug information for these sources.
    pub debug: Option<&'a Sources>,
    /// The C compiler that links the program uses the platform's thread-local variables.
    /// MinGW's GCC does not: it emulates them.
    pub thread_locals: bool,
}

/// The host's target triple, as LLVM names it.
pub fn host_triple() -> String {
    inkwell::targets::TargetMachine::get_default_triple()
        .as_str()
        .to_string_lossy()
        .into_owned()
}

/// The program as LLVM IR text.
pub fn emit_ir(program: &Program, options: &Options) -> Result<String, String> {
    let triple = options.triple.clone().unwrap_or_else(host_triple);
    let target = Target::from_triple(&triple)?;
    emit::emit(program, &target, options.debug, options.thread_locals)
}

/// The program as an object file for the target.
pub fn emit_object(program: &Program, options: &Options) -> Result<Vec<u8>, String> {
    let ir = emit_ir(program, options)?;
    object::compile(&ir, options.triple.as_deref(), options.optimize)
}
