//! The Lynx language server (T22.4): diagnostics, go to definition, hover types,
//! completion, and formatting, from the compiler's own front end.
//!
//! Each change to an open file checks it again, with the modules it imports read from
//! disk. Packages that only Den's build plan names are not resolved yet.

pub mod analysis;
pub mod position;

use std::collections::HashMap;
use std::error::Error;

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::Notification as _;
use lsp_types::request::Request as _;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, Diagnostic,
    DiagnosticRelatedInformation, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentFormattingParams,
    GotoDefinitionParams, Hover, HoverContents, HoverParams, HoverProviderCapability, Location,
    MarkupContent, MarkupKind, NumberOrString, OneOf, PublishDiagnosticsParams, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Uri, notification, request,
};

use analysis::{Analysis, CompletionKind, analyze};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![".".to_string()]),
            ..CompletionOptions::default()
        }),
        document_formatting_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

/// Serves one client on `connection` until it shuts down.
pub fn run(connection: &Connection) -> Result<()> {
    connection.initialize(serde_json::to_value(capabilities())?)?;
    let mut server = Server::default();
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                let response = server.request(request);
                connection.sender.send(Message::Response(response))?;
            }
            Message::Notification(notification) => {
                for out in server.notification(notification) {
                    connection.sender.send(Message::Notification(out))?;
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

struct Document {
    text: String,
    analysis: Analysis,
}

#[derive(Default)]
struct Server {
    documents: HashMap<String, Document>,
}

impl Server {
    fn notification(&mut self, notification: Notification) -> Vec<Notification> {
        let uri = match notification.method.as_str() {
            notification::DidOpenTextDocument::METHOD => {
                let Ok(params) = parse::<DidOpenTextDocumentParams>(notification.params) else {
                    return Vec::new();
                };
                let uri = params.text_document.uri.as_str().to_string();
                self.open(&uri, params.text_document.text);
                uri
            }
            notification::DidChangeTextDocument::METHOD => {
                let Ok(params) = parse::<DidChangeTextDocumentParams>(notification.params) else {
                    return Vec::new();
                };
                let uri = params.text_document.uri.as_str().to_string();
                // Full synchronization: the last change is the whole text.
                let Some(change) = params.content_changes.into_iter().last() else {
                    return Vec::new();
                };
                self.open(&uri, change.text);
                uri
            }
            notification::DidCloseTextDocument::METHOD => {
                let Ok(params) = parse::<DidCloseTextDocumentParams>(notification.params) else {
                    return Vec::new();
                };
                let uri = params.text_document.uri.as_str().to_string();
                self.documents.remove(&uri);
                return vec![publish(&uri, Vec::new())];
            }
            _ => return Vec::new(),
        };
        let diagnostics = self.diagnostics(&uri);
        vec![publish(&uri, diagnostics)]
    }

    fn open(&mut self, uri: &str, text: String) {
        let path = position::uri_to_path(uri).unwrap_or_else(|| "untitled.lynx".into());
        let analysis = analyze(&path, &text);
        self.documents
            .insert(uri.to_string(), Document { text, analysis });
    }

    fn request(&mut self, request: Request) -> Response {
        let id = request.id.clone();
        let result = match request.method.as_str() {
            request::HoverRequest::METHOD => parse::<HoverParams>(request.params)
                .map(|params| self.hover(params))
                .and_then(to_json),
            request::GotoDefinition::METHOD => parse::<GotoDefinitionParams>(request.params)
                .map(|params| self.definition(params))
                .and_then(to_json),
            request::Completion::METHOD => parse::<CompletionParams>(request.params)
                .map(|params| self.completion(params))
                .and_then(to_json),
            request::Formatting::METHOD => parse::<DocumentFormattingParams>(request.params)
                .map(|params| self.format(params))
                .and_then(to_json),
            method => return error(id, ErrorCode::MethodNotFound, format!("no method {method}")),
        };
        match result {
            Ok(value) => Response::new_ok(id, value),
            Err(message) => error(id, ErrorCode::InvalidParams, message),
        }
    }

    fn document(&self, uri: &Uri) -> Option<&Document> {
        self.documents.get(uri.as_str())
    }

    fn diagnostics(&self, uri: &str) -> Vec<Diagnostic> {
        let Some(document) = self.documents.get(uri) else {
            return Vec::new();
        };
        let analysis = &document.analysis;
        let text = &document.text;
        analysis
            .diagnostics
            .iter()
            .filter_map(|diagnostic| {
                let primary = diagnostic
                    .labels
                    .iter()
                    .find(|label| label.primary && label.span.file == analysis.file)?;
                let mut message = diagnostic.message.clone();
                if !primary.message.is_empty() {
                    message = format!("{message}: {}", primary.message);
                }
                for note in &diagnostic.notes {
                    message.push_str(&format!("\nnote: {note}"));
                }
                for help in &diagnostic.help {
                    message.push_str(&format!("\nhelp: {help}"));
                }
                let related: Vec<DiagnosticRelatedInformation> = diagnostic
                    .labels
                    .iter()
                    .filter(|label| !label.primary)
                    .filter_map(|label| {
                        Some(DiagnosticRelatedInformation {
                            location: location(uri, analysis, label.span)?,
                            message: label.message.clone(),
                        })
                    })
                    .collect();
                Some(Diagnostic {
                    range: position::range(text, primary.span.start, primary.span.end),
                    severity: Some(match diagnostic.severity {
                        lynx_diagnostics::Severity::Error => DiagnosticSeverity::ERROR,
                        lynx_diagnostics::Severity::Warning => DiagnosticSeverity::WARNING,
                        lynx_diagnostics::Severity::Note => DiagnosticSeverity::INFORMATION,
                    }),
                    code: diagnostic
                        .code
                        .map(|code| NumberOrString::String(code.code.to_string())),
                    source: Some("lynx".to_string()),
                    message,
                    related_information: (!related.is_empty()).then_some(related),
                    ..Diagnostic::default()
                })
            })
            .collect()
    }

    fn hover(&self, params: HoverParams) -> Option<Hover> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let (span, text) = document.analysis.hover(offset)?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("```lynx\n{text}\n```"),
            }),
            range: Some(position::range(&document.text, span.start, span.end)),
        })
    }

    fn definition(&self, params: GotoDefinitionParams) -> Option<Location> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let target = document.analysis.definition(offset)?;
        location(at.text_document.uri.as_str(), &document.analysis, target)
    }

    fn completion(&self, params: CompletionParams) -> Option<Vec<CompletionItem>> {
        let at = params.text_document_position;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        Some(
            document
                .analysis
                .completions(offset)
                .into_iter()
                .map(|completion| CompletionItem {
                    label: completion.label,
                    kind: Some(match completion.kind {
                        CompletionKind::Variable => CompletionItemKind::VARIABLE,
                        CompletionKind::Function => CompletionItemKind::FUNCTION,
                        CompletionKind::Field => CompletionItemKind::FIELD,
                        CompletionKind::Method => CompletionItemKind::METHOD,
                        CompletionKind::Class => CompletionItemKind::CLASS,
                        CompletionKind::Struct => CompletionItemKind::STRUCT,
                        CompletionKind::Interface => CompletionItemKind::INTERFACE,
                        CompletionKind::Enum => CompletionItemKind::ENUM,
                        CompletionKind::EnumMember => CompletionItemKind::ENUM_MEMBER,
                        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                    }),
                    detail: completion.detail,
                    ..CompletionItem::default()
                })
                .collect(),
        )
    }

    /// The whole file, formatted, as one edit; nothing when it has syntax errors.
    fn format(&self, params: DocumentFormattingParams) -> Option<Vec<TextEdit>> {
        let document = self.document(&params.text_document.uri)?;
        let analysis = &document.analysis;
        let formatted = lynx_syntax::format(analysis.file, &document.text).ok()?;
        if formatted == document.text {
            return Some(Vec::new());
        }
        Some(vec![TextEdit {
            range: position::range(&document.text, 0, document.text.len() as u32),
            new_text: formatted,
        }])
    }
}

