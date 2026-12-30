//! The compilation pipeline: source file to IR, and IR to a native executable through the
//! C backend (docs/TASKS.md Phase 5) or the LLVM backend (Phase 18).

mod model;
mod processors;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use lynx_diagnostics::{Diagnostic, FileId, SourceMap};
use lynx_ir::ir::Program;
use serde::Deserialize;

/// Debug builds check integer overflow and are not optimized; release builds wrap and are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Debug,
    Release,
}

/// Which code generator builds executables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Generated C, compiled by the system's C compiler.
    C,
    /// LLVM, linked by the system's C compiler.
    Llvm,
}

impl Backend {
    /// Whether this lynxc was built with the LLVM backend.
    pub const LLVM_AVAILABLE: bool = cfg!(feature = "llvm");

    /// The default for a mode: LLVM for release builds when it is available (T18.9).
    pub fn default_for(mode: Mode) -> Backend {
        if mode == Mode::Release && Self::LLVM_AVAILABLE {
            Backend::Llvm
        } else {
            Backend::C
        }
    }
}

/// How to build an executable.
pub struct BuildOptions<'a> {
    pub mode: Mode,
    pub backend: Backend,
    /// An LLVM target triple, for the LLVM backend; the host's when `None`.
    pub target: Option<String>,
    /// The program's sources, for debug information (LLVM backend, debug builds).
    pub sources: Option<&'a SourceMap>,
}

/// The result of the front end. `program` is present when there were no errors.
pub struct Compiled {
    pub sources: SourceMap,
    pub diagnostics: Vec<Diagnostic>,
    pub program: Option<Program>,
    /// What annotation processors generated.
    pub generated: Vec<GeneratedSource>,
}

/// `lynx:core`, the part of the core library written in Lynx (stdlib/core.lynx).
pub const CORE: &str = include_str!("../../../stdlib/core.lynx");

/// Parses a program's file together with `lynx:core`, which every program can use, and
/// no other module. For tools that look at one file.
pub fn parse_program(
    sources: &mut SourceMap,
    file: lynx_diagnostics::FileId,
) -> lynx_syntax::Parsed {
    let core = sources.add("lynx:core", CORE);
    lynx_syntax::parse_with(file, sources.file(file).text(), &[(core, CORE)])
}

/// Packages a program can import by name (Specification §19.2): each has a root directory
/// and an entry module, as Den's build plan gives them.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct Packages(
    pub std::collections::BTreeMap<String, Package>,
    /// What the project's annotation processors, which often come from packages, may use.
    #[serde(skip)]
    pub ProcessorLimits,
);

/// What an annotation processor may use in one round (docs/AnnotationProcessors.md §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProcessorLimits {
    /// IR instructions.
    pub steps: u64,
    /// Bytes of memory allocated in total.
    pub memory: u64,
}

impl Default for ProcessorLimits {
    fn default() -> Self {
        ProcessorLimits {
            steps: 100_000_000,
            memory: 512 << 20,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// The package's source directory; `"name/path.lynx"` imports are relative to it.
    pub root: PathBuf,
    /// The module `"name"` imports, relative to `root`.
    pub entry: PathBuf,
}

/// A program's modules, parsed into one syntax tree.
pub struct Loaded {
    pub sources: SourceMap,
    pub parsed: lynx_syntax::Parsed,
    /// Imports that name no module. The rest of the program can still be checked.
    pub unresolved: Vec<Diagnostic>,
    /// `lynx:compiler`, when the program imports it: only annotation processors may run it.
    pub compiler: Option<FileId>,
}

/// The source of one unit that an annotation processor generated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedSource {
    /// A file name for it: the module, the declaration, and the processor.
    pub file_name: String,
    /// The code, after a comment that says where it comes from.
    pub text: String,
}

impl Loaded {
    /// What annotation processors generated, in the order it was added to the program.
    pub fn generated(&self) -> Vec<GeneratedSource> {
        generated_sources(&self.sources, &self.parsed.module)
    }
}

fn generated_sources(
    sources: &SourceMap,
    module: &lynx_syntax::ast::Module,
) -> Vec<GeneratedSource> {
    let mut files: Vec<GeneratedSource> = Vec::new();
    for unit in &module.units {
        let Some(from) = module.generated.get(&unit.file) else {
            continue;
        };
        let stem = Path::new(sources.file(from.module).name())
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = format!("{stem}.{}.{}", from.declaration, from.processor);
        // Modules in different directories can share a name, and a processor can emit
        // several times for one declaration.
        let mut file_name = format!("{base}.lynx");
        let mut number = 2;
        while files.iter().any(|f| f.file_name == file_name) {
            file_name = format!("{base}.{number}.lynx");
            number += 1;
        }
        files.push(GeneratedSource {
            file_name,
            text: sources.file(unit.file).text().to_string(),
        });
    }
    files
}

/// The directory of the `lynx:` modules (Specification §19.2): `LYNX_STDLIB` if set, else
/// `lib/stdlib` next to the toolchain's `bin`, else the source tree's `stdlib`.
pub fn stdlib_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LYNX_STDLIB") {
        return PathBuf::from(dir);
    }
    // Through any symbolic link to lynxc, such as /usr/bin/lynxc from a Linux package.
    // (On Windows, canonical paths start with `\\?\`, which would show in diagnostics.)
    let exe = std::env::current_exe();
    let exe = if cfg!(windows) {
        exe
    } else {
        exe.and_then(std::fs::canonicalize)
    };
    let installed = exe.ok().and_then(|exe| {
        exe.parent()?
            .parent()
            .map(|root| root.join("lib").join("stdlib"))
    });
    match installed {
        Some(dir) if dir.is_dir() => dir,
        _ => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib"),
    }
}

/// Reads the entry file and every module it imports, directly or not (docs/TASKS.md
/// T14.1), and runs the program's annotation processors (Phase 25). Returns an error only
/// when the entry cannot be read; other problems, such as a missing module, are
/// diagnostics.
pub fn load_program(entry: &Path, packages: &Packages) -> std::io::Result<Loaded> {
    let bytes = std::fs::read(entry)?;
    Ok(load_program_from(entry, bytes, packages))
}

/// Like `load_program`, with the entry's content given instead of read: `entry` names it
/// and places it for relative imports.
pub fn load_program_from(entry: &Path, bytes: Vec<u8>, packages: &Packages) -> Loaded {
    load_program_with(entry, bytes, packages, HashMap::new())
}

