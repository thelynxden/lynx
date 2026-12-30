//! The Lynx language server (T22.4): diagnostics, go to definition, hover types,
//! completion, and formatting, from the compiler's own front end.
//!
//! Each change to an open file checks it again, and the open files that import it, with
//! the text of open files as it is in the editor and the others read from disk. In a Den
//! project (a `project.lynxb` or `lynx.yaml` above the file), `den metadata` says where its packages are; it
//! runs again when that file or `lynx.lock` changes. Questions about a whole project,
//! such as who uses a declaration, are answered from a program made of all its files.
//!
//! Declarations of packages and of the standard library are shown as Referenceable Lynx
//! (`.r.lynx`): files this server writes, with what a module offers but not its code.
//! Everything works in them as in the sources they come from.

pub mod actions;
pub mod analysis;
pub mod complete;
pub mod edits;
pub mod features;
pub mod position;
pub mod program;
pub mod shown;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::Notification as _;
use lsp_types::request::Request as _;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, Diagnostic,
    DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentFormattingParams,
    GotoDefinitionParams, Hover, HoverContents, HoverParams, HoverProviderCapability, Location,
    MarkupContent, MarkupKind, NumberOrString, OneOf, PublishDiagnosticsParams, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Uri, notification, request,
};

use analysis::{Analysis, Completion, CompletionKind, analyze_with};
use complete::Place;
use features::StdlibExport;
use lynx_diagnostics::{FileId, Span};
use program::{Callable, Project};
use shown::Shown;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(
            TextDocumentSyncKind::INCREMENTAL,
        )),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            // `.` for members, `{` in imports and struct literals, `"` `:` `/` in module
            // paths, `@` for annotations and documentation tags.
            trigger_characters: Some([".", "{", "\"", ":", "/", "@"].map(String::from).to_vec()),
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
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Options(
            lsp_types::CodeActionOptions {
                code_action_kinds: Some(vec![
                    lsp_types::CodeActionKind::QUICKFIX,
                    lsp_types::CodeActionKind::REFACTOR,
                    lsp_types::CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                ]),
                ..Default::default()
            },
        )),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        declaration_provider: Some(lsp_types::DeclarationCapability::Simple(true)),
        implementation_provider: Some(lsp_types::ImplementationProviderCapability::Simple(true)),
        call_hierarchy_provider: Some(lsp_types::CallHierarchyServerCapability::Simple(true)),
        selection_range_provider: Some(lsp_types::SelectionRangeProviderCapability::Simple(true)),
        document_link_provider: Some(lsp_types::DocumentLinkOptions {
            resolve_provider: Some(false),
            work_done_progress_options: Default::default(),
        }),
        code_lens_provider: Some(lsp_types::CodeLensOptions {
            resolve_provider: Some(false),
        }),
        ..ServerCapabilities::default()
    }
}

/// Finds the packages of the Den project in a directory.
pub type PackageSource = Box<dyn Fn(&Path) -> Option<lynx_driver::Packages>>;

/// What the client chooses, in `initializationOptions` and `workspace/didChangeConfiguration`
/// (under `lynx`).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Go to definition shows packages and the standard library as Referenceable Lynx;
    /// otherwise, as their source.
    pub reference_files: bool,
    /// Lenses that count uses, and ones that run programs and tests. They name the VS Code
    /// extension's commands, so other clients have to ask for them.
    pub code_lens: bool,
    pub type_hints: bool,
    pub parameter_hints: bool,
    /// Completing a call shows its parameters, with VS Code's command for that.
    pub trigger_parameter_hints: bool,
}

/// `text` with a name at `offset`, if there is none, and a `;` if nothing follows it.
fn finished(text: &str, offset: usize) -> String {
    let (before, after) = text.split_at(offset);
    let name = if features::word_start(before) == offset {
        "x"
    } else {
        ""
    };
    let ends = after.lines().next().is_none_or(|l| l.trim().is_empty());
    format!("{before}{name}{}{after}", if ends { ";" } else { "" })
}

/// Whether a completion is an annotation, which only fits after `@`.
fn is_annotation(completion: &Completion) -> bool {
    completion
        .detail
        .as_ref()
        .is_some_and(|detail| detail.starts_with("annotation "))
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            reference_files: true,
            code_lens: false,
            type_hints: true,
            parameter_hints: true,
            trigger_parameter_hints: false,
        }
    }
}

/// Serves one client on `connection` until it shuts down, with packages from Den.
pub fn run(connection: &Connection) -> Result<()> {
    run_with(connection, Box::new(den_packages), shown::directory())
}

