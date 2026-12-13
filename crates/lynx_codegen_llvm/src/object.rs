//! Turns LLVM IR text into an object file: parse, verify, optimize, and emit.

use inkwell::OptimizationLevel;
use inkwell::context::Context;
use inkwell::memory_buffer::MemoryBuffer;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetMachine, TargetTriple,
};

/// Compiles LLVM IR to an object file for `triple` (the host when `None`).
pub fn compile(ir: &str, triple: Option<&str>, optimize: bool) -> Result<Vec<u8>, String> {
    Target::initialize_x86(&InitializationConfig::default());
    Target::initialize_aarch64(&InitializationConfig::default());
    let context = Context::create();
    let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "lynx");
    let module = context
        .create_module_from_ir(buffer)
        .map_err(|e| format!("invalid LLVM IR: {}", e.to_string()))?;
    module
        .verify()
        .map_err(|e| format!("LLVM IR does not verify: {}", e.to_string()))?;
    let host = TargetMachine::get_default_triple();
    let triple = triple.map_or(host, TargetTriple::create);
    let target = Target::from_triple(&triple).map_err(|e| e.to_string())?;
    let native = triple == TargetMachine::get_default_triple();
    let (cpu, features) = if native {
        (
            TargetMachine::get_host_cpu_name().to_string(),
            TargetMachine::get_host_cpu_features().to_string(),
        )
    } else {
        ("generic".to_string(), String::new())
    };
    let level = if optimize {
        OptimizationLevel::Default
    } else {
        OptimizationLevel::None
    };
    let machine = target
        .create_target_machine(
            &triple,
            &cpu,
            &features,
            level,
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| format!("LLVM cannot target {}", triple.as_str().to_string_lossy()))?;
    module.set_triple(&triple);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    if optimize {
        module
            .run_passes("default<O2>", &machine, PassBuilderOptions::create())
            .map_err(|e| e.to_string())?;
    }
    let object = machine
        .write_to_memory_buffer(&module, FileType::Object)
        .map_err(|e| e.to_string())?;
    Ok(object.as_slice().to_vec())
}