/// Like `load_program_from`, with `texts` instead of what some files have on disk: an
/// editor's unsaved changes, by [`canonical`] path.
pub fn load_program_with(
    entry: &Path,
    bytes: Vec<u8>,
    packages: &Packages,
    texts: HashMap<PathBuf, String>,
) -> Loaded {
    let overlay = Overlay {
        texts,
        ..Overlay::default()
    };
    let mut loader = match Loader::start(entry, bytes, packages, overlay) {
        Ok(loader) => loader,
        Err(loaded) => return *loaded,
    };
    let mut parsed = loader.finish();
    if !parsed.has_errors() && loader.compiler_module().is_some() {
        parsed = processors::expand(&mut loader, parsed);
    }
    loader.into_loaded(parsed)
}

/// The declaration model that a program's annotation processors get in the first round
/// (`schemas/processor-model.schema.json`), or `None` when nothing is to be processed.
pub fn processor_model(
    entry: &Path,
    packages: &Packages,
) -> std::io::Result<Result<Option<String>, Vec<Diagnostic>>> {
    let bytes = std::fs::read(entry)?;
    let mut loader = match Loader::start(entry, bytes, packages, Overlay::default()) {
        Ok(loader) => loader,
        Err(loaded) => return Ok(Err(loaded.parsed.diagnostics)),
    };
    let parsed = loader.finish();
    if parsed.has_errors() {
        return Ok(Err(parsed.diagnostics));
    }
    Ok(if loader.compiler_module().is_some() {
        processors::first_model(&loader, &parsed.module)
    } else {
        Ok(None)
    })
}

/// Content that replaces files on disk, by canonical path, and module specifiers with a
/// meaning of their own.
#[derive(Default)]
struct Overlay {
    texts: HashMap<PathBuf, String>,
    specifiers: HashMap<String, PathBuf>,
}

/// Reads a program's modules, following their imports. It stays usable after `finish`, to
/// add the units annotation processors generate.
struct Loader<'a> {
    sources: SourceMap,
    builder: lynx_syntax::ProgramBuilder,
    /// Imports that name no module.
    unresolved: Vec<Diagnostic>,
    /// Files by their canonical path, so each module is read once however it is named.
    loaded: HashMap<PathBuf, FileId>,
    /// Where each file's relative imports start.
    paths: HashMap<FileId, PathBuf>,
    entry: FileId,
    core: FileId,
    packages: &'a Packages,
    stdlib: PathBuf,
    overlay: Overlay,
}

impl<'a> Loader<'a> {
    /// Loads the entry and its imports. An entry that is not UTF-8 is a finished program
    /// with that error.
    fn start(
        entry: &Path,
        bytes: Vec<u8>,
        packages: &'a Packages,
        overlay: Overlay,
    ) -> Result<Loader<'a>, Box<Loaded>> {
        let mut sources = SourceMap::new();
        let mut builder = lynx_syntax::ProgramBuilder::default();
        // `lynx:core` comes first: every module sees it.
        let core = sources.add("lynx:core", CORE);
        builder.add(core, CORE);
        builder.library(core);
        let name = entry.display().to_string();
        let entry_file = match lynx_syntax::add_source(&mut sources, name, bytes) {
            Ok(file) => file,
            Err(diagnostic) => {
                return Err(Box::new(Loaded {
                    sources,
                    parsed: lynx_syntax::Parsed {
                        module: builder.finish(core, Some(core)).module,
                        diagnostics: vec![*diagnostic],
                    },
                    unresolved: Vec::new(),
                    compiler: None,
                }));
            }
        };
        let mut loader = Loader {
            sources,
            builder,
            unresolved: Vec::new(),
            loaded: HashMap::from([(canonical(entry), entry_file)]),
            paths: HashMap::from([(entry_file, entry.to_path_buf())]),
            entry: entry_file,
            core,
            packages,
            stdlib: stdlib_dir(),
            overlay,
        };
        loader.add(entry_file);
        Ok(loader)
    }

    /// Parses a file and every module it imports that is not loaded yet.
    fn add(&mut self, file: FileId) {
        let mut queue = vec![file];
        while let Some(file) = queue.pop() {
            let unit = self.builder.add(file, self.sources.file(file).text());
            let unit = self.builder.unit(unit);
            let mut specifiers: Vec<lynx_syntax::ast::StringLit> =
                unit.imports.iter().map(|i| i.source.clone()).collect();
            specifiers.extend(
                self.builder.items()[unit.items.clone()]
                    .iter()
                    .filter_map(|item| match item {
                        lynx_syntax::ast::Item::ReExport { source, .. } => Some(source.clone()),
                        _ => None,
                    }),
            );
            for specifier in specifiers {
                let Some(target) = self.target(file, &specifier, &mut queue) else {
                    continue;
                };
                if specifier.value.starts_with("lynx:") {
                    self.builder.library(target);
                }
                self.builder.link(specifier.span, target);
            }
        }
    }

    /// The file a specifier in `file` names, read and queued when it is new.
    fn target(
        &mut self,
        file: FileId,
        specifier: &lynx_syntax::ast::StringLit,
        queue: &mut Vec<FileId>,
    ) -> Option<FileId> {
        let given = self.overlay.specifiers.get(&specifier.value);
        let path = match given {
            Some(path) => path.clone(),
            None => {
                let from = self.paths.get(&file).map(PathBuf::as_path);
                match resolve(specifier, from, self.packages, &self.stdlib) {
                    Ok(Target::Core) => return Some(self.core),
                    Ok(Target::File(path)) => path,
                    Err(diagnostic) => {
                        self.unresolved.push(*diagnostic);
                        return None;
                    }
                }
            }
        };
        let key = canonical(&path);
        if let Some(&file) = self.loaded.get(&key) {
            return Some(file);
        }
        let bytes = match self.overlay.texts.get(&key) {
            Some(text) => Ok(text.clone().into_bytes()),
            None => std::fs::read(&path),
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                self.unresolved.push(unresolved(
                    specifier,
                    format!("cannot read `{}`: {error}", path.display()),
                    None,
                ));
                return None;
            }
        };
        let name = path.display().to_string();
        match lynx_syntax::add_source(&mut self.sources, name, bytes) {
            Ok(file) => {
                self.loaded.insert(key, file);
                self.paths.insert(file, path);
                queue.push(file);
                Some(file)
            }
            Err(diagnostic) => {
                self.unresolved.push(*diagnostic);
                None
            }
        }
    }

    /// The program loaded so far. Give its module to `resume` to add more to it.
    fn finish(&mut self) -> lynx_syntax::Parsed {
        std::mem::take(&mut self.builder).finish(self.entry, Some(self.core))
    }

    fn resume(&mut self, module: lynx_syntax::ast::Module) {
        self.builder = lynx_syntax::ProgramBuilder::resume(module);
    }

    /// `lynx:compiler`, when the program imports it.
    fn compiler_module(&self) -> Option<FileId> {
        self.loaded
            .get(&canonical(&self.stdlib.join("compiler.lynx")))
            .copied()
    }

    fn into_loaded(self, parsed: lynx_syntax::Parsed) -> Loaded {
        Loaded {
            compiler: self.compiler_module(),
            sources: self.sources,
            parsed,
            unresolved: self.unresolved,
        }
    }
}

