//! Rendering diagnostics for people (terminal text) and for tools (JSON lines).

use std::fmt::Write as _;

use ariadne::{Color, Config, IndexType, Label as AriadneLabel, Report, ReportKind};
use serde::Serialize;

use crate::diagnostic::{Diagnostic, Severity};
use crate::source::SourceMap;

/// Version of the JSON diagnostic format. Increase it on any incompatible change.
pub const JSON_FORMAT_VERSION: u32 = 1;

/// Renders a diagnostic as terminal text with source snippets.
pub fn render_human(diagnostic: &Diagnostic, sources: &SourceMap, color: bool) -> String {
    let Some(primary) = diagnostic.primary_span() else {
        return render_without_source(diagnostic);
    };

    let kind = match diagnostic.severity {
        Severity::Error => ReportKind::Error,
        Severity::Warning => ReportKind::Warning,
        Severity::Note => ReportKind::Custom("Note", Color::Blue),
    };
    let file_name = |span: crate::Span| sources.file(span.file).name().to_string();
    // Clamped so a span from a compiler bug can never crash error reporting.
    let range = |span: crate::Span| sources.file(span.file).byte_range(span);

    let mut report = Report::build(kind, (file_name(primary), range(primary)))
        .with_config(
            Config::default()
                .with_color(color)
                .with_index_type(IndexType::Byte),
        )
        .with_message(&diagnostic.message);
    if let Some(code) = diagnostic.code {
        report = report.with_code(code);
    }
    for (order, label) in diagnostic.labels.iter().enumerate() {
        let mut ariadne_label =
            AriadneLabel::new((file_name(label.span), range(label.span))).with_order(order as i32);
        if !label.message.is_empty() {
            ariadne_label = ariadne_label.with_message(&label.message);
        }
        if color {
            ariadne_label = ariadne_label.with_color(if label.primary {
                Color::Red
            } else {
                Color::Blue
            });
        }
        report = report.with_label(ariadne_label);
    }
    for note in &diagnostic.notes {
        report = report.with_note(note);
    }
    for help in &diagnostic.help {
        report = report.with_help(help);
    }

    let cache = ariadne::sources(
        sources
            .files()
            .map(|(_, file)| (file.name().to_string(), file.text().to_string())),
    );
    let mut output = Vec::new();
    report
        .finish()
        .write(cache, &mut output)
        .expect("writing a diagnostic to memory cannot fail");
    String::from_utf8_lossy(&output).into_owned()
}

/// Diagnostics with no location, such as "no `main` function found".
fn render_without_source(diagnostic: &Diagnostic) -> String {
    let mut output = String::new();
    let label = match diagnostic.severity {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
        Severity::Note => "Note",
    };
    match diagnostic.code {
        Some(code) => writeln!(output, "[{code}] {label}: {}", diagnostic.message),
        None => writeln!(output, "{label}: {}", diagnostic.message),
    }
    .unwrap();
    for note in &diagnostic.notes {
        writeln!(output, "    Note: {note}").unwrap();
    }
    for help in &diagnostic.help {
        writeln!(output, "    Help: {help}").unwrap();
    }
    output
}

#[derive(Serialize)]
struct JsonDiagnostic<'a> {
    version: u32,
    severity: &'static str,
    code: Option<&'static str>,
    message: &'a str,
    labels: Vec<JsonLabel<'a>>,
    notes: &'a [String],
    help: &'a [String],
}

#[derive(Serialize)]
struct JsonLabel<'a> {
    file: &'a str,
    start: u32,
    end: u32,
    line: u32,
    column: u32,
    end_line: u32,
    end_column: u32,
    message: &'a str,
    primary: bool,
}

/// Renders a diagnostic as one line of JSON, for Den and editors (Architecture §2.2).
pub fn render_json(diagnostic: &Diagnostic, sources: &SourceMap) -> String {
    let labels = diagnostic
        .labels
        .iter()
        .map(|label| {
            let file = sources.file(label.span.file);
            let start = file.line_col(label.span.start);
            let end = file.line_col(label.span.end);
            JsonLabel {
                file: file.name(),
                start: label.span.start,
                end: label.span.end,
                line: start.line,
                column: start.column,
                end_line: end.line,
                end_column: end.column,
                message: &label.message,
                primary: label.primary,
            }
        })
        .collect();
    let json = JsonDiagnostic {
        version: JSON_FORMAT_VERSION,
        severity: diagnostic.severity.as_str(),
        code: diagnostic.code.map(|code| code.code),
        message: &diagnostic.message,
        labels,
        notes: &diagnostic.notes,
        help: &diagnostic.help,
    };
    serde_json::to_string(&json).expect("diagnostics always serialize")
}