/// Like [`run`], with packages from `packages` (tests use a stand-in for Den), and
/// Referenceable Lynx written into `reference_dir`.
pub fn run_with(
    connection: &Connection,
    packages: PackageSource,
    reference_dir: PathBuf,
) -> Result<()> {
    let mut announced = serde_json::to_value(capabilities())?;
    // lsp-types has no field for it yet.
    announced["typeHierarchyProvider"] = serde_json::Value::Bool(true);
    let params = connection.initialize(announced)?;
    let params: lsp_types::InitializeParams = serde_json::from_value(params)?;
    let mut server = Server::new(&params, packages, reference_dir);
    let mut pending: VecDeque<Message> = VecDeque::new();
    loop {
        // Everything that arrived is taken at once: when keys are typed faster than a
        // program is checked, only the last text is.
        while let Ok(message) = connection.receiver.try_recv() {
            pending.push_back(message);
        }
        let Some(message) = pending.pop_front() else {
            for out in server.refresh() {
                connection.sender.send(Message::Notification(out))?;
            }
            match connection.receiver.recv() {
                Ok(message) => pending.push_back(message),
                Err(_) => return Ok(()),
            }
            continue;
        };
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                if cancelled(&pending, &request.id) {
                    let response = error(
                        request.id,
                        ErrorCode::RequestCanceled,
                        "cancelled".to_string(),
                    );
                    connection.sender.send(Message::Response(response))?;
                    continue;
                }
                for out in server.refresh() {
                    connection.sender.send(Message::Notification(out))?;
                }
                // Half-typed code can reach corners a feature was not written for. That costs
                // this answer, not the server.
                let id = request.id.clone();
                let answer = AssertUnwindSafe(|| server.request(request));
                let response = std::panic::catch_unwind(answer).unwrap_or_else(|_| {
                    let message = "lynx-lsp failed; this is a bug".to_string();
                    error(id, ErrorCode::InternalError, message)
                });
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
}

/// Whether the client already took back the request `id`.
fn cancelled(pending: &VecDeque<Message>, id: &RequestId) -> bool {
    pending.iter().any(|message| {
        matches!(message, Message::Notification(n)
            if n.method == "$/cancelRequest"
                && serde_json::from_value::<RequestId>(n.params["id"].clone())
                    .is_ok_and(|other| other == *id))
    })
}

struct Document {
    path: PathBuf,
    text: String,
    version: Option<i32>,
    /// Of the text, or, for Referenceable Lynx, of the source it comes from.
    analysis: Analysis,
    /// The Referenceable Lynx this document shows.
    shown: Option<Rc<Shown>>,
    /// The source of a package or of the standard library, which is not the user's to change.
    foreign: bool,
}

impl Document {
    /// The offset in the analyzed text of a position in the document. `None` in the parts of
    /// Referenceable Lynx that are not from the source.
    fn offset(&self, at: lsp_types::Position) -> Option<u32> {
        let offset = position::offset(&self.text, at);
        match &self.shown {
            Some(shown) => shown.reference.to_source(offset),
            None => Some(offset),
        }
    }

    /// The range in the document of a part of the analyzed text.
    fn range(&self, start: u32, end: u32) -> Option<lsp_types::Range> {
        let (start, end) = match &self.shown {
            Some(shown) => shown.reference.to_reference(start, end)?,
            None => (start, end),
        };
        Some(position::range(&self.text, start, end))
    }

    /// Whether the document is the user's own code.
    fn editable(&self) -> bool {
        self.shown.is_none() && !self.foreign && !is_reference(&self.path)
    }
}

fn is_reference(path: &Path) -> bool {
    path.to_string_lossy()
        .ends_with(lynx_syntax::REFERENCE_SUFFIX)
}

struct Server {
    documents: HashMap<String, Document>,
    /// Documents whose text changed since they were checked.
    changed: Vec<String>,
    settings: Settings,
    /// Whether the client can insert text with places for the cursor in it.
    snippets: bool,
    /// The folders the editor has open.
    folders: Vec<PathBuf>,
    packages: PackageSource,
    /// Each Den project's packages, with the modification times of its project file and
    /// `lynx.lock` when they were read.
    projects: HashMap<PathBuf, (Stamp, lynx_driver::Packages)>,
    /// The packages that the files below a package's directory can import.
    package_roots: HashMap<PathBuf, lynx_driver::Packages>,
    /// What the standard library exports, read the first time it is needed.
    stdlib: Option<Rc<Vec<StdlibExport>>>,
    /// What each Den project's packages export.
    package_exports: HashMap<PathBuf, (Stamp, Rc<Vec<StdlibExport>>)>,
    reference_dir: PathBuf,
    /// Referenceable Lynx written so far, by the source's path.
    shown: RefCell<HashMap<PathBuf, Rc<Shown>>>,
    /// The program of all of a project's files, by its directory, and the `revision` it
    /// was made in.
    programs: RefCell<HashMap<PathBuf, (u64, Rc<Project>)>>,
    /// Counts changes to any file.
    revision: u64,
}

type Stamp = (Option<SystemTime>, Option<SystemTime>);

fn stamp(project: &Path) -> Stamp {
    let modified = |name: &str| {
        std::fs::metadata(project.join(name))
            .and_then(|m| m.modified())
            .ok()
    };
    (
        lynx_driver::PROJECT_FILES
            .iter()
            .find_map(|name| modified(name)),
        modified("lynx.lock"),
    )
}

/// The directory of the Den project `file` is in.
fn den_project(file: &Path) -> Option<&Path> {
    file.ancestors()
        .skip(1)
        .find(|dir| lynx_driver::is_project(dir))
}

impl Server {
    fn new(
        params: &lsp_types::InitializeParams,
        packages: PackageSource,
        reference_dir: PathBuf,
    ) -> Server {
        #[allow(deprecated)]
        let root = params.root_uri.iter().cloned();
        let folders = params
            .workspace_folders
            .iter()
            .flatten()
            .map(|folder| folder.uri.clone())
            .chain(root)
            .filter_map(|uri| position::uri_to_path(uri.as_str()))
            .map(|path| lynx_driver::canonical(&path))
            .collect();
        let settings = params
            .initialization_options
            .clone()
            .and_then(|options| serde_json::from_value(options).ok())
            .unwrap_or_default();
        Server {
            documents: HashMap::new(),
            changed: Vec::new(),
            settings,
            snippets: params
                .capabilities
                .text_document
                .as_ref()
                .and_then(|t| t.completion.as_ref())
                .and_then(|c| c.completion_item.as_ref())
                .and_then(|i| i.snippet_support)
                .unwrap_or(false),
            folders,
            packages,
            projects: HashMap::new(),
            package_roots: HashMap::new(),
            stdlib: None,
            package_exports: HashMap::new(),
            reference_dir,
            shown: RefCell::default(),
            programs: RefCell::default(),
            revision: 0,
        }
    }

    fn notification(&mut self, notification: Notification) -> Vec<Notification> {
        match notification.method.as_str() {
            notification::DidOpenTextDocument::METHOD => {
                if let Ok(params) = parse::<DidOpenTextDocumentParams>(notification.params) {
                    let document = params.text_document;
                    let uri = document.uri.as_str().to_string();
                    self.open(&uri, document.text, Some(document.version));
                    self.touch(&uri);
                }
            }
            notification::DidChangeTextDocument::METHOD => {
                if let Ok(params) = parse::<DidChangeTextDocumentParams>(notification.params) {
                    let uri = params.text_document.uri.as_str().to_string();
                    if let Some(document) = self.documents.get_mut(&uri) {
                        edits::apply(&mut document.text, params.content_changes);
                        document.version = Some(params.text_document.version);
                        self.touch(&uri);
                    }
                }
            }
            notification::DidCloseTextDocument::METHOD => {
                if let Ok(params) = parse::<DidCloseTextDocumentParams>(notification.params) {
                    let uri = params.text_document.uri.as_str().to_string();
                    let closed = self.documents.remove(&uri);
                    self.changed.retain(|other| *other != uri);
                    self.revision += 1;
                    // Files that import it see what is on disk again.
                    if let Some(closed) = closed {
                        self.touch_importers(&closed.path);
                    }
                    return vec![publish(&uri, Vec::new(), None)];
                }
            }
            // Files changed outside the editor, or files that are not open were saved.
            notification::DidChangeWatchedFiles::METHOD => {
                self.revision += 1;
                self.changed = self.documents.keys().cloned().collect();
                self.changed.sort();
            }
            notification::DidChangeConfiguration::METHOD => {
                let settings = notification.params["settings"]["lynx"].clone();
                if let Ok(settings) = serde_json::from_value(settings) {
                    self.settings = settings;
                }
            }
            notification::DidChangeWorkspaceFolders::METHOD => {
                if let Ok(params) =
                    parse::<lsp_types::DidChangeWorkspaceFoldersParams>(notification.params)
                {
                    let paths = |folders: Vec<lsp_types::WorkspaceFolder>| -> Vec<PathBuf> {
                        folders
                            .iter()
                            .filter_map(|f| position::uri_to_path(f.uri.as_str()))
                            .map(|path| lynx_driver::canonical(&path))
                            .collect()
                    };
                    let removed = paths(params.event.removed);
                    self.folders.retain(|folder| !removed.contains(folder));
                    self.folders.extend(paths(params.event.added));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Marks a document, and the open ones that import it, to be checked again.
    fn touch(&mut self, uri: &str) {
        self.revision += 1;
        if !self.changed.iter().any(|other| other == uri) {
            self.changed.insert(0, uri.to_string());
        }
        if let Some(document) = self.documents.get(uri) {
            let path = document.path.clone();
            self.touch_importers(&path);
        }
    }

    fn touch_importers(&mut self, path: &Path) {
        let path = lynx_driver::canonical(path);
        let mut importers: Vec<String> = self
            .documents
            .iter()
            .filter(|(uri, document)| {
                document.shown.is_none()
                    && !self.changed.contains(uri)
                    && document.analysis.module.units.iter().any(|unit| {
                        let name = document.analysis.sources.file(unit.file).name();
                        unit.file != document.analysis.file
                            && lynx_driver::canonical(Path::new(name)) == path
                    })
            })
            .map(|(uri, _)| uri.clone())
            .collect();
        importers.sort();
        self.changed.extend(importers);
    }

    /// Checks the documents that changed, and says what is wrong with them.
    fn refresh(&mut self) -> Vec<Notification> {
        let mut out = Vec::new();
        for uri in std::mem::take(&mut self.changed) {
            let Some(document) = self.documents.get_mut(&uri) else {
                continue;
            };
            let (text, version) = (std::mem::take(&mut document.text), document.version);
            self.open(&uri, text, version);
            out.push(publish(&uri, self.diagnostics(&uri), version));
        }
        out
    }

    /// The text of the open files that can be edited, by path: it can be newer than what
    /// is on disk.
    fn open_texts(&self, except: Option<&Path>) -> HashMap<PathBuf, String> {
        self.documents
            .values()
            .filter(|document| document.editable() && Some(document.path.as_path()) != except)
            .map(|document| {
                (
                    lynx_driver::canonical(&document.path),
                    document.text.clone(),
                )
            })
            .collect()
    }

    fn open(&mut self, uri: &str, text: String, version: Option<i32>) {
        // A new file has no path yet (`untitled:Untitled-1`), but a name of its own.
        let path = position::uri_to_path(uri)
            .unwrap_or_else(|| format!("{}.lynx", uri.replace([':', '/', '\\'], "-")).into());
        let shown = is_reference(&path).then(|| self.shown_at(&path)).flatten();
        let (analyzed, source) = match &shown {
            // Its source, which is checked instead.
            Some(shown) => (shown.source.clone(), shown.text.clone()),
            None => (path.clone(), text.clone()),
        };
        let packages = self.packages_for(&analyzed);
        let texts = self.open_texts(Some(&path));
        let analysis = analyze_with(&analyzed, &source, &packages, texts);
        let foreign = shown::place(&lynx_driver::canonical(&path), &self.folders).is_some();
        self.documents.insert(
            uri.to_string(),
            Document {
                path,
                text,
                version,
                analysis,
                shown,
                foreign,
            },
        );
    }

    /// The packages that `file` can import: those of the Den project it is in, or, for a
    /// package's file, those of the project that uses the package.
    fn packages_for(&mut self, file: &Path) -> lynx_driver::Packages {
        let canonical = lynx_driver::canonical(file);
        if let Some(packages) = canonical
            .ancestors()
            .find_map(|dir| self.package_roots.get(dir))
        {
            return packages.clone();
        }
        // Running Den in a downloaded package would write a lynx.lock there, and Den then
        // refuses the package, because its files are not those that were published.
        if shown::downloaded_package(&canonical).is_some() {
            return lynx_driver::Packages::default();
        }
        let Some(project) = den_project(file).map(Path::to_path_buf) else {
            return lynx_driver::Packages::default();
        };
        if let Some((known, packages)) = self.projects.get(&project)
            && *known == stamp(&project)
        {
            return packages.clone();
        }
        let packages = (self.packages)(&project).unwrap_or_default();
        for package in packages.0.values() {
            let root = lynx_driver::canonical(&package.root);
            // A package that is edited in its own project keeps that project's packages.
            if shown::downloaded_package(&root).is_some() {
                self.package_roots.insert(root, packages.clone());
            }
        }
        // Reading them may have written lynx.lock.
        self.projects
            .insert(project.clone(), (stamp(&project), packages.clone()));
        packages
    }

    /// The program of all files of the project that a document is in, when it has more to
    /// say than the document's own program.
    fn project(&self, document: &Document) -> Option<Rc<Project>> {
        if document.shown.is_some() {
            return None;
        }
        let path = std::path::absolute(&document.path).ok()?;
        let (root, deep) = match den_project(&path) {
            Some(project) => (project.to_path_buf(), true),
            None => (path.parent()?.to_path_buf(), false),
        };
        // A file that is not on disk yet has no neighbors.
        if !path.is_file() || shown::downloaded_package(&path).is_some() {
            return None;
        }
        if let Some((revision, program)) = self.programs.borrow().get(&root)
            && *revision == self.revision
        {
            return Some(program.clone());
        }
        let imports: String = program::project_files(&root, deep)
            .iter()
            .map(|file| format!("import \"./{file}\";\n"))
            .collect();
        let packages = self
            .projects
            .get(&root)
            .map(|(_, packages)| packages.clone())
            .unwrap_or_default();
        let analysis = analyze_with(
            &root.join("__project.lynx"),
            &imports,
            &packages,
            self.open_texts(None),
        );
        let program = Rc::new(Project::new(analysis));
        self.programs
            .borrow_mut()
            .insert(root, (self.revision, program.clone()));
        Some(program)
    }

    /// Asks `question` about the declaration at `target` of a document's program: of the
    /// whole project's program when it has the declaration, else of the document's.
    fn ask<T>(
        &self,
        document: &Document,
        target: Span,
        question: impl Fn(&Analysis, Span) -> T,
    ) -> (T, Option<Rc<Project>>) {
        if let Some(project) = self.project(document)
            && let Some(there) = project.translate(&document.analysis, target)
        {
            let answer = question(&project.analysis, there);
            return (answer, Some(project));
        }
        (question(&document.analysis, target), None)
    }

    // Referenceable Lynx.

    /// The Referenceable Lynx a file in `reference_dir` has, also when an earlier server
    /// wrote it.
    fn shown_at(&mut self, path: &Path) -> Option<Rc<Shown>> {
        let known = self
            .shown
            .borrow()
            .values()
            .find(|shown| shown.path == path)
            .cloned();
        if known.is_some() {
            return known;
        }
        let source = shown::source_of(path)?;
        let text = std::fs::read_to_string(&source).ok()?;
        let packages = self.packages_for(&source);
        let analysis = analyze_with(&source, &text, &packages, HashMap::new());
        self.show(&analysis, analysis.file, &source)
    }

    /// Writes the Referenceable Lynx of a file of a package or the standard library, unless
    /// it is there. `None` for the user's own files.
    fn show(&self, analysis: &Analysis, file: FileId, source: &Path) -> Option<Rc<Shown>> {
        let source = lynx_driver::canonical(source);
        let place = shown::place(&source, &self.folders)?;
        let text = analysis.sources.file(file).text();
        if let Some(shown) = self.shown.borrow().get(&source)
            && shown.text == text
        {
            return Some(shown.clone());
        }
        let reference = lynx_syntax::reference(&analysis.module, file, text, &place.name);
        let shown = Rc::new(shown::write(
            &self.reference_dir,
            &place,
            &source,
            text,
            reference,
        )?);
        self.shown.borrow_mut().insert(source, shown.clone());
        Some(shown)
    }

    /// Where an editor finds a span: in an open document, in Referenceable Lynx, or in a
    /// file on disk. `source` asks for the source, not Referenceable Lynx.
    fn location(&self, analysis: &Analysis, span: Span, source: bool) -> Option<Location> {
        let span = analysis.origin(span);
        let file = analysis.sources.file(span.file);
        let given = if file.name() == "lynx:core" {
            // Built into the compiler, but its source is in the standard library directory.
            lynx_driver::stdlib_dir().join("core.lynx")
        } else {
            PathBuf::from(file.name())
        };
        let same = |uri: &str| -> Option<Location> {
            Some(Location {
                uri: uri.parse().ok()?,
                range: position::range(file.text(), span.start, span.end),
            })
        };
        // The client's own name for a file that is open.
        let open = self.documents.iter().find(|(_, document)| {
            document.shown.is_none()
                && (document.path == given
                    || (document.path.is_file()
                        && lynx_driver::canonical(&document.path)
                            == lynx_driver::canonical(&given)))
        });
        if !source
            && self.settings.reference_files
            && let Some(shown) = self.show(analysis, span.file, &given)
            && let Some((start, end)) = shown.reference.to_reference(span.start, span.end)
        {
            return Some(Location {
                uri: position::path_to_uri(&shown.path).parse().ok()?,
                range: position::range(&shown.reference.text, start, end),
            });
        }
        if let Some((uri, _)) = open {
            return same(uri);
        }
        let path = without_dots(&std::path::absolute(&given).ok()?);
        if !path.is_file() {
            return None;
        }
        same(&position::path_to_uri(&path))
    }

    /// Like [`Server::location`], for lists of uses: without those inside the code of
    /// packages and the standard library, which is not the user's to look at or change.
    fn use_location(&self, analysis: &Analysis, span: Span) -> Option<Location> {
        let name = analysis.sources.file(span.file).name();
        let path = if name == "lynx:core" {
            lynx_driver::stdlib_dir().join("core.lynx")
        } else {
            PathBuf::from(name)
        };
        if shown::place(&lynx_driver::canonical(&path), &self.folders).is_some() {
            let shown = self.show(analysis, span.file, &path)?;
            shown.reference.to_reference(span.start, span.end)?;
        }
        self.location(analysis, span, false)
    }

    fn request(&mut self, request: Request) -> Response {
        let id = request.id.clone();
        /// Parses the parameters, asks, and answers.
        macro_rules! answer {
            ($method:ident) => {
                parse(request.params)
                    .map(|params| self.$method(params))
                    .and_then(to_json)
            };
        }
        let result = match request.method.as_str() {
            request::HoverRequest::METHOD => answer!(hover),
            request::GotoDefinition::METHOD | request::GotoDeclaration::METHOD => {
                answer!(definition)
            }
            request::GotoImplementation::METHOD => answer!(implementation),
            request::Completion::METHOD => answer!(completion),
            request::Formatting::METHOD => answer!(format),
            request::RangeFormatting::METHOD => answer!(format_range),
            request::SignatureHelpRequest::METHOD => answer!(signature_help),
            request::GotoTypeDefinition::METHOD => answer!(type_definition),
            request::References::METHOD => answer!(references),
            request::DocumentHighlightRequest::METHOD => answer!(highlights),
            request::PrepareRenameRequest::METHOD => parse(request.params)
                .and_then(|params| self.prepare_rename(params))
                .and_then(to_json),
            request::Rename::METHOD => parse(request.params)
                .and_then(|params| self.rename(params))
                .and_then(to_json),
            request::DocumentSymbolRequest::METHOD => answer!(document_symbols),
            request::WorkspaceSymbolRequest::METHOD => answer!(workspace_symbols),
            request::FoldingRangeRequest::METHOD => answer!(folding_ranges),
            request::SelectionRangeRequest::METHOD => answer!(selection_ranges),
            request::SemanticTokensFullRequest::METHOD => answer!(semantic_tokens),
            request::InlayHintRequest::METHOD => answer!(inlay_hints),
            request::CodeActionRequest::METHOD => answer!(code_actions),
            request::CodeLensRequest::METHOD => answer!(code_lenses),
            request::DocumentLinkRequest::METHOD => answer!(document_links),
            request::CallHierarchyPrepare::METHOD => answer!(prepare_calls),
            request::CallHierarchyIncomingCalls::METHOD => answer!(incoming_calls),
            request::CallHierarchyOutgoingCalls::METHOD => answer!(outgoing_calls),
            request::TypeHierarchyPrepare::METHOD => answer!(prepare_types),
            request::TypeHierarchySupertypes::METHOD => answer!(supertypes),
            request::TypeHierarchySubtypes::METHOD => answer!(subtypes),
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
        // The problems of a package are its authors'.
        if !document.editable() {
            return Vec::new();
        }
        let analysis = &document.analysis;
        let text = &document.text;
        let unused = analysis
            .unused_imports()
            .into_iter()
            .map(|(span, names, _)| Diagnostic {
                range: position::range(text, span.start, span.end),
                severity: Some(DiagnosticSeverity::HINT),
                code: Some(NumberOrString::String(UNUSED_IMPORT.to_string())),
                source: Some("lynx".to_string()),
                message: format!("`{names}` is imported but not used"),
                tags: Some(vec![DiagnosticTag::UNNECESSARY]),
                ..Diagnostic::default()
            });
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
                            location: self.location(analysis, label.span, false)?,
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
                    code_description: diagnostic.code.and_then(|code| {
                        Some(lsp_types::CodeDescription {
                            href: format!("{DOCS}/{}", code.code).parse().ok()?,
                        })
                    }),
                    tags: match diagnostic.code.map(|code| code.code) {
                        Some("E0121") => Some(vec![DiagnosticTag::UNNECESSARY]),
                        Some("E0148") => Some(vec![DiagnosticTag::DEPRECATED]),
                        _ => None,
                    },
                    source: Some("lynx".to_string()),
                    message,
                    related_information: (!related.is_empty()).then_some(related),
                    ..Diagnostic::default()
                })
            })
            .chain(unused)
            .collect()
    }

    fn hover(&self, params: HoverParams) -> Option<Hover> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = document.offset(at.position)?;
        let hover = document.analysis.hover(offset)?;
        let mut value = format!("```lynx\n{}\n```", hover.code);
        if let Some(documentation) = hover.documentation {
            value.push_str("\n\n---\n\n");
            value.push_str(&documentation);
        }
        if let Some(page) = hover.page {
            value.push_str(&format!("\n\n[Reference]({page})"));
        }
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: document.range(hover.span.start, hover.span.end),
        })
    }

    fn definition(&self, params: GotoDefinitionParams) -> Option<Location> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = document.offset(at.position)?;
        let analysis = &document.analysis;
        // The module string of an import goes to the module.
        if let Some((_, file)) = analysis
            .module_links()
            .into_iter()
            .find(|(span, _)| span.start <= offset && offset <= span.end)
        {
            return self.module_location(analysis, file);
        }
        self.location(analysis, analysis.definition(offset)?, false)
    }

    /// The start of a module.
    fn module_location(&self, analysis: &Analysis, file: FileId) -> Option<Location> {
        let path = PathBuf::from(analysis.sources.file(file).name());
        let start = lsp_types::Range::default();
        if self.settings.reference_files
            && let Some(shown) = self.show(analysis, file, &path)
        {
            return Some(Location {
                uri: position::path_to_uri(&shown.path).parse().ok()?,
                range: start,
            });
        }
        let span = Span {
            file,
            start: 0,
            end: 0,
        };
        self.location(analysis, span, true)
    }

    /// What implements an interface or a method, in the whole project. For anything else,
    /// its source, also when it is in a package.
    fn implementation(&self, params: GotoDefinitionParams) -> Option<Vec<Location>> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let target = document.analysis.target_at(document.offset(at.position)?)?;
        let (found, project) = self.ask(document, target, Analysis::implementations);
        let analysis = project
            .as_ref()
            .map_or(&document.analysis, |project| &project.analysis);
        let mut out: Vec<Location> = found
            .into_iter()
            .filter_map(|span| self.location(analysis, span, true))
            .collect();
        if out.is_empty() {
            out.extend(self.location(&document.analysis, target, true));
        }
        Some(out)
    }

    /// What the standard library exports.
    fn stdlib(&mut self) -> Rc<Vec<StdlibExport>> {
        self.stdlib
            .get_or_insert_with(|| Rc::new(features::stdlib_exports()))
            .clone()
    }

    /// Everything the file at `uri` could import: from the standard library, the project's
    /// packages, and its other files.
    fn importable(&mut self, uri: &str) -> Vec<StdlibExport> {
        let mut out = self.stdlib().as_ref().clone();
        let Some(path) = self.documents.get(uri).map(|d| d.path.clone()) else {
            return out;
        };
        let packages = self.packages_for(&path);
        if let Some(project) = den_project(&path).map(Path::to_path_buf) {
            let now = stamp(&project);
            let known = self
                .package_exports
                .get(&project)
                .filter(|(known, _)| *known == now)
                .map(|(_, exports)| exports.clone());
            let exports = known.unwrap_or_else(|| {
                let exports = Rc::new(features::package_exports(&project, &packages));
                self.package_exports.insert(project, (now, exports.clone()));
                exports
            });
            out.extend(exports.iter().cloned());
        }
        if let Some(document) = self.documents.get(uri)
            && let Some(project) = self.project(document)
        {
            out.extend(features::project_exports(&project.analysis, &path));
        }
        out
    }

    fn completion(&mut self, params: CompletionParams) -> Option<lsp_types::CompletionList> {
        let trigger = params.context.and_then(|c| c.trigger_character);
        let at = params.text_document_position;
        let uri = at.text_document.uri.as_str().to_string();
        let path = self
            .documents
            .get(&uri)
            .filter(|d| d.editable())?
            .path
            .clone();
        let known = self.packages_for(&path);
        let packages: Vec<String> = known.0.keys().cloned().collect();
        let importable = self.importable(&uri);
        let document = self.documents.get(&uri)?;
        let offset = position::offset(&document.text, at.position);
        // `value.` is a syntax error until its name is typed, and annotation processors do
        // not run then: what they generate is found in the code as it will probably be.
        let finished = (document.analysis.broken && document.analysis.processors)
            .then(|| {
                let text = finished(&document.text, offset as usize);
                analyze_with(&path, &text, &known, self.open_texts(Some(&path)))
            })
            .filter(|analysis| !analysis.broken);
        let analysis = finished.as_ref().unwrap_or(&document.analysis);
        let mut whole_methods = Vec::new();
        let prefix = analysis.prefix_at(offset);
        let mut incomplete = false;
        let completions =
            if let Some(items) = analysis.module_completions(offset, &importable, &packages) {
                items
            } else if matches!(trigger.as_deref(), Some("\"" | "/")) {
                // They open the path of an import, and mean nothing to complete elsewhere.
                return None;
            } else if let Some(items) = analysis.import_completions(offset) {
                items
            } else if let Some(mut items) = analysis.special_completions(offset) {
                // `@Test` comes with its import.
                let word = offset as usize - prefix.len();
                if document.text[..word].ends_with('@') && !analysis.in_comment(offset) {
                    let visible: HashSet<String> = items.iter().map(|i| i.label.clone()).collect();
                    items.extend(
                        analysis
                            .auto_import_completions(&importable, &visible)
                            .into_iter()
                            .filter(is_annotation),
                    );
                }
                items
            } else {
                let (mut items, place) = analysis.complete(offset);
                if place == Place::Member {
                    whole_methods = analysis.override_completions(offset);
                }
                // Imports once a name is started: until then there are too many, and the client
                // has to ask again.
                if prefix.is_empty() {
                    incomplete = importable.iter().any(|e| place.takes(e.kind, &e.name));
                } else {
                    let visible: HashSet<String> = items.iter().map(|i| i.label.clone()).collect();
                    items.extend(
                        analysis
                            .auto_import_completions(&importable, &visible)
                            .into_iter()
                            .filter(|c| place.takes(c.kind, &c.label) && !is_annotation(c)),
                    );
                }
                items
            };
        // What was typed, in order (`prln` finds `println`); the editor narrows it further.
        let typed = prefix.to_lowercase();
        let text = &document.text;
        let start = offset - prefix.len() as u32;
        // `na|me(...)` is called already.
        let word_end = features::word_at(text, offset).map_or(offset, |(_, end)| end);
        let called = text[word_end as usize..].trim_start().starts_with('(');
        let methods = whole_methods
            .into_iter()
            .filter(|(name, ..)| features::fuzzy_match(&typed, name))
            .map(|(name, signature, code)| CompletionItem {
                kind: Some(CompletionItemKind::METHOD),
                detail: Some("override".to_string()),
                filter_text: Some(name.clone()),
                sort_text: Some(format!("!{name}")),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(TextEdit {
                    range: position::range(text, start, offset),
                    new_text: code,
                })),
                label: signature,
                ..CompletionItem::default()
            });
        let mut items: Vec<CompletionItem> = completions
            .into_iter()
            .filter(|c| {
                // Among all there is to import, only names that start like it.
                if c.import.is_some() {
                    features::fuzzy_match(&typed, &c.label)
                } else {
                    features::word_match(&typed, &c.label)
                }
            })
            .map(|c| self.completion_item(text, c, called))
            .chain(methods)
            .collect();
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
        Some(lsp_types::CompletionList {
            is_incomplete: incomplete,
            items,
        })
    }

    fn completion_item(&self, text: &str, completion: Completion, called: bool) -> CompletionItem {
        // What is wanted here, then the nearest, then what comes with an import.
        let sort = format!(
            "{}{:02}{}",
            if completion.import.is_some() {
                '~'
            } else {
                '0'
            },
            u8::from(!completion.fits) * 10 + completion.rank,
            completion.label
        );
        let mut insert = completion
            .insert
            .unwrap_or_else(|| completion.label.clone());
        let (mut snippet, mut hints) = (false, false);
        match completion.call {
            Some(true) if !called && self.snippets => {
                insert.push_str("($0)");
                snippet = true;
                hints = self.settings.trigger_parameter_hints;
            }
            Some(false) if !called => insert.push_str("()"),
            _ => {}
        }
        let detail = match completion.overloads {
            0 => completion.detail,
            1 => completion.detail.map(|d| format!("{d} (+1 overload)")),
            n => completion.detail.map(|d| format!("{d} (+{n} overloads)")),
        };
        CompletionItem {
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
                CompletionKind::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
            }),
            detail,
            documentation: completion.documentation.map(|value| {
                lsp_types::Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value,
                })
            }),
            // The editor compares what it replaces, which can start with the `.`.
            filter_text: completion
                .replace
                .filter(|&(start, _)| text[start as usize..].starts_with('.'))
                .filter(|_| insert.starts_with("?."))
                .map(|_| format!(".{}", completion.label)),
            insert_text: (completion.replace.is_none() && insert != completion.label)
                .then(|| insert.clone()),
            insert_text_format: snippet.then_some(lsp_types::InsertTextFormat::SNIPPET),
            text_edit: completion.replace.map(|(start, end)| {
                lsp_types::CompletionTextEdit::Edit(TextEdit {
                    range: position::range(text, start, end),
                    new_text: insert,
                })
            }),
            additional_text_edits: completion.import.map(|(at, insert)| {
                vec![TextEdit {
                    range: position::range(text, at, at),
                    new_text: insert,
                }]
            }),
            command: hints.then(|| lsp_types::Command {
                title: "Show the parameters".to_string(),
                command: "editor.action.triggerParameterHints".to_string(),
                arguments: None,
            }),
            sort_text: Some(sort),
            label: completion.label,
            ..CompletionItem::default()
        }
    }

    fn signature_help(
        &self,
        params: lsp_types::SignatureHelpParams,
    ) -> Option<lsp_types::SignatureHelp> {
        let at = params.text_document_position_params;
        let document = self.document(&at.text_document.uri)?;
        let offset = document.offset(at.position)?;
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
        let offset = document.offset(at.position)?;
        let target = document.analysis.type_definition(offset)?;
        self.location(&document.analysis, target, false)
    }

    /// The declaration at a position, in the document's program.
    fn target(&self, at: &lsp_types::TextDocumentPositionParams) -> Option<(&Document, Span)> {
        let document = self.document(&at.text_document.uri)?;
        let target = document.analysis.target_at(document.offset(at.position)?)?;
        Some((document, target))
    }

    fn references(&self, params: lsp_types::ReferenceParams) -> Option<Vec<Location>> {
        let (document, target) = self.target(&params.text_document_position)?;
        let include = params.context.include_declaration;
        // A method's callers may name the interface's method, or an override.
        let (spans, project) = self.ask(document, target, |analysis, target| {
            let family = analysis.family(target);
            let mut spans: Vec<Span> = family
                .iter()
                .flat_map(|&member| analysis.references(member))
                .filter(|span| include || !family.contains(span))
                .collect();
            spans.sort_by_key(|s| (s.file, s.start));
            spans.dedup();
            spans
        });
        let analysis = project
            .as_ref()
            .map_or(&document.analysis, |project| &project.analysis);
        let mut out: Vec<Location> = Vec::new();
        for span in spans {
            if let Some(location) = self.use_location(analysis, span)
                && !out.contains(&location)
            {
                out.push(location);
            }
        }
        Some(out)
    }

    fn highlights(
        &self,
        params: lsp_types::DocumentHighlightParams,
    ) -> Option<Vec<lsp_types::DocumentHighlight>> {
        let (document, target) = self.target(&params.text_document_position_params)?;
        Some(
            document
                .analysis
                .references(target)
                .into_iter()
                .filter(|s| s.file == document.analysis.file)
                .filter_map(|s| {
                    Some(lsp_types::DocumentHighlight {
                        range: document.range(s.start, s.end)?,
                        kind: Some(lsp_types::DocumentHighlightKind::TEXT),
                    })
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
        if !document.editable() {
            return Err("this file shows a package, which cannot be changed".to_string());
        }
        let analysis = &document.analysis;
        let offset = position::offset(&document.text, params.position);
        let (Some(target), Some((start, end))) =
            (analysis.target_at(offset), analysis.word_at(offset))
        else {
            return Err("there is nothing to rename here".to_string());
        };
        self.check_renamable(document, target)?;
        Ok(Some(lsp_types::PrepareRenameResponse::Range(
            position::range(&document.text, start, end),
        )))
    }

    /// Why a declaration cannot be renamed, if so.
    fn check_renamable(
        &self,
        document: &Document,
        target: Span,
    ) -> std::result::Result<(), String> {
        let (outside, _) = self.ask(document, target, |analysis, target| {
            let family = analysis.family(target);
            !analysis.family_renamable(&family)
                || family.iter().any(|span| {
                    let path = PathBuf::from(analysis.sources.file(span.file).name());
                    shown::place(&lynx_driver::canonical(&path), &self.folders).is_some()
                })
        });
        if outside {
            return Err(
                "this is declared, or overrides something, in a package or the standard library, \
                 so it cannot be renamed"
                    .to_string(),
            );
        }
        Ok(())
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
        let Some((document, target)) = self.target(&params.text_document_position) else {
            return Ok(None);
        };
        if !document.editable() {
            return Err("this file shows a package, which cannot be changed".to_string());
        }
        self.check_renamable(document, target)?;
        // An interface's method is renamed with everything that implements it.
        let (spans, project) = self.ask(document, target, |analysis, target| {
            let mut spans: Vec<Span> = analysis
                .family(target)
                .into_iter()
                .flat_map(|member| analysis.references(member))
                .collect();
            spans.sort_by_key(|s| (s.file, s.start));
            spans.dedup();
            spans
        });
        let analysis = project
            .as_ref()
            .map_or(&document.analysis, |project| &project.analysis);
        let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
        for span in spans {
            if let Some(location) = self.location(analysis, span, true) {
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
        fn convert(
            document: &Document,
            symbol: features::Symbol,
        ) -> Option<lsp_types::DocumentSymbol> {
            let name = document.range(symbol.name_span.start, symbol.name_span.end)?;
            Some(lsp_types::DocumentSymbol {
                name: symbol.name,
                detail: symbol.detail,
                kind: symbol.kind,
                tags: None,
                deprecated: None,
                // Referenceable Lynx has no whole declarations, but it has their names.
                range: document
                    .range(symbol.span.start, symbol.span.end)
                    .unwrap_or(name),
                selection_range: name,
                children: Some(
                    symbol
                        .children
                        .into_iter()
                        .filter_map(|c| convert(document, c))
                        .collect(),
                ),
            })
        }
        Some(lsp_types::DocumentSymbolResponse::Nested(
            document
                .analysis
                .document_symbols()
                .into_iter()
                .filter_map(|s| convert(document, s))
                .collect(),
        ))
    }

    /// Declarations matching the query in the projects of the open files.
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
            if !document.editable() {
                continue;
            }
            let project = self.project(document);
            let analysis = project
                .as_ref()
                .map_or(&document.analysis, |project| &project.analysis);
            let mut add = |symbol: &features::Symbol, container: Option<&str>| {
                if !matches(&symbol.name) {
                    return;
                }
                let Some(location) = self.location(analysis, symbol.name_span, false) else {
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
            for symbol in analysis.program_symbols() {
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
            features::folding_ranges(&document.text)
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
        let mut data = Vec::new();
        let (mut line, mut column) = (0u32, 0u32);
        for token in document.analysis.semantic_tokens() {
            let Some(lsp_types::Range { start, end }) = document.range(token.start, token.end)
            else {
                continue;
            };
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
        if !document.editable() {
            return None;
        }
        let text = &document.text;
        let hint = |at: u32, label: String, kind| lsp_types::InlayHint {
            position: position::position(text, at),
            label: lsp_types::InlayHintLabel::String(label),
            kind: Some(kind),
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right: (kind == lsp_types::InlayHintKind::PARAMETER).then_some(true),
            data: None,
        };
        let mut out = Vec::new();
        if self.settings.type_hints {
            for (at, label) in document.analysis.inlay_hints() {
                out.push(hint(at, label, lsp_types::InlayHintKind::TYPE));
            }
        }
        if self.settings.parameter_hints {
            for (at, name) in document.analysis.parameter_hints() {
                out.push(hint(
                    at,
                    format!("{name}:"),
                    lsp_types::InlayHintKind::PARAMETER,
                ));
            }
        }
        out.retain(|hint| hint.position >= params.range.start && hint.position <= params.range.end);
        Some(out)
    }

    /// Quick fixes for the problems in the range, refactorings of what is there, and
    /// organizing the imports.
    fn code_actions(
        &mut self,
        params: lsp_types::CodeActionParams,
    ) -> Option<Vec<lsp_types::CodeActionOrCommand>> {
        use lsp_types::CodeActionKind as Kind;
        let uri = params.text_document.uri.clone();
        if !self.document(&uri)?.editable() {
            return None;
        }
        let wanted = |kind: &Kind| {
            params.context.only.as_ref().is_none_or(|only| {
                only.iter().any(|asked| {
                    kind.as_str() == asked.as_str()
                        || kind.as_str().starts_with(&format!("{}.", asked.as_str()))
                })
            })
        };
        let importable = self.importable(uri.as_str());
        let document = self.document(&uri)?;
        let (text, analysis) = (&document.text, &document.analysis);
        let action = |change: actions::Change, kind: Kind, problem: Option<&Diagnostic>| {
            let edits: Vec<TextEdit> = change
                .edits
                .into_iter()
                .map(|(start, end, new_text)| TextEdit {
                    range: position::range(text, start, end),
                    new_text,
                })
                .collect();
            lsp_types::CodeActionOrCommand::CodeAction(lsp_types::CodeAction {
                title: change.title,
                is_preferred: problem.is_some().then_some(change.preferred),
                kind: Some(kind),
                diagnostics: problem.map(|problem| vec![problem.clone()]),
                edit: Some(lsp_types::WorkspaceEdit {
                    changes: Some(HashMap::from([(uri.clone(), edits)])),
                    ..Default::default()
                }),
                ..Default::default()
            })
        };
        let mut out = Vec::new();
        if wanted(&Kind::QUICKFIX) {
            for problem in &params.context.diagnostics {
                let Some(NumberOrString::String(code)) = &problem.code else {
                    continue;
                };
                let start = position::offset(text, problem.range.start);
                let end = position::offset(text, problem.range.end).max(start);
                if code == UNUSED_IMPORT {
                    if let Some(change) = analysis.organize_imports() {
                        let change = actions::Change {
                            title: "Remove unused imports".to_string(),
                            preferred: true,
                            ..change
                        };
                        out.push(action(change, Kind::QUICKFIX, Some(problem)));
                    }
                    continue;
                }
                if code == "E0100" || code == "E0119" {
                    let name = text[start as usize..end as usize].trim();
                    for (index, (title, (at, insert))) in analysis
                        .import_fixes(name, &importable)
                        .into_iter()
                        .enumerate()
                    {
                        let change = actions::Change {
                            title,
                            edits: vec![(at, at, insert)],
                            preferred: index == 0,
                        };
                        out.push(action(change, Kind::QUICKFIX, Some(problem)));
                    }
                }
                for change in analysis.fixes(code, &problem.message, start, end) {
                    out.push(action(change, Kind::QUICKFIX, Some(problem)));
                }
            }
        }
        if wanted(&Kind::REFACTOR) {
            let offset = position::offset(text, params.range.start);
            for change in analysis.refactorings(offset) {
                out.push(action(change, Kind::REFACTOR, None));
            }
        }
        // Only when asked for: it would be in every menu.
        if params
            .context
            .only
            .as_ref()
            .is_some_and(|_| wanted(&Kind::SOURCE_ORGANIZE_IMPORTS))
            && let Some(change) = analysis.organize_imports()
        {
            out.push(action(change, Kind::SOURCE_ORGANIZE_IMPORTS, None));
        }
        // Several problems can have one fix, such as each method a class does not implement.
        let mut unique: Vec<lsp_types::CodeActionOrCommand> = Vec::new();
        for offered in out {
            let same = |other: &lsp_types::CodeActionOrCommand| match (other, &offered) {
                (
                    lsp_types::CodeActionOrCommand::CodeAction(a),
                    lsp_types::CodeActionOrCommand::CodeAction(b),
                ) => a.title == b.title && a.edit == b.edit,
                _ => false,
            };
            if !unique.iter().any(same) {
                unique.push(offered);
            }
        }
        Some(unique)
    }

    /// Lenses above declarations: run and debug, run a test, and how often it is used.
    fn code_lenses(&self, params: lsp_types::CodeLensParams) -> Option<Vec<lsp_types::CodeLens>> {
        let document = self.document(&params.text_document.uri)?;
        if !self.settings.code_lens || !document.editable() {
            return None;
        }
        let analysis = &document.analysis;
        let checked = analysis.checked.as_ref()?;
        let uri = params.text_document.uri.as_str();
        let mut out = Vec::new();
        let mut lens =
            |at: Span, title: String, command: &str, arguments: Vec<serde_json::Value>| {
                if let Some(range) = document.range(at.start, at.end) {
                    out.push(lsp_types::CodeLens {
                        range,
                        command: Some(lsp_types::Command {
                            title,
                            command: command.to_string(),
                            arguments: Some(arguments),
                        }),
                        data: None,
                    });
                }
            };
        for callable in analysis.callables(analysis.file) {
            if callable.name == "main" && callable.owner.is_none() {
                lens(
                    callable.name_span,
                    "Run".to_string(),
                    "lynx.runFile",
                    vec![uri.into()],
                );
                lens(
                    callable.name_span,
                    "Debug".to_string(),
                    "lynx.debugFile",
                    vec![uri.into()],
                );
            }
        }
        for test in &checked.tests {
            let function = &checked.functions[test.0 as usize];
            if function.span.file != analysis.file {
                continue;
            }
            let name = match function.owner {
                Some(owner) => format!("{}.{}", checked.defs[owner.0 as usize].name, function.name),
                None => function.name.clone(),
            };
            lens(
                function.span,
                "Run test".to_string(),
                "lynx.runTest",
                vec![uri.into(), name.into()],
            );
        }
        let project = self.project(document);
        let everywhere = project
            .as_ref()
            .map_or(analysis, |project| &project.analysis);
        let mut uses: HashMap<Span, usize> = HashMap::new();
        for &(at, to) in everywhere.uses() {
            // Where a name is imported is not a use to a reader.
            if !everywhere.in_import(at)
                && let Some(checked) = &everywhere.checked
            {
                *uses.entry(everywhere.normalize(checked, to)).or_default() += 1;
            }
        }
        let tests: Vec<Span> = checked
            .tests
            .iter()
            .map(|test| checked.functions[test.0 as usize].span)
            .collect();
        for symbol in analysis.document_symbols() {
            let methods = symbol
                .children
                .iter()
                .filter(|child| child.kind == lsp_types::SymbolKind::METHOD);
            for declared in std::iter::once(&symbol).chain(methods) {
                let name = declared.name_span;
                if declared.name == "main" || tests.contains(&name) {
                    continue;
                }
                let there = match &project {
                    Some(project) => project.translate(analysis, name),
                    None => Some(name),
                };
                let Some(there) = there else { continue };
                let count: usize = everywhere
                    .family(there)
                    .iter()
                    .filter_map(|member| uses.get(member))
                    .sum();
                let title = match count {
                    0 => "no uses".to_string(),
                    1 => "1 use".to_string(),
                    count => format!("{count} uses"),
                };
                let position = document.range(name.start, name.end).map(|r| r.start);
                lens(
                    name,
                    title,
                    if count == 0 {
                        ""
                    } else {
                        "lynx.showReferences"
                    },
                    vec![
                        uri.into(),
                        serde_json::to_value(position).unwrap_or_default(),
                    ],
                );
            }
        }
        out.sort_by_key(|lens| (lens.range.start.line, lens.range.start.character));
        Some(out)
    }

    /// Module strings of imports, which open the module.
    fn document_links(
        &self,
        params: lsp_types::DocumentLinkParams,
    ) -> Option<Vec<lsp_types::DocumentLink>> {
        let document = self.document(&params.text_document.uri)?;
        let analysis = &document.analysis;
        Some(
            analysis
                .module_links()
                .into_iter()
                .filter_map(|(span, file)| {
                    Some(lsp_types::DocumentLink {
                        range: document.range(span.start, span.end)?,
                        target: Some(self.module_location(analysis, file)?.uri),
                        tooltip: None,
                        data: None,
                    })
                })
                .collect(),
        )
    }

    fn selection_ranges(
        &self,
        params: lsp_types::SelectionRangeParams,
    ) -> Option<Vec<lsp_types::SelectionRange>> {
        let document = self.document(&params.text_document.uri)?;
        params
            .positions
            .into_iter()
            .map(|at| {
                let mut out: Option<lsp_types::SelectionRange> = None;
                if let Some(offset) = document.offset(at) {
                    let ranges = document.analysis.enclosing_ranges(offset);
                    for (start, end) in ranges.into_iter().rev() {
                        if let Some(range) = document.range(start, end) {
                            out = Some(lsp_types::SelectionRange {
                                range,
                                parent: out.map(Box::new),
                            });
                        }
                    }
                }
                // Each position needs an answer.
                Some(out.unwrap_or(lsp_types::SelectionRange {
                    range: lsp_types::Range::new(at, at),
                    parent: None,
                }))
            })
            .collect()
    }

    // Hierarchies. An item's place is enough to find it again.

    fn call_item(
        &self,
        analysis: &Analysis,
        callable: &Callable,
    ) -> Option<lsp_types::CallHierarchyItem> {
        let name = self.location(analysis, callable.name_span, false)?;
        let whole = self
            .location(analysis, callable.span, false)
            .filter(|whole| whole.uri == name.uri);
        Some(lsp_types::CallHierarchyItem {
            name: callable.name.clone(),
            kind: callable.kind,
            tags: None,
            detail: callable.owner.clone(),
            range: whole.map_or(name.range, |whole| whole.range),
            selection_range: name.range,
            uri: name.uri,
            data: None,
        })
    }

    fn prepare_calls(
        &self,
        params: lsp_types::CallHierarchyPrepareParams,
    ) -> Option<Vec<lsp_types::CallHierarchyItem>> {
        let (document, target) = self.target(&params.text_document_position_params)?;
        let analysis = &document.analysis;
        let callable = analysis
            .callables(target.file)
            .into_iter()
            .find(|c| c.name_span == target)?;
        Some(vec![self.call_item(analysis, &callable)?])
    }

    /// A program with the file at `uri` in it, and the declaration whose name is at `at`.
    fn find_again(&self, uri: &Uri, at: lsp_types::Position) -> Option<(Rc<Project>, Span)> {
        let path = position::uri_to_path(uri.as_str())?;
        let known = self
            .shown
            .borrow()
            .values()
            .find(|shown| shown.path == path)
            .cloned();
        let path_key = known.as_ref().map_or(&path, |shown| &shown.source);
        for document in self.documents.values() {
            if document.shown.is_some() {
                continue;
            }
            let Some(project) = self.project(document) else {
                continue;
            };
            let Some(file) = project.file(path_key) else {
                continue;
            };
            let offset = match &known {
                Some(shown) => shown
                    .reference
                    .to_source(position::offset(&shown.reference.text, at))?,
                None => position::offset(project.analysis.sources.file(file).text(), at),
            };
            let (start, end) =
                features::word_at(project.analysis.sources.file(file).text(), offset)?;
            return Some((project, Span { file, start, end }));
        }
        None
    }

    fn incoming_calls(
        &self,
        params: lsp_types::CallHierarchyIncomingCallsParams,
    ) -> Option<Vec<lsp_types::CallHierarchyIncomingCall>> {
        let item = params.item;
        let (project, target) = self.find_again(&item.uri, item.selection_range.start)?;
        let analysis = &project.analysis;
        Some(
            analysis
                .callers(target)
                .into_iter()
                .filter_map(|(caller, spans)| {
                    // Not from inside packages.
                    self.use_location(analysis, *spans.first()?)?;
                    Some(lsp_types::CallHierarchyIncomingCall {
                        from: self.call_item(analysis, &caller)?,
                        from_ranges: self.ranges(analysis, spans),
                    })
                })
                .collect(),
        )
    }

    fn outgoing_calls(
        &self,
        params: lsp_types::CallHierarchyOutgoingCallsParams,
    ) -> Option<Vec<lsp_types::CallHierarchyOutgoingCall>> {
        let item = params.item;
        let (project, target) = self.find_again(&item.uri, item.selection_range.start)?;
        let analysis = &project.analysis;
        let whole = analysis.callable_at(target.file, target.start)?.span;
        Some(
            analysis
                .callees(whole)
                .into_iter()
                .filter_map(|(callee, spans)| {
                    let callee = analysis
                        .callables(callee.file)
                        .into_iter()
                        .find(|c| c.name_span == callee)?;
                    Some(lsp_types::CallHierarchyOutgoingCall {
                        to: self.call_item(analysis, &callee)?,
                        from_ranges: self.ranges(analysis, spans),
                    })
                })
                .collect(),
        )
    }

    fn ranges(&self, analysis: &Analysis, spans: Vec<Span>) -> Vec<lsp_types::Range> {
        spans
            .into_iter()
            .filter_map(|span| Some(self.location(analysis, span, false)?.range))
            .collect()
    }

    fn type_item(&self, analysis: &Analysis, def: usize) -> Option<lsp_types::TypeHierarchyItem> {
        let checked = analysis.checked.as_ref()?;
        let info = &checked.defs[def];
        // `Object` is the compiler's own: it is in no file.
        if info.span.start == info.span.end {
            return None;
        }
        let name = self.location(analysis, info.span, false)?;
        Some(lsp_types::TypeHierarchyItem {
            name: checked.types.display(info.ty),
            kind: match info.kind {
                lynx_sema::DefKind::Struct => lsp_types::SymbolKind::STRUCT,
                lynx_sema::DefKind::Class => lsp_types::SymbolKind::CLASS,
                lynx_sema::DefKind::Interface => lsp_types::SymbolKind::INTERFACE,
            },
            tags: None,
            detail: None,
            uri: name.uri,
            range: name.range,
            selection_range: name.range,
            data: None,
        })
    }

    fn prepare_types(
        &self,
        params: lsp_types::TypeHierarchyPrepareParams,
    ) -> Option<Vec<lsp_types::TypeHierarchyItem>> {
        let (document, target) = self.target(&params.text_document_position_params)?;
        let checked = document.analysis.checked.as_ref()?;
        let def = checked.defs.iter().position(|d| d.span == target)?;
        Some(vec![self.type_item(&document.analysis, def)?])
    }

    fn supertypes(
        &self,
        params: lsp_types::TypeHierarchySupertypesParams,
    ) -> Option<Vec<lsp_types::TypeHierarchyItem>> {
        let item = params.item;
        let (project, target) = self.find_again(&item.uri, item.selection_range.start)?;
        let checked = project.analysis.checked.as_ref()?;
        let def = checked.defs.iter().find(|d| d.span == target)?;
        Some(
            def.parent
                .iter()
                .chain(&def.interfaces)
                .filter_map(|above| self.type_item(&project.analysis, above.0 as usize))
                .collect(),
        )
    }

    fn subtypes(
        &self,
        params: lsp_types::TypeHierarchySubtypesParams,
    ) -> Option<Vec<lsp_types::TypeHierarchyItem>> {
        let item = params.item;
        let (project, target) = self.find_again(&item.uri, item.selection_range.start)?;
        let checked = project.analysis.checked.as_ref()?;
        let def = checked.defs.iter().position(|d| d.span == target)?;
        Some(
            project
                .analysis
                .subtypes(checked, def, true)
                .into_iter()
                .filter_map(|below| self.type_item(&project.analysis, below))
                .collect(),
        )
    }

    /// The edits that format the file; nothing when it has syntax errors.
    fn format(&self, params: DocumentFormattingParams) -> Option<Vec<TextEdit>> {
        self.formatting(&params.text_document.uri)
    }

    fn format_range(
        &self,
        params: lsp_types::DocumentRangeFormattingParams,
    ) -> Option<Vec<TextEdit>> {
        let edits = self.formatting(&params.text_document.uri)?;
        Some(edits::within(edits, params.range))
    }

    fn formatting(&self, uri: &Uri) -> Option<Vec<TextEdit>> {
        let document = self.document(uri).filter(|document| document.editable())?;
        let formatted = lynx_syntax::format(document.analysis.file, &document.text).ok()?;
        Some(edits::line_edits(&document.text, &formatted))
    }
}

/// The code of the hint for an import that nothing uses, which the compiler accepts.
const UNUSED_IMPORT: &str = "unused-import";

/// Every error code has a page here.
const DOCS: &str = "https://docs.lynxlang.dev";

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

fn publish(uri: &str, diagnostics: Vec<Diagnostic>, version: Option<i32>) -> Notification {
    let params = PublishDiagnosticsParams {
        uri: uri.parse().expect("the client's URI parses"),
        diagnostics,
        version,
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