/// A `@Test` function or method (docs/TASKS.md T15.6, T17.8).
#[derive(Clone, Debug)]
pub struct TestInfo {
    pub name: String,
    /// The class of a test method.
    pub owner: Option<String>,
    /// The module, relative to the entry's directory, with `/`.
    pub file: String,
    pub line: usize,
}

/// What the names of modules that only have tests end with. They need not be imported.
pub const TEST_FILE_SUFFIX: &str = "_test.lynx";

/// Den's project files; a directory with one of them is a project of its own.
pub const PROJECT_FILES: [&str; 2] = ["project.lynxb", "lynx.yaml"];

/// Whether `dir` is a Den project.
pub fn is_project(dir: &Path) -> bool {
    PROJECT_FILES.iter().any(|name| dir.join(name).is_file())
}

/// The project's test modules: files named `*_test.lynx` in the entry's directory and below,
/// relative to it and with `/`, in order. Directories that are hidden, or that are projects of
/// their own, are left out.
fn test_files(entry: &Path) -> std::io::Result<Vec<String>> {
    fn visit(dir: &Path, prefix: &str, out: &mut Vec<String>) -> std::io::Result<()> {
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            // Links are not followed, so a link to a parent directory does no harm
            let kind = item.file_type()?;
            if kind.is_dir() {
                if !name.starts_with('.') && !is_project(&item.path()) {
                    visit(&item.path(), &format!("{prefix}{name}/"), out)?;
                }
            } else if name.ends_with(TEST_FILE_SUFFIX) {
                out.push(format!("{prefix}{name}"));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    let root = entry
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    visit(root, "", &mut files)?;
    let entry_name = entry.file_name().map(|name| name.to_string_lossy());
    files.retain(|file| Some(file.as_str()) != entry_name.as_deref());
    files.sort();
    Ok(files)
}

/// Loads a program together with its test modules, which nothing has to import.
fn load_with_tests(entry: &Path, packages: &Packages) -> std::io::Result<Loaded> {
    let files = test_files(entry)?;
    if files.is_empty() {
        return load_program(entry, packages);
    }
    // Says that the entry cannot be read as the error it is, not as a failed import
    std::fs::metadata(entry)?;
    let entry_name = entry.file_name().unwrap_or_default().to_string_lossy();
    let imports: String = std::iter::once(entry_name.as_ref())
        .chain(files.iter().map(String::as_str))
        .map(|file| format!("import \"./{file}\";\n"))
        .collect();
    let root = entry.parent().unwrap_or(Path::new(""));
    Ok(load_program_from(
        &root.join("lynx-tests.lynx"),
        imports.into_bytes(),
        packages,
    ))
}

/// The program's `@Test` functions and methods: those in the project's own modules (the
/// entry's directory and below), not in libraries or packages. Modules named `*_test.lynx`
/// count even when nothing imports them. Diagnostics come back when the program does not
/// check.
pub fn find_tests(
    entry: &Path,
    packages: &Packages,
) -> std::io::Result<(SourceMap, Vec<Diagnostic>, Option<Vec<TestInfo>>)> {
    let Loaded {
        sources,
        parsed,
        unresolved,
        ..
    } = load_with_tests(entry, packages)?;
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(unresolved);
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Ok((sources, diagnostics, None));
    }
    let checked = lynx_sema::check_module(
        &parsed.module,
        lynx_sema::Options {
            require_main: false,
        },
    );
    diagnostics.extend(checked.diagnostics.iter().cloned());
    if checked.has_errors() {
        return Ok((sources, diagnostics, None));
    }
    let root = entry.parent().unwrap_or(Path::new(""));
    let mut tests = Vec::new();
    for &f in &checked.tests {
        let sig = &checked.functions[f.0 as usize];
        if parsed.module.library.contains(&sig.span.file) {
            continue;
        }
        // A generated test is found, and imported, through the module it is part of.
        let from = parsed.module.generated.get(&sig.span.file);
        let span = from.map_or(sig.span, |from| from.span);
        let home = parsed.module.home(sig.span.file);
        let name = Path::new(sources.file(home).name());
        let Ok(relative) = name.strip_prefix(root) else {
            continue; // a package's tests
        };
        tests.push(TestInfo {
            name: sig.name.clone(),
            owner: sig.owner.map(|o| checked.defs[o.0 as usize].name.clone()),
            file: relative.to_string_lossy().replace('\\', "/"),
            line: sources.file(span.file).line_col(span.start).line as usize,
        });
    }
    Ok((sources, diagnostics, Some(tests)))
}

/// Keeps the tests called `filter` (`Class.method` for methods), or, when there is none,
/// those whose name contains it.
pub fn filter_tests(tests: &mut Vec<TestInfo>, filter: &str) {
    let name = |test: &TestInfo| match &test.owner {
        Some(owner) => format!("{owner}.{}", test.name),
        None => test.name.clone(),
    };
    let exact = tests.iter().any(|test| name(test) == filter);
    tests.retain(|test| {
        let name = name(test);
        if exact {
            name == filter
        } else {
            name.contains(filter)
        }
    });
}

/// The Lynx source of a program that runs `tests` with lynx:testing's `TestRunner`, as a
/// module in the entry's directory. It is the entry of a test build: it may import the
/// tests even when they are not exported.
pub fn test_runner_source(tests: &[TestInfo]) -> String {
    let mut imports = String::from("import { TestRunner } from \"lynx:testing\";\n");
    let mut calls = String::new();
    for (index, test) in tests.iter().enumerate() {
        let alias = format!("test{index}");
        let (imported, call, shown) = match &test.owner {
            Some(owner) => (
                owner.clone(),
                format!("new {alias}().{}()", test.name),
                format!("{owner}.{}", test.name),
            ),
            None => (test.name.clone(), format!("{alias}()"), test.name.clone()),
        };
        let specifier = if test.file.starts_with("../") {
            test.file.clone()
        } else {
            format!("./{}", test.file)
        };
        imports.push_str(&format!(
            "import {{ {imported} as {alias} }} from \"{specifier}\";\n"
        ));
        calls.push_str(&format!("    runner.run(\"{shown}\", () -> {call});\n"));
    }
    format!(
        "{imports}\ninteger main()\n{{\n    TestRunner runner = new TestRunner();\n{calls}    return runner.finish();\n}}\n"
    )
}

/// Compiles the test runner for a program: `tests` from `find_tests`.
pub fn test_front_end(
    entry: &Path,
    tests: &[TestInfo],
    mode: Mode,
    packages: &Packages,
) -> Compiled {
    let runner = entry
        .parent()
        .unwrap_or(Path::new(""))
        .join("lynx-test-runner.lynx");
    let mut loaded = load_program_from(&runner, test_runner_source(tests).into_bytes(), packages);
    loaded.parsed.module.test_runner = Some(loaded.parsed.module.file);
    finish_front_end(loaded, mode)
}

/// The Lynx source of the program a build file compiles into (Architecture §8.2), as a
/// module in the build file's directory: its `main` calls lynx:build's `__runBuild` with
/// the build file's `build` function, which need not be exported.
pub fn build_runner_source(script: &Path) -> String {
    let name = script
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "import {{ build as __build }} from \"./{name}\";\nimport {{ __runBuild }} from \"lynx:build\";\n\ninteger main(string[] args)\n{{\n    return __runBuild(args, ctx -> __build(ctx));\n}}\n"
    )
}

