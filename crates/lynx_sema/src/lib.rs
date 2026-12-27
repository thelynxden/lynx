//! Lynx semantic analysis: name resolution and type checking.
//!
//! Phases 3 to 7 of docs/TASKS.md: a single module with top-level functions and variables,
//! structs, enums, primitive types, and statements. Constructs from later phases are reported as not
//! supported yet (E0014).

mod checker;
pub mod consts;
mod docs;
pub mod types;

use std::fmt::Write as _;

use lynx_diagnostics::SourceMap;
use lynx_syntax::ast::Module;

/// Warnings about documentation comments (E0151) in the program's own files; the checker
/// reports them too. Tests run it on the standard library, which the checker skips.
pub fn check_docs(module: &Module) -> Vec<lynx_diagnostics::Diagnostic> {
    docs::check(module)
}

pub use checker::{
    Access, AnnotationInfo, Applied, ArithmeticOp, BuiltinMethod, Checked, DefId, DefKind,
    ElementInfo, ElementValue, EnumId, EnumInfo, Field, FnId, FnKind, FnSig, GlobalId, GlobalVar,
    Intrinsic, Local, LocalId, Options, Resolution, TypeDef, TypeParamDef, check_module,
    check_outline, explain_generated,
};

/// The type of every expression, one per line in source order (outer expressions first):
/// `line:column  source text : type`, plus `-> type` when the value is implicitly
/// converted. Used by `lynxc check --dump-types` and snapshot tests.
pub fn dump_types(module: &Module, checked: &Checked, sources: &SourceMap) -> String {
    let file = sources.file(module.file);
    // Only the program's own file; library code such as `lynx:core` is not shown.
    let mut exprs: Vec<_> = checked
        .expr_types
        .iter()
        .filter(|(id, _)| module.ast[**id].span.file == module.file)
        .collect();
    exprs.sort_by_key(|(id, _)| {
        let span = module.ast[**id].span;
        (span.start, std::cmp::Reverse(span.end))
    });
    let mut out = String::new();
    for (&id, &ty) in exprs {
        let span = module.ast[id].span;
        let text: String = file
            .slice(span)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let text = if text.chars().count() > 60 {
            format!("{}...", text.chars().take(57).collect::<String>())
        } else {
            text
        };
        write!(
            out,
            "{} {text} : {}",
            file.line_col(span.start),
            checked.types.display(ty)
        )
        .unwrap();
        if let Some(&target) = checked.coercions.get(&id) {
            write!(out, " -> {}", checked.types.display(target)).unwrap();
        }
        out.push('\n');
    }
    out
}