/// A span's location: in the open file at `uri`, or in a file on disk (`lynx:core` is
/// built into the compiler, but its source is in the standard library directory).
fn location(uri: &str, analysis: &Analysis, span: lynx_diagnostics::Span) -> Option<Location> {
    let file = analysis.sources.file(span.file);
    if span.file == analysis.file {
        return Some(Location {
            uri: uri.parse().ok()?,
            range: position::range(file.text(), span.start, span.end),
        });
    }
    let path = if file.name() == "lynx:core" {
        lynx_driver::stdlib_dir().join("core.lynx")
    } else {
        std::path::PathBuf::from(file.name())
    };
    let path = std::path::absolute(&path).ok()?;
    if !path.is_file() {
        return None;
    }
    // Positions in the text that was checked, which is the file's on disk unless it is
    // open with changes.
    let uri: Uri = position::path_to_uri(&path).parse().ok()?;
    Some(Location {
        uri,
        range: position::range(file.text(), span.start, span.end),
    })
}

fn publish(uri: &str, diagnostics: Vec<Diagnostic>) -> Notification {
    let params = PublishDiagnosticsParams {
        uri: uri.parse().expect("the client's URI parses"),
        diagnostics,
        version: None,
    };
    Notification::new(notification::PublishDiagnostics::METHOD.to_string(), params)
}

fn parse<T: serde::de::DeserializeOwned>(
    params: serde_json::Value,
) -> std::result::Result<T, String> {
    serde_json::from_value(params).map_err(|error| error.to_string())
}

fn to_json<T: serde::Serialize>(value: T) -> std::result::Result<serde_json::Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn error(id: RequestId, code: ErrorCode, message: String) -> Response {
    Response::new_err(id, code as i32, message)
}