/// Compiles a program whose entry module has the content `text` instead of its file's.
pub fn front_end_from(entry: &Path, text: Vec<u8>, packages: &Packages, mode: Mode) -> Compiled {
    finish_front_end(load_program_from(entry, text, packages), mode)
}

/// Compiles a build file (`lynx.build.lynx`) into its program: the build file sees
/// lynx:build's exports without importing them.
pub fn build_script_front_end(script: &Path, mode: Mode) -> Compiled {
    let runner = script
        .parent()
        .unwrap_or(Path::new(""))
        .join("lynx-build-runner.lynx");
    let mut loaded = load_program_from(
        &runner,
        build_runner_source(script).into_bytes(),
        &Packages::default(),
    );
    let module = &mut loaded.parsed.module;
    module.test_runner = Some(module.file);
    let (script, api) = (
        canonical(script),
        canonical(&stdlib_dir().join("build.lynx")),
    );
    let find = |path: &Path| {
        loaded
            .sources
            .files()
            .find(|(_, file)| canonical(Path::new(file.name())) == path)
            .map(|(id, _)| id)
    };
    if let (Some(script), Some(api)) = (find(&script), find(&api)) {
        loaded.parsed.module.build_script = Some((script, api));
    }
    finish_front_end(loaded, mode)
}

/// The one path of a file, however it was named.
pub fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

enum Target {
    Core,
    File(PathBuf),
}

fn unresolved(
    specifier: &lynx_syntax::ast::StringLit,
    message: String,
    help: Option<String>,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::error(message)
        .with_code(lynx_diagnostics::codes::E0144)
        .with_primary(specifier.span, "imported here");
    if let Some(help) = help {
        diagnostic = diagnostic.with_help(help);
    }
    diagnostic
}

/// What a module specifier names (Specification §19.2).
fn resolve(
    specifier: &lynx_syntax::ast::StringLit,
    from: Option<&Path>,
    packages: &Packages,
    stdlib: &Path,
) -> Result<Target, Box<Diagnostic>> {
    let text = specifier.value.as_str();
    let fail =
        |message: String, help: Option<String>| Err(Box::new(unresolved(specifier, message, help)));
    if let Some(name) = text.strip_prefix("lynx:") {
        if name == "core" {
            return Ok(Target::Core);
        }
        let path = stdlib.join(format!("{name}.lynx"));
        if name.is_empty() || name.contains("..") || !path.is_file() {
            return fail(
                format!("there is no standard library module `{text}`"),
                None,
            );
        }
        return Ok(Target::File(path));
    }
    let absolute = text.starts_with('/')
        || text.starts_with('\\')
        || (text.len() > 1 && text.as_bytes()[1] == b':');
    if absolute {
        return fail(
            format!("`{text}` is an absolute path"),
            Some(
                "import files with paths relative to this one, such as `./models/player.lynx`"
                    .to_string(),
            ),
        );
    }
    if text.starts_with("./") || text.starts_with("../") {
        if !text.ends_with(".lynx") {
            return fail(
                format!("`{text}` has no `.lynx` extension"),
                Some(format!("write `{text}.lynx`")),
            );
        }
        let base = from.and_then(Path::parent).unwrap_or(Path::new("."));
        let path = base.join(text);
        if !path.is_file() {
            return fail(format!("cannot find module `{text}`"), None);
        }
        return Ok(Target::File(path));
    }
    if text.is_empty() {
        return fail("an empty module specifier".to_string(), None);
    }
    let (name, rest) = match text.split_once('/') {
        Some((name, rest)) => (name, Some(rest)),
        None => (text, None),
    };
    let Some(package) = packages.0.get(name) else {
        return fail(
            format!("unknown package `{name}`"),
            Some("packages are the project's dependencies, which Den resolves; a relative path starts with `./`".to_string()),
        );
    };
    let path = match rest {
        Some(rest) if !rest.ends_with(".lynx") => {
            return fail(
                format!("`{text}` has no `.lynx` extension"),
                Some(format!("write `{text}.lynx`")),
            );
        }
        Some(rest) => package.root.join(rest),
        None => package.root.join(&package.entry),
    };
    if !path.is_file() {
        return fail(
            format!("package `{name}` has no module `{}`", path.display()),
            None,
        );
    }
    Ok(Target::File(path))
}

