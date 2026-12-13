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
    let parsed = lynx_syntax::parse(file, sources.file(file).text());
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

/// Generates C for `program`, compiles it with the runtime, and writes the executable.
/// Returns the path of the executable (see [`executable_path`]).
pub fn build_executable(
    program: &Program,
    mode: Mode,
    output: &Path,
) -> Result<PathBuf, BuildError> {
    let compiler = find_c_compiler().map_err(BuildError::NoCompiler)?;
    let dir = TempDir::new("build")?;
    let include = dir.path().join("include");
    std::fs::create_dir_all(&include)?;
    std::fs::write(include.join("lynx.h"), lynx_runtime_build::LYNX_H)?;
    let runtime = dir.path().join("lynx_runtime.c");
    std::fs::write(&runtime, lynx_runtime_build::RUNTIME_C)?;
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
                .arg(&runtime);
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
                .arg(&runtime);
        }
    }
    let result = command.output()?;
    if !result.status.success() {
        return Err(BuildError::CCompilerFailed {
            command: format!("{command:?}"),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            ),
        });
    }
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
