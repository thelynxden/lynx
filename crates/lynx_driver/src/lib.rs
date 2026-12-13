//! The compilation pipeline: source file to IR, and IR to a native executable through the
//! C backend (docs/TASKS.md Phase 5).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use lynx_diagnostics::{Diagnostic, SourceMap};
use lynx_ir::ir::Program;
use serde::Deserialize;

/// Debug builds check integer overflow and are not optimized; release builds wrap and are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Debug,
    Release,
}

/// The result of the front end. `program` is present when there were no errors.
pub struct Compiled {
    pub sources: SourceMap,
    pub diagnostics: Vec<Diagnostic>,
    pub program: Option<Program>,
}

/// `lynx:core`, the part of the core library written in Lynx (stdlib/core.lynx).
pub const CORE: &str = include_str!("../../../stdlib/core.lynx");

/// Parses a program's file together with `lynx:core`, which every program can use.
pub fn parse_program(
    sources: &mut SourceMap,
    file: lynx_diagnostics::FileId,
) -> lynx_syntax::Parsed {
    let core = sources.add("lynx:core", CORE);
    lynx_syntax::parse_with(file, sources.file(file).text(), &[(core, CORE)])
}

/// Lexes, parses, type-checks, and lowers one file, then validates the IR.
///
/// Returns an error only when the file cannot be read; problems in the program are
/// diagnostics. IR that fails validation is a compiler bug and panics.
pub fn front_end(path: &Path, mode: Mode) -> std::io::Result<Compiled> {
    let bytes = std::fs::read(path)?;
    let mut sources = SourceMap::new();
    let file = match lynx_syntax::add_source(&mut sources, path.display().to_string(), bytes) {
        Ok(file) => file,
        Err(diagnostic) => {
            return Ok(Compiled {
                sources,
                diagnostics: vec![*diagnostic],
                program: None,
            });
        }
    };
    let parsed = parse_program(&mut sources, file);
    let mut diagnostics = parsed.diagnostics;
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Ok(Compiled {
            sources,
            diagnostics,
            program: None,
        });
    }
    let checked =
        lynx_sema::check_module(&parsed.module, lynx_sema::Options { require_main: true });
    let failed = checked.has_errors();
    diagnostics.extend(checked.diagnostics.iter().cloned());
    if failed {
        return Ok(Compiled {
            sources,
            diagnostics,
            program: None,
        });
    }
    let options = lynx_ir::LowerOptions {
        overflow_checks: mode == Mode::Debug,
    };
    let program = match lynx_ir::lower(&parsed.module, &checked, options) {
        Ok(program) => program,
        Err(errors) => {
            diagnostics.extend(errors);
            return Ok(Compiled {
                sources,
                diagnostics,
                program: None,
            });
        }
    };
    let problems = lynx_ir::validate(&program);
    assert!(
        problems.is_empty(),
        "internal compiler error: invalid IR\n{}",
        problems.join("\n")
    );
    Ok(Compiled {
        sources,
        diagnostics,
        program: Some(program),
    })
}

// ===== build plans (Architecture §2.2) =============================================

/// The build plan Den writes for `lynxc build --plan` (schemas/build-plan.schema.json).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPlan {
    pub version: u32,
    pub entry: PathBuf,
    pub output: PathBuf,
    pub mode: Mode,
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
        Ok(plan)
    }
}

// ===== C compiler ======================================================================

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
}

impl CCompiler {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.envs(self.envs.iter().map(|(k, v)| (k, v)));
        command
    }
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
        });
    }
    let gnu = |name: &str| CCompiler {
        flavor: Flavor::Gnu,
        program: name.into(),
        envs: Vec::new(),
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

/// Collector settings: fatal errors go to stderr instead of a Windows message box, and the
/// heap is not executable (macOS on Apple silicon refuses executable pages).
const GC_DEFINES: [&str; 2] = ["NO_MSGBOX_ON_ERROR", "NO_EXECUTE_PERMISSION"];

/// The runtime and garbage collector compiled by `compiler`: from the cache, or compiled
/// now (a few seconds, once per compiler and runtime version).
pub fn runtime_objects(compiler: &CCompiler) -> Result<Vec<PathBuf>, BuildError> {
    let extension = match compiler.flavor {
        Flavor::Gnu => "o",
        Flavor::Msvc => "obj",
    };
    let names = [
        format!("lynx_runtime.{extension}"),
        format!("gc.{extension}"),
    ];
    let key = fnv(&[
        lynx_runtime_build::RUNTIME_HASH.as_bytes(),
        compiler.program.to_string_lossy().as_bytes(),
        GC_DEFINES.join(" ").as_bytes(),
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
        let units = [
            ("lynx_runtime.c", true, &names[0]),
            ("bdwgc/extra/gc.c", false, &names[1]),
        ];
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
                    command.args(GC_DEFINES.map(|d| format!("-D{d}")));
                    command.args(["-D_CRT_SECURE_NO_WARNINGS", "-Iinclude", "-Ibdwgc/include"]);
                    command.arg("-o").arg(out.join(object)).arg(source);
                }
                Flavor::Msvc => {
                    if is_runtime {
                        command.arg("/std:c11");
                    }
                    command.args(["/nologo", "/c", "/O2", "/w"]);
                    command.args(GC_DEFINES.map(|d| format!("/D{d}")));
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
            if !cfg!(windows) {
                command.arg("-lm");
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
                .args(&runtime);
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