/// Lexes, parses, type-checks, and lowers a program, then validates the IR.
///
/// Returns an error only when the entry file cannot be read; problems in the program are
/// diagnostics. IR that fails validation is a compiler bug and panics.
pub fn front_end(path: &Path, mode: Mode) -> std::io::Result<Compiled> {
    front_end_with(path, mode, &Packages::default())
}

pub fn front_end_with(path: &Path, mode: Mode, packages: &Packages) -> std::io::Result<Compiled> {
    Ok(finish_front_end(load_program(path, packages)?, mode))
}

fn finish_front_end(loaded: Loaded, mode: Mode) -> Compiled {
    let generated = loaded.generated();
    let (sources, diagnostics, program) = check_and_lower(loaded, mode);
    Compiled {
        sources,
        diagnostics,
        program,
        generated,
    }
}

fn check_and_lower(loaded: Loaded, mode: Mode) -> (SourceMap, Vec<Diagnostic>, Option<Program>) {
    let Loaded {
        sources,
        parsed,
        unresolved,
        compiler,
    } = loaded;
    let mut diagnostics = parsed.diagnostics;
    if diagnostics.iter().any(Diagnostic::is_error) {
        diagnostics.extend(unresolved);
        return (sources, diagnostics, None);
    }
    let checked =
        lynx_sema::check_module(&parsed.module, lynx_sema::Options { require_main: true });
    let failed = checked.has_errors() || !unresolved.is_empty();
    diagnostics.extend(unresolved);
    diagnostics.extend(checked.diagnostics.iter().cloned());
    if failed {
        return (sources, diagnostics, None);
    }
    let options = lynx_ir::LowerOptions {
        overflow_checks: mode == Mode::Debug,
    };
    let program = match lynx_ir::lower(&parsed.module, &checked, options) {
        Ok(program) => program,
        Err(errors) => {
            diagnostics.extend(errors);
            return (sources, diagnostics, None);
        }
    };
    if let Some(compiler) = compiler {
        let used = processors::used_at_run_time(&program, compiler);
        if !used.is_empty() {
            diagnostics.extend(used);
            return (sources, diagnostics, None);
        }
    }
    let problems = lynx_ir::validate(&program);
    assert!(
        problems.is_empty(),
        "internal compiler error: invalid IR\n{}",
        problems.join("\n")
    );
    (sources, diagnostics, Some(program))
}

/// The build plan Den writes for `lynxc build --plan` (schemas/build-plan.schema.json).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPlan {
    pub version: u32,
    pub entry: PathBuf,
    pub output: PathBuf,
    pub mode: Mode,
    /// The project's dependencies, by the name programs import them with.
    #[serde(default)]
    pub packages: Packages,
    /// Limits on annotation processors, which `load` moves to `packages`.
    #[serde(default)]
    pub processors: ProcessorLimits,
}

pub const BUILD_PLAN_VERSION: u32 = 1;

impl BuildPlan {
    /// Reads a plan. Relative paths in it are relative to the plan file's directory.
    pub fn load(path: &Path) -> Result<BuildPlan, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut plan: BuildPlan = serde_json::from_str(&text)
            .map_err(|e| format!("invalid build plan {}: {e}", path.display()))?;
        if plan.version != BUILD_PLAN_VERSION {
            return Err(format!(
                "build plan {} has version {}, but this lynxc reads version {BUILD_PLAN_VERSION}",
                path.display(),
                plan.version
            ));
        }
        let base = path.parent().unwrap_or(Path::new("."));
        plan.entry = base.join(&plan.entry);
        plan.output = base.join(&plan.output);
        plan.packages.1 = plan.processors;
        for package in plan.packages.0.values_mut() {
            package.root = base.join(&package.root);
        }
        Ok(plan)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// Clang, GCC, and compatible drivers.
    Gnu,
    /// Microsoft `cl.exe`.
    Msvc,
}

/// A C compiler, with the environment it needs (MSVC needs `INCLUDE`, `LIB`, and `PATH`).
#[derive(Clone, Debug)]
pub struct CCompiler {
    pub flavor: Flavor,
    pub program: OsString,
    pub envs: Vec<(OsString, OsString)>,
    /// Arguments before any others: `--target=...` when cross-compiling with Clang.
    pub args: Vec<OsString>,
}

impl CCompiler {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.envs(self.envs.iter().map(|(k, v)| (k, v)));
        command.args(&self.args);
        command
    }
}

