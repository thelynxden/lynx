//! The Lynx language server (T22.4): diagnostics, go to definition, hover types,
//! completion, and formatting, from the compiler's own front end.
//!
//! Each change to an open file checks it again, with the modules it imports read from
//! disk. In a Den project (a `lynx.yaml` above the file), `den metadata` says where its
//! packages are; it runs again when `lynx.yaml` or `lynx.lock` changes.

pub mod analysis;
pub mod features;
pub mod position;

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
use features::StdlibExport;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            // `.` for members, `{` in imports, `"` `:` `/` in module paths.
            trigger_characters: Some([".", "{", "\"", ":", "/"].map(String::from).to_vec()),
            ..CompletionOptions::default()
        }),
        signature_help_provider: Some(lsp_types::SignatureHelpOptions {
            trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
            retrigger_characters: Some(vec![")".to_string()]),
            ..Default::default()
        }),
        type_definition_provider: Some(lsp_types::TypeDefinitionProviderCapability::Simple(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(lsp_types::FoldingRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(
            lsp_types::SemanticTokensServerCapabilities::SemanticTokensOptions(
                lsp_types::SemanticTokensOptions {
                    legend: lsp_types::SemanticTokensLegend {
                        token_types: features::TOKEN_TYPES
                            .iter()
                            .map(|t| lsp_types::SemanticTokenType::new(t))
                            .collect(),
                        token_modifiers: features::TOKEN_MODIFIERS
                            .iter()
                            .map(|m| lsp_types::SemanticTokenModifier::new(m))
                            .collect(),
                    },
                    full: Some(lsp_types::SemanticTokensFullOptions::Bool(true)),
                    range: None,
                    work_done_progress_options: Default::default(),
                },
            ),
        ),
        inlay_hint_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Simple(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

/// Finds the packages of the Den project in a directory.
pub type PackageSource = Box<dyn Fn(&Path) -> Option<lynx_driver::Packages>>;

/// Serves one client on `connection` until it shuts down, with packages from Den.
pub fn run(connection: &Connection) -> Result<()> {
    run_with(connection, Box::new(den_packages))
}

/// Like [`run`], with packages from `packages` (tests use a stand-in for Den).
pub fn run_with(connection: &Connection, packages: PackageSource) -> Result<()> {
    connection.initialize(serde_json::to_value(capabilities())?)?;
    let mut server = Server {
        documents: HashMap::new(),
        packages,
        projects: HashMap::new(),
        stdlib: None,
    };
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

struct Server {
    documents: HashMap<String, Document>,
    packages: PackageSource,
    /// Each Den project's packages, with the modification times of its `lynx.yaml` and
    /// `lynx.lock` when they were read.
    projects: HashMap<PathBuf, (Stamp, lynx_driver::Packages)>,
    /// What the standard library exports, read the first time it is needed.
    stdlib: Option<Vec<StdlibExport>>,
}

type Stamp = (Option<SystemTime>, Option<SystemTime>);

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
        let packages = self.packages_for(&path);
        let analysis = analyze(&path, &text, &packages);
        self.documents
            .insert(uri.to_string(), Document { text, analysis });
    }

    /// The packages of the Den project `file` is in, if any.
    fn packages_for(&mut self, file: &Path) -> lynx_driver::Packages {
        let Some(project) = file
            .ancestors()
            .skip(1)
            .find(|dir| dir.join("lynx.yaml").is_file())
        else {
            return lynx_driver::Packages::default();
        };
        let modified = |name: &str| {
            std::fs::metadata(project.join(name))
                .and_then(|m| m.modified())
                .ok()
        };
        let stamp = (modified("lynx.yaml"), modified("lynx.lock"));
        if let Some((known, packages)) = self.projects.get(project)
            && *known == stamp
        {
            return packages.clone();
        }
        let packages = (self.packages)(project).unwrap_or_default();
        // Reading them may have written lynx.lock.
        let stamp = (modified("lynx.yaml"), modified("lynx.lock"));
        self.projects
            .insert(project.to_path_buf(), (stamp, packages.clone()));
        packages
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
            request::SignatureHelpRequest::METHOD => parse(request.params)
                .map(|params| self.signature_help(params))
                .and_then(to_json),
            request::GotoTypeDefinition::METHOD => parse(request.params)
                .map(|params| self.type_definition(params))
                .and_then(to_json),
            request::References::METHOD => parse(request.params)
                .map(|params| self.references(params))
                .and_then(to_json),
            request::DocumentHighlightRequest::METHOD => parse(request.params)
                .map(|params| self.highlights(params))
                .and_then(to_json),
            request::PrepareRenameRequest::METHOD => parse(request.params)
                .and_then(|params| self.prepare_rename(params))
                .and_then(to_json),
            request::Rename::METHOD => parse(request.params)
                .and_then(|params| self.rename(params))
                .and_then(to_json),
            request::DocumentSymbolRequest::METHOD => parse(request.params)
                .map(|params| self.document_symbols(params))
                .and_then(to_json),
            request::WorkspaceSymbolRequest::METHOD => parse(request.params)
                .map(|params| self.workspace_symbols(params))
                .and_then(to_json),
            request::FoldingRangeRequest::METHOD => parse(request.params)
                .map(|params| self.folding_ranges(params))
                .and_then(to_json),
            request::SemanticTokensFullRequest::METHOD => parse(request.params)
                .map(|params| self.semantic_tokens(params))
                .and_then(to_json),
            request::InlayHintRequest::METHOD => parse(request.params)
                .map(|params| self.inlay_hints(params))
                .and_then(to_json),
            request::CodeActionRequest::METHOD => parse(request.params)
                .map(|params| self.code_actions(params))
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
                let (primary, at) = diagnostic
                    .labels
                    .iter()
                    .map(|label| (label, analysis.origin(label.span)))
                    .find(|(label, at)| label.primary && at.file == analysis.file)?;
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
                    range: position::range(text, at.start, at.end),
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
        let hover = document.analysis.hover(offset)?;
        let mut value = format!("```lynx\n{}\n```", hover.code);
        if let Some(documentation) = hover.documentation {
            value.push_str("\n\n---\n\n");
            value.push_str(&documentation);
        }
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: Some(position::range(
                &document.text,
                hover.span.start,
                hover.span.end,
            )),
        })
    }

    fn definition(&self, params: GotoDefinitionParams) -> Option<Location> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let target = document.analysis.definition(offset)?;
        location(
            at.text_document.uri.as_str(),
            &document.analysis,
            document.analysis.origin(target),
        )
    }

    /// What the standard library exports.
    fn stdlib(&mut self) -> &[StdlibExport] {
        self.stdlib.get_or_insert_with(features::stdlib_exports)
    }

    fn completion(&mut self, params: CompletionParams) -> Option<Vec<CompletionItem>> {
        let at = params.text_document_position;
        let uri = at.text_document.uri.as_str().to_string();
        let path = position::uri_to_path(&uri).unwrap_or_else(|| "untitled.lynx".into());
        let packages: Vec<String> = self.packages_for(&path).0.into_keys().collect();
        self.stdlib();
        let stdlib = self.stdlib.as_deref().unwrap_or_default();
        let document = self.documents.get(&uri)?;
        let analysis = &document.analysis;
        let offset = position::offset(&document.text, at.position);
        let completions =
            if let Some(items) = analysis.module_completions(offset, stdlib, &packages) {
                items
            } else if let Some(items) = analysis.import_completions(offset) {
                items
            } else if analysis.in_member_access(offset) {
                analysis.completions(offset)
            } else {
                let mut items = analysis.completions(offset);
                // Imports from the standard library once a name is started.
                if !analysis.prefix_at(offset).is_empty() {
                    let visible: std::collections::HashSet<String> =
                        items.iter().map(|i| i.label.clone()).collect();
                    items.extend(analysis.auto_import_completions(offset, stdlib, &visible));
                }
                items
            };
        // What was typed, in order (`prln` finds `println`); the editor narrows it further.
        let prefix = analysis.prefix_at(offset).to_lowercase();
        let completions: Vec<_> = completions
            .into_iter()
            .filter(|c| features::fuzzy_match(&prefix, &c.label))
            .collect();
        let text = &document.text;
        Some(
            completions
                .into_iter()
                .map(|completion| (completion.import.is_some(), completion))
                .map(|(auto_import, completion)| CompletionItem {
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
                        CompletionKind::Module => CompletionItemKind::MODULE,
                        CompletionKind::File => CompletionItemKind::FILE,
                    }),
                    detail: completion.detail,
                    documentation: completion.documentation.map(|value| {
                        lsp_types::Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value,
                        })
                    }),
                    text_edit: completion.replace.map(|(start, end)| {
                        lsp_types::CompletionTextEdit::Edit(TextEdit {
                            range: position::range(text, start, end),
                            new_text: completion.label.clone(),
                        })
                    }),
                    additional_text_edits: completion.import.map(|(at, insert)| {
                        vec![TextEdit {
                            range: position::range(text, at, at),
                            new_text: insert,
                        }]
                    }),
                    // Auto-imports after what is in scope.
                    sort_text: auto_import.then(|| format!("~{}", completion.label)),
                    label: completion.label,
                    ..CompletionItem::default()
                })
                .collect(),
        )
    }

    fn signature_help(
        &self,
        params: lsp_types::SignatureHelpParams,
    ) -> Option<lsp_types::SignatureHelp> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let help = document.analysis.signature_help(offset)?;
        let utf16 = |text: &str, byte: u32| text[..byte as usize].encode_utf16().count() as u32;
        Some(lsp_types::SignatureHelp {
            signatures: help
                .signatures
                .into_iter()
                .map(|s| lsp_types::SignatureInformation {
                    parameters: Some(
                        s.params
                            .iter()
                            .zip(&s.param_docs)
                            .map(|(&(a, b), doc)| lsp_types::ParameterInformation {
                                label: lsp_types::ParameterLabel::LabelOffsets([
                                    utf16(&s.label, a),
                                    utf16(&s.label, b),
                                ]),
                                documentation: doc.clone().map(lsp_types::Documentation::String),
                            })
                            .collect(),
                    ),
                    documentation: s.documentation.map(|value| {
                        lsp_types::Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value,
                        })
                    }),
                    active_parameter: None,
                    label: s.label,
                })
                .collect(),
            active_signature: Some(help.active_signature),
            active_parameter: Some(help.active_parameter),
        })
    }

    fn type_definition(
        &self,
        params: lsp_types::request::GotoTypeDefinitionParams,
    ) -> Option<Location> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let target = document.analysis.type_definition(offset)?;
        location(
            at.text_document.uri.as_str(),
            &document.analysis,
            document.analysis.origin(target),
        )
    }

    /// The declaration at a position, and every name that refers to it.
    fn occurrences(
        &self,
        at: &lsp_types::TextDocumentPositionParams,
    ) -> Option<(
        &Document,
        lynx_diagnostics::Span,
        Vec<lynx_diagnostics::Span>,
    )> {
        let document = self.document(&at.text_document.uri)?;
        let offset = position::offset(&document.text, at.position);
        let target = document.analysis.target_at(offset)?;
        let spans = document.analysis.references(target);
        Some((document, target, spans))
    }

    fn references(&self, params: lsp_types::ReferenceParams) -> Option<Vec<Location>> {
        let at = &params.text_document_position;
        let (document, target, spans) = self.occurrences(at)?;
        let uri = at.text_document.uri.as_str();
        Some(
            spans
                .into_iter()
                .filter(|s| params.context.include_declaration || *s != target)
                .filter_map(|s| location(uri, &document.analysis, s))
                .collect(),
        )
    }

    fn highlights(
        &self,
        params: lsp_types::DocumentHighlightParams,
    ) -> Option<Vec<lsp_types::DocumentHighlight>> {
        let (document, _, spans) = self.occurrences(&params.text_document_position_params)?;
        Some(
            spans
                .into_iter()
                .filter(|s| s.file == document.analysis.file)
                .map(|s| lsp_types::DocumentHighlight {
                    range: position::range(&document.text, s.start, s.end),
                    kind: Some(lsp_types::DocumentHighlightKind::TEXT),
                })
                .collect(),
        )
    }

    fn prepare_rename(
        &self,
        params: lsp_types::TextDocumentPositionParams,
    ) -> std::result::Result<Option<lsp_types::PrepareRenameResponse>, String> {
        let Some(document) = self.document(&params.text_document.uri) else {
            return Ok(None);
        };
        let analysis = &document.analysis;
        let offset = position::offset(&document.text, params.position);
        let (Some(target), Some((start, end))) =
            (analysis.target_at(offset), analysis.word_at(offset))
        else {
            return Err("there is nothing to rename here".to_string());
        };
        if !analysis.renamable(target) {
            return Err("the standard library's declarations cannot be renamed".to_string());
        }
        Ok(Some(lsp_types::PrepareRenameResponse::Range(
            position::range(&document.text, start, end),
        )))
    }

    // lsp-types' `WorkspaceEdit` keys its changes by `Uri`, which caches parts of itself.
    #[allow(clippy::mutable_key_type)]
    fn rename(
        &self,
        params: lsp_types::RenameParams,
    ) -> std::result::Result<Option<lsp_types::WorkspaceEdit>, String> {
        if !features::valid_name(&params.new_name) {
            return Err(format!("`{}` is not a valid name", params.new_name));
        }
        let at = &params.text_document_position;
        let Some((document, target, spans)) = self.occurrences(at) else {
            return Ok(None);
        };
        if !document.analysis.renamable(target) {
            return Err("the standard library's declarations cannot be renamed".to_string());
        }
        let uri = at.text_document.uri.as_str();
        let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
        for span in spans {
            if let Some(location) = location(uri, &document.analysis, span) {
                changes.entry(location.uri).or_default().push(TextEdit {
                    range: location.range,
                    new_text: params.new_name.clone(),
                });
            }
        }
        Ok(Some(lsp_types::WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    fn document_symbols(
        &self,
        params: lsp_types::DocumentSymbolParams,
    ) -> Option<lsp_types::DocumentSymbolResponse> {
        let document = self.document(&params.text_document.uri)?;
        #[allow(deprecated)]
        fn convert(text: &str, symbol: features::Symbol) -> lsp_types::DocumentSymbol {
            lsp_types::DocumentSymbol {
                name: symbol.name,
                detail: symbol.detail,
                kind: symbol.kind,
                tags: None,
                deprecated: None,
                range: position::range(text, symbol.span.start, symbol.span.end),
                selection_range: position::range(
                    text,
                    symbol.name_span.start,
                    symbol.name_span.end,
                ),
                children: Some(
                    symbol
                        .children
                        .into_iter()
                        .map(|c| convert(text, c))
                        .collect(),
                ),
            }
        }
        Some(lsp_types::DocumentSymbolResponse::Nested(
            document
                .analysis
                .document_symbols()
                .into_iter()
                .map(|s| convert(&document.text, s))
                .collect(),
        ))
    }

    /// Declarations matching the query in the programs of the open files.
    #[allow(deprecated)]
    fn workspace_symbols(
        &self,
        params: lsp_types::WorkspaceSymbolParams,
    ) -> Option<Vec<lsp_types::SymbolInformation>> {
        let query = params.query.to_lowercase();
        let matches = |name: &str| {
            let mut letters = name.to_lowercase().chars().collect::<Vec<_>>().into_iter();
            query.chars().all(|q| letters.any(|c| c == q))
        };
        let mut out: Vec<lsp_types::SymbolInformation> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut uris: Vec<&String> = self.documents.keys().collect();
        uris.sort();
        for uri in uris {
            let document = &self.documents[uri];
            let mut add = |symbol: &features::Symbol, container: Option<&str>| {
                if !matches(&symbol.name) {
                    return;
                }
                let Some(location) = location(uri, &document.analysis, symbol.name_span) else {
                    return;
                };
                if seen.insert((location.uri.as_str().to_string(), symbol.name_span.start)) {
                    out.push(lsp_types::SymbolInformation {
                        name: symbol.name.clone(),
                        kind: symbol.kind,
                        tags: None,
                        deprecated: None,
                        location,
                        container_name: container.map(String::from),
                    });
                }
            };
            for symbol in document.analysis.program_symbols() {
                add(&symbol, None);
                for child in &symbol.children {
                    add(child, Some(&symbol.name));
                }
            }
        }
        Some(out)
    }

    fn folding_ranges(
        &self,
        params: lsp_types::FoldingRangeParams,
    ) -> Option<Vec<lsp_types::FoldingRange>> {
        let document = self.document(&params.text_document.uri)?;
        Some(
            document
                .analysis
                .folding_ranges()
                .into_iter()
                .map(|(start, end, comment)| lsp_types::FoldingRange {
                    start_line: start,
                    end_line: end,
                    kind: comment.then_some(lsp_types::FoldingRangeKind::Comment),
                    ..Default::default()
                })
                .collect(),
        )
    }

    fn semantic_tokens(
        &self,
        params: lsp_types::SemanticTokensParams,
    ) -> Option<lsp_types::SemanticTokensResult> {
        let document = self.document(&params.text_document.uri)?;
        let text = &document.text;
        let mut data = Vec::new();
        let (mut line, mut column) = (0u32, 0u32);
        for token in document.analysis.semantic_tokens() {
            let start = position::position(text, token.start);
            let end = position::position(text, token.end);
            if end.line != start.line {
                continue;
            }
            let delta_line = start.line - line;
            let delta_start = if delta_line == 0 {
                start.character - column
            } else {
                start.character
            };
            data.push(lsp_types::SemanticToken {
                delta_line,
                delta_start,
                length: end.character - start.character,
                token_type: token.kind,
                token_modifiers_bitset: token.modifiers,
            });
            line = start.line;
            column = start.character;
        }
        Some(lsp_types::SemanticTokensResult::Tokens(
            lsp_types::SemanticTokens {
                result_id: None,
                data,
            },
        ))
    }

    fn inlay_hints(&self, params: lsp_types::InlayHintParams) -> Option<Vec<lsp_types::InlayHint>> {
        let document = self.document(&params.text_document.uri)?;
        let text = &document.text;
        Some(
            document
                .analysis
                .inlay_hints()
                .into_iter()
                .map(|(at, label)| lsp_types::InlayHint {
                    position: position::position(text, at),
                    label: lsp_types::InlayHintLabel::String(label),
                    kind: Some(lsp_types::InlayHintKind::TYPE),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                })
                .filter(|hint| {
                    hint.position >= params.range.start && hint.position <= params.range.end
                })
                .collect(),
        )
    }

    /// Quick fixes: imports for names the standard library exports.
    fn code_actions(
        &mut self,
        params: lsp_types::CodeActionParams,
    ) -> Option<Vec<lsp_types::CodeActionOrCommand>> {
        self.stdlib();
        let stdlib = self.stdlib.as_deref().unwrap_or_default();
        let uri = params.text_document.uri.clone();
        let document = self.documents.get(uri.as_str())?;
        let text = &document.text;
        let mut actions = Vec::new();
        for diagnostic in &params.context.diagnostics {
            let unknown = matches!(
                &diagnostic.code,
                Some(NumberOrString::String(code)) if code == "E0100" || code == "E0119"
            );
            if !unknown {
                continue;
            }
            let start = position::offset(text, diagnostic.range.start) as usize;
            let end = position::offset(text, diagnostic.range.end) as usize;
            let name = text[start..end].trim();
            for (index, (title, (at, insert))) in document
                .analysis
                .import_fixes(name, stdlib)
                .into_iter()
                .enumerate()
            {
                let edit = TextEdit {
                    range: position::range(text, at, at),
                    new_text: insert,
                };
                actions.push(lsp_types::CodeActionOrCommand::CodeAction(
                    lsp_types::CodeAction {
                        title,
                        kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                        diagnostics: Some(vec![diagnostic.clone()]),
                        edit: Some(lsp_types::WorkspaceEdit {
                            changes: Some(HashMap::from([(uri.clone(), vec![edit])])),
                            ..Default::default()
                        }),
                        is_preferred: Some(index == 0),
                        ..Default::default()
                    },
                ));
            }
        }
        Some(actions)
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
    let path = without_dots(&std::path::absolute(&path).ok()?);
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

/// The packages `den metadata` lists for the project in `dir`: Den from the directory of
/// this server (where the installers put both), else from the `PATH`.
fn den_packages(dir: &Path) -> Option<lynx_driver::Packages> {
    let name = format!("den{}", std::env::consts::EXE_SUFFIX);
    let den = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(&name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(&name));
    let output = std::process::Command::new(&den)
        .arg("metadata")
        .arg("--color=never")
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => packages_from_metadata(&output.stdout),
        Ok(output) => {
            eprintln!(
                "lynx-lsp: `den metadata` in {} failed: {}",
                dir.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            None
        }
        Err(error) => {
            eprintln!("lynx-lsp: cannot run {}: {error}", den.display());
            None
        }
    }
}

/// The `packages` of `den metadata`'s output.
pub fn packages_from_metadata(json: &[u8]) -> Option<lynx_driver::Packages> {
    let mut value: serde_json::Value = serde_json::from_slice(json).ok()?;
    serde_json::from_value(value.get_mut("packages")?.take()).ok()
}

/// `path` without `.` and `..` (which `std::path::absolute` keeps outside Windows), and
/// without following links, which could move it away from the folder the editor shows.
fn without_dots(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_are_removed_from_paths() {
        assert_eq!(
            without_dots(Path::new(
                "/repo/crates/lynx_driver/../../stdlib/./core.lynx"
            )),
            PathBuf::from("/repo/stdlib/core.lynx")
        );
    }
}
