//! Source files, spans, and diagnostics shared by every phase of the Lynx compiler.
//!
//! - [`SourceMap`] owns the source text and maps byte offsets to lines and columns.
//! - [`Diagnostic`] is the one error/warning type every phase reports.
//! - [`codes`] is the registry of stable diagnostic codes.
//! - [`render_human`] and [`render_json`] turn diagnostics into terminal text or JSON lines.

pub mod codes;
mod diagnostic;
mod render;
mod source;

pub use codes::ErrorCode;
pub use diagnostic::{Diagnostic, Label, Severity};
pub use render::{JSON_FORMAT_VERSION, render_human, render_json};
pub use source::{FileId, LineCol, SourceFile, SourceMap, Span};