/// A C compiler that compiles and links for `target` (T18.8): the host compiler for the
/// host, otherwise Clang with `--target` (or `LYNX_CC`, which must accept it), or on
/// Windows the MSVC compiler for the target's architecture.
pub fn find_c_compiler_for(target: Option<&str>) -> Result<CCompiler, String> {
    #[cfg(feature = "llvm")]
    let host = lynx_codegen_llvm::host_triple();
    #[cfg(not(feature = "llvm"))]
    let host = String::new();
    let Some(target) = target.filter(|t| *t != host) else {
        return find_c_compiler();
    };
    // On Windows, `LIB` and `INCLUDE` from a developer prompt name the host's libraries;
    // Clang needs the target architecture's, which Visual Studio's own tools have.
    #[cfg(windows)]
    let target_envs: Vec<(OsString, OsString)> = if target.ends_with("windows-msvc") {
        let arch = target.split('-').next().unwrap_or_default();
        cc::windows_registry::find(arch, "cl.exe")
            .map(|command| {
                command
                    .get_envs()
                    .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    #[cfg(not(windows))]
    let target_envs: Vec<(OsString, OsString)> = Vec::new();
    let cross = |program: OsString| CCompiler {
        flavor: Flavor::Gnu,
        program,
        envs: target_envs.clone(),
        args: vec![format!("--target={target}").into()],
    };
    if let Some(program) = std::env::var_os("LYNX_CC") {
        return Ok(cross(program));
    }
    if runs("clang") {
        return Ok(cross("clang".into()));
    }
    #[cfg(windows)]
    if target.ends_with("windows-msvc") {
        let arch = target.split('-').next().unwrap_or_default();
        if let Some(command) = cc::windows_registry::find(arch, "cl.exe") {
            return Ok(CCompiler {
                flavor: Flavor::Msvc,
                program: command.get_program().to_owned(),
                envs: command
                    .get_envs()
                    .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
                    .collect(),
                args: Vec::new(),
            });
        }
    }
    Err(format!(
        "building for {target} needs Clang (or set LYNX_CC to a compiler that accepts --target)"
    ))
}

fn runs(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Finds a C compiler: `LYNX_CC` if set, then Clang, then (on Windows) MSVC, then GCC or `cc`.
pub fn find_c_compiler() -> Result<CCompiler, String> {
    if let Some(program) = std::env::var_os("LYNX_CC") {
        let stem = Path::new(&program)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let flavor = if stem == "cl" || stem == "clang-cl" {
            Flavor::Msvc
        } else {
            Flavor::Gnu
        };
        return Ok(CCompiler {
            flavor,
            program,
            envs: Vec::new(),
            args: Vec::new(),
        });
    }
    let gnu = |name: &str| CCompiler {
        flavor: Flavor::Gnu,
        program: name.into(),
        envs: Vec::new(),
        args: Vec::new(),
    };
    if runs("clang") {
        return Ok(gnu("clang"));
    }
    #[cfg(windows)]
    {
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "x86_64"
        };
        if let Some(command) = cc::windows_registry::find(arch, "cl.exe") {
            return Ok(CCompiler {
                flavor: Flavor::Msvc,
                program: command.get_program().to_owned(),
                envs: command
                    .get_envs()
                    .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
                    .collect(),
                args: Vec::new(),
            });
        }
    }
    for name in ["gcc", "cc"] {
        if runs(name) {
            return Ok(gnu(name));
        }
    }
    Err(if cfg!(windows) {
        "no C compiler found: install LLVM (clang) or Build Tools for Visual Studio with the C++ workload, or set LYNX_CC"
    } else if cfg!(target_os = "macos") {
        "no C compiler found: run `xcode-select --install`, or set LYNX_CC"
    } else {
        "no C compiler found: install clang or gcc, or set LYNX_CC"
    }
    .to_string())
}

#[derive(Debug)]
pub enum BuildError {
    NoCompiler(String),
    Io(std::io::Error),
    /// The C compiler rejected the generated code: a compiler bug.
    CCompilerFailed {
        command: String,
        output: String,
    },
    /// The LLVM backend cannot build this program or target.
    Llvm(String),
    /// LLVM rejected the generated code: a compiler bug.
    LlvmFailed(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::NoCompiler(message) => f.write_str(message),
            BuildError::Io(error) => write!(f, "{error}"),
            BuildError::CCompilerFailed { command, output } => {
                write!(
                    f,
                    "the C compiler failed (this is a bug in lynxc)\ncommand: {command}\n{output}"
                )
            }
            BuildError::Llvm(message) => f.write_str(message),
            BuildError::LlvmFailed(message) => {
                write!(f, "LLVM failed (this is a bug in lynxc)\n{message}")
            }
        }
    }
}

impl From<std::io::Error> for BuildError {
    fn from(error: std::io::Error) -> Self {
        BuildError::Io(error)
    }
}

/// A temporary directory, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(purpose: &str) -> std::io::Result<TempDir> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lynx-{purpose}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path)?;
        Ok(TempDir(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The executable path for a requested output: on Windows, a path without an extension
/// gets `.exe`, whichever C compiler links it (MSVC adds it, Clang does not).
pub fn executable_path(output: &Path) -> PathBuf {
    let suffix = std::env::consts::EXE_SUFFIX;
    if !suffix.is_empty() && output.extension().is_none() {
        output.with_extension(&suffix[1..])
    } else {
        output.to_path_buf()
    }
}

/// Writes the runtime's sources into `dir`: `include/lynx.h`, `lynx_runtime.c`, and the
/// garbage collector under `bdwgc/`.
pub fn write_runtime_sources(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.join("include"))?;
    std::fs::write(dir.join("include/lynx.h"), lynx_runtime_build::LYNX_H)?;
    std::fs::write(dir.join("lynx_runtime.c"), lynx_runtime_build::RUNTIME_C)?;
    std::fs::write(dir.join("lynx_gc.c"), lynx_runtime_build::GC_C)?;
    std::fs::create_dir_all(dir.join("msvc"))?;
    std::fs::write(
        dir.join("msvc/atomic_ops.h"),
        lynx_runtime_build::MSVC_ATOMIC_OPS_H,
    )?;
    for (relative, bytes) in lynx_runtime_build::BDWGC_FILES {
        let path = dir.join("bdwgc").join(relative);
        std::fs::create_dir_all(path.parent().expect("files are in a directory"))?;
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

/// Where compiled runtimes are kept: `LYNX_CACHE_DIR`, or the platform's cache directory.
fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LYNX_CACHE_DIR") {
        return dir.into();
    }
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|home| home.join("Library/Caches"))
    } else {
        env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|home| home.join(".cache")))
    };
    base.map_or_else(
        || std::env::temp_dir().join("lynx-cache"),
        |b| b.join("lynx"),
    )
}

/// FNV-1a, for cache keys.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &byte in *part {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash = hash.wrapping_mul(0x0100_0000_01b3); // separates the parts
    }
    hash
}

fn run(mut command: Command) -> Result<(), BuildError> {
    let result = command.output()?;
    if result.status.success() {
        return Ok(());
    }
    Err(BuildError::CCompilerFailed {
        command: format!("{command:?}"),
        output: format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        ),
    })
}

/// Collector settings: fatal errors go to stderr instead of a Windows message box, the heap
/// is not executable (macOS on Apple silicon refuses executable pages), and threads that
/// lynx:threading starts register with the collector.
const GC_DEFINES: [&str; 3] = ["NO_MSGBOX_ON_ERROR", "NO_EXECUTE_PERMISSION", "GC_THREADS"];

/// The runtime and garbage collector compiled by `compiler`: from the cache, or compiled
/// now (a few seconds, once per compiler and runtime version).
pub fn runtime_objects(compiler: &CCompiler) -> Result<Vec<PathBuf>, BuildError> {
    runtime_objects_for(compiler, false)
}

/// The runtime for the C backend (`unwind == false`: `setjmp` exceptions and the Boehm
/// collector) or the LLVM backend (`unwind == true`: zero-cost exceptions and the runtime's
/// own collector, built with `LYNX_UNWIND` and `LYNX_GC`).
pub fn runtime_objects_for(compiler: &CCompiler, unwind: bool) -> Result<Vec<PathBuf>, BuildError> {
    let extension = match compiler.flavor {
        Flavor::Gnu => "o",
        Flavor::Msvc => "obj",
    };
    let mut names = vec![format!("lynx_runtime.{extension}")];
    if !unwind {
        names.push(format!("gc.{extension}"));
    }
    let key = fnv(&[
        lynx_runtime_build::RUNTIME_HASH.as_bytes(),
        compiler.program.to_string_lossy().as_bytes(),
        compiler
            .args
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
            .as_bytes(),
        GC_DEFINES.join(" ").as_bytes(),
        if unwind { b"unwind" } else { b"setjmp" },
    ]);
    let root = cache_dir().join("runtime");
    let dir = root.join(format!("{key:016x}"));
    let objects: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
    if objects.iter().all(|object| object.exists()) {
        return Ok(objects);
    }

    // Compile into a private directory, then move it into place, so parallel builds that
    // both find no runtime do not see each other's half-written files.
    std::fs::create_dir_all(&root)?;
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let staging = root.join(format!(
        ".staging-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), BuildError> {
        let sources = staging.join("src");
        let out = staging.join("out");
        write_runtime_sources(&sources)?;
        std::fs::create_dir_all(&out)?;
        let mut units = vec![("lynx_runtime.c", true, &names[0])];
        if !unwind {
            units.push(("bdwgc/extra/gc.c", false, &names[1]));
        }
        for (source, is_runtime, object) in units {
            let mut command = compiler.command();
            command.current_dir(&sources);
            match compiler.flavor {
                Flavor::Gnu => {
                    // The collector uses platform extensions, so only the runtime is strict C11.
                    if is_runtime {
                        command.arg("-std=c11");
                    }
                    command.args(["-c", "-O2", "-w"]);
                    if !cfg!(windows) {
                        command.arg("-pthread");
                    }
                    if unwind {
                        // Exceptions unwind through the runtime's frames.
                        command.args(["-DLYNX_UNWIND", "-DLYNX_GC", "-funwind-tables"]);
                    }
                    command.args(GC_DEFINES.map(|d| format!("-D{d}")));
                    // The collector's atomic operations from the compiler's builtins.
                    command.arg("-DGC_BUILTIN_ATOMIC");
                    command.args(["-D_CRT_SECURE_NO_WARNINGS", "-Iinclude", "-Ibdwgc/include"]);
                    command.arg("-o").arg(out.join(object)).arg(source);
                }
                Flavor::Msvc => {
                    if is_runtime {
                        command.arg("/std:c11");
                    }
                    command.args(["/nologo", "/c", "/O2", "/w"]);
                    if unwind {
                        command.args(["/DLYNX_UNWIND", "/DLYNX_GC"]);
                    }
                    command.args(GC_DEFINES.map(|d| format!("/D{d}")));
                    // MSVC has no `__atomic` builtins: the collector's atomic operations
                    // come from runtime/msvc/atomic_ops.h.
                    command.arg("/Imsvc");
                    command.args(["/D_CRT_SECURE_NO_WARNINGS", "/Iinclude", "/Ibdwgc/include"]);
                    let mut fo = OsString::from("/Fo:");
                    fo.push(out.join(object));
                    command.arg(fo).arg(source);
                }
            }
            run(command)?;
        }
        // Another build may have finished first; its objects are just as good.
        if std::fs::rename(&out, &dir).is_err() && !objects.iter().all(|o| o.exists()) {
            std::fs::rename(&out, &dir)?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    Ok(objects)
}

/// Builds an executable with the chosen backend. Returns its path (see
/// [`executable_path`]).
pub fn build_with(
    program: &Program,
    options: &BuildOptions,
    output: &Path,
) -> Result<PathBuf, BuildError> {
    match options.backend {
        Backend::C => build_executable(program, options.mode, output),
        Backend::Llvm => build_llvm(program, options, output),
    }
}

#[cfg(not(feature = "llvm"))]
fn build_llvm(_: &Program, _: &BuildOptions, _: &Path) -> Result<PathBuf, BuildError> {
    Err(BuildError::Llvm(
        "this lynxc was built without the LLVM backend; use the C backend".to_string(),
    ))
}

/// The program's sources for the LLVM backend's debug information.
#[cfg(feature = "llvm")]
fn debug_sources(sources: &SourceMap) -> lynx_codegen_llvm::Sources {
    lynx_codegen_llvm::Sources {
        files: sources
            .files()
            .map(|(_, file)| {
                let name = Path::new(file.name());
                let name = std::path::absolute(name).unwrap_or_else(|_| name.to_path_buf());
                (name.to_string_lossy().into_owned(), file.text().to_string())
            })
            .collect(),
    }
}

/// The program as LLVM IR text (`lynxc build --emit-llvm`).
#[cfg(feature = "llvm")]
pub fn llvm_ir(program: &Program, options: &BuildOptions) -> Result<String, BuildError> {
    let sources = options
        .sources
        .filter(|_| options.mode == Mode::Debug)
        .map(debug_sources);
    lynx_codegen_llvm::emit_ir(
        program,
        &lynx_codegen_llvm::Options {
            triple: options.target.clone(),
            optimize: options.mode == Mode::Release,
            debug: sources.as_ref(),
            thread_locals: has_thread_locals(options),
        },
    )
    .map_err(BuildError::Llvm)
}

/// Whether the C compiler that links a build uses the platform's thread-local variables, as
/// LLVM does. GCC on Windows (MinGW) emulates them.
#[cfg(feature = "llvm")]
fn has_thread_locals(options: &BuildOptions) -> bool {
    if !cfg!(windows) {
        return true;
    }
    let Ok(compiler) = find_c_compiler_for(options.target.as_deref()) else {
        return true;
    };
    compiler.flavor == Flavor::Msvc || is_clang(&compiler)
}

fn is_clang(compiler: &CCompiler) -> bool {
    Path::new(&compiler.program)
        .file_stem()
        .is_some_and(|stem| stem.to_string_lossy().contains("clang"))
        || compiler
            .command()
            .arg("--version")
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("clang"))
}

/// The program as an object file for the target (LLVM backend), to link with the runtime
/// built with `LYNX_UNWIND` (for cross-compilation, where lynxc cannot link).
#[cfg(feature = "llvm")]
pub fn llvm_object(program: &Program, options: &BuildOptions) -> Result<Vec<u8>, BuildError> {
    let ir = llvm_ir(program, options)?;
    lynx_codegen_llvm::object::compile(
        &ir,
        options.target.as_deref(),
        options.mode == Mode::Release,
    )
    .map_err(BuildError::LlvmFailed)
}

/// LLVM compiles the program to an object file, and the C compiler links it with the
/// runtime built for zero-cost exceptions.
#[cfg(feature = "llvm")]
fn build_llvm(
    program: &Program,
    options: &BuildOptions,
    output: &Path,
) -> Result<PathBuf, BuildError> {
    let compiler =
        find_c_compiler_for(options.target.as_deref()).map_err(BuildError::NoCompiler)?;
    let runtime = runtime_objects_for(&compiler, true)?;
    let object = llvm_object(program, options)?;
    let windows = options
        .target
        .as_deref()
        .map_or(cfg!(windows), |t| t.contains("windows"));
    let dir = TempDir::new("build")?;
    let extension = match compiler.flavor {
        Flavor::Gnu => "o",
        Flavor::Msvc => "obj",
    };
    let object_path = dir.path().join(format!("program.{extension}"));
    std::fs::write(&object_path, object)?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let output = std::path::absolute(if windows && output.extension().is_none() {
        output.with_extension("exe")
    } else {
        output.to_path_buf()
    })?;
    let debug = options.mode == Mode::Debug;
    let mut command = compiler.command();
    command.current_dir(dir.path());
    match compiler.flavor {
        Flavor::Gnu => {
            if debug {
                command.arg("-g");
            }
            command
                .arg("-o")
                .arg(&output)
                .arg(&object_path)
                .args(&runtime);
            // Sockets (lynx:networking), math, and threads, for the target's system.
            if windows {
                command.arg("-lws2_32");
            } else {
                command.args(["-lm", "-pthread"]);
            }
        }
        Flavor::Msvc => {
            let mut fe = OsString::from("/Fe:");
            fe.push(&output);
            command
                .arg("/nologo")
                .arg(fe)
                .arg(&object_path)
                .args(&runtime)
                .arg("ws2_32.lib");
            if debug {
                command.args(["/link", "/DEBUG"]);
            }
        }
    }
    match (run(command), &options.target) {
        // Linking for another target fails when its C libraries are not installed.
        (Err(BuildError::CCompilerFailed { output, .. }), Some(target))
            if !compiler.args.is_empty() =>
        {
            Err(BuildError::Llvm(format!(
                "cannot link for {target}; its C libraries may not be installed (on Windows, the MSVC build tools for the target's architecture)\n{output}"
            )))
        }
        (result, _) => {
            result?;
            // On macOS the debug information stays in the object files, which the
            // executable only points to, and the object file is about to be deleted:
            // dsymutil gathers it into `<output>.dSYM`, where debuggers look.
            let apple = match &options.target {
                Some(target) => target.contains("apple"),
                None => cfg!(target_os = "macos"),
            };
            if debug && apple {
                let mut dsymutil = Command::new("dsymutil");
                dsymutil.arg(&output);
                run(dsymutil)?;
            }
            Ok(output)
        }
    }
}

/// Generates C for `program`, compiles it, links it with the runtime, and writes the
/// executable. Returns the path of the executable (see [`executable_path`]).
pub fn build_executable(
    program: &Program,
    mode: Mode,
    output: &Path,
) -> Result<PathBuf, BuildError> {
    let compiler = find_c_compiler().map_err(BuildError::NoCompiler)?;
    let runtime = runtime_objects(&compiler)?;
    let dir = TempDir::new("build")?;
    let include = dir.path().join("include");
    std::fs::create_dir_all(&include)?;
    std::fs::write(include.join("lynx.h"), lynx_runtime_build::LYNX_H)?;
    let source = dir.path().join("program.c");
    std::fs::write(&source, lynx_codegen_c::emit(program))?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let output = std::path::absolute(executable_path(output))?;

    let mut command = compiler.command();
    command.current_dir(dir.path());
    match compiler.flavor {
        Flavor::Gnu => {
            command.args(["-std=c11", "-w", "-D_CRT_SECURE_NO_WARNINGS"]);
            if cfg!(windows) && is_clang(&compiler) {
                // Like MSVC, Clang makes `volatile` atomic on Windows, and calls a library
                // that is not there for larger structs. GCC does not know the option.
                command.arg("-fno-ms-volatile");
            }
            command.args(match mode {
                Mode::Debug => ["-O0", "-g"],
                Mode::Release => ["-O2", "-DNDEBUG"],
            });
            command
                .arg("-I")
                .arg(&include)
                .arg("-o")
                .arg(&output)
                .arg(&source)
                .args(&runtime);
            // Sockets (lynx:networking), math, and threads.
            if cfg!(windows) {
                command.arg("-lws2_32");
            } else {
                command.args(["-lm", "-pthread"]);
            }
        }
        Flavor::Msvc => {
            command.args(["/nologo", "/std:c11", "/w", "/D_CRT_SECURE_NO_WARNINGS"]);
            command.arg(match mode {
                Mode::Debug => "/Od",
                Mode::Release => "/O2",
            });
            let mut fe = OsString::from("/Fe:");
            fe.push(&output);
            command
                .arg("/I")
                .arg(&include)
                .arg(fe)
                .arg(&source)
                .args(&runtime)
                .arg("ws2_32.lib");
        }
    }
    run(command)?;
    Ok(output)
}

/// The output path for `file.lynx` when none is given: `file` (`file.exe` on Windows).
pub fn default_output(entry: &Path) -> PathBuf {
    executable_path(&entry.with_extension(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_get_the_platform_suffix() {
        let expected = if cfg!(windows) {
            "build/app.exe"
        } else {
            "build/app"
        };
        assert_eq!(
            executable_path(Path::new("build/app")),
            PathBuf::from(expected)
        );
        assert_eq!(
            executable_path(Path::new("build/app.bin")),
            PathBuf::from("build/app.bin")
        );
        let expected = if cfg!(windows) {
            "src/hello.exe"
        } else {
            "src/hello"
        };
        assert_eq!(
            default_output(Path::new("src/hello.lynx")),
            PathBuf::from(expected)
        );
    }
}
