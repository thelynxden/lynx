//! `lynxc`, the Lynx compiler command-line tool.
//!
//! Exit codes (Architecture §2.2): 0 success, 1 errors in the program, 2 internal error.
//! `build` and `run` compile through the C or LLVM backend (or run the IR interpreter).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use lynx_diagnostics::{Diagnostic, FileId, SourceMap, render_human, render_json};
use lynx_driver::{BuildError, BuildOptions, Mode, Packages};
use lynx_ir::ir::Program;

#[derive(Parser)]
#[command(
    name = "lynxc",
    version,
    about = "The Lynx compiler",
    arg_required_else_help = true,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    /// When to color messages: `auto` colors them on a terminal, unless `NO_COLOR` is set
    /// (`CLICOLOR_FORCE` colors them anywhere)
    #[arg(long, global = true, value_enum, default_value_t = ColorWhen::Auto)]
    color: ColorWhen,
    /// Explain an error code, such as E0103, with examples
    #[arg(long, value_name = "CODE")]
    explain: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ColorWhen {
    Auto,
    Always,
    Never,
}

/// Whether messages on standard error are colored; decided once, from `--color`.
static COLOR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn decide_color(when: ColorWhen) -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    match when {
        ColorWhen::Always => true,
        ColorWhen::Never => false,
        ColorWhen::Auto if set("NO_COLOR") => false,
        ColorWhen::Auto
            if set("CLICOLOR_FORCE") && std::env::var_os("CLICOLOR_FORCE") != Some("0".into()) =>
        {
            true
        }
        ColorWhen::Auto => {
            std::io::stderr().is_terminal()
                && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
        }
    }
}

fn color() -> bool {
    *COLOR.get_or_init(|| decide_color(ColorWhen::Auto))
}

/// Standard error, which turns the ANSI styles into console calls where a Windows console
/// needs them.
fn stderr() -> anstream::AutoStream<std::io::Stderr> {
    let choice = if color() {
        anstream::ColorChoice::Always
    } else {
        anstream::ColorChoice::Never
    };
    anstream::AutoStream::new(std::io::stderr(), choice)
}

/// Prints `error: message`, with `error` in bold red when colors are on.
fn print_error(message: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    let mut out = stderr();
    let _ = if color() {
        writeln!(out, "\x1b[1;31merror\x1b[0m\x1b[1m: {message}\x1b[0m")
    } else {
        writeln!(out, "error: {message}")
    };
}

macro_rules! error {
    ($($arg:tt)*) => {
        print_error(format_args!($($arg)*))
    };
}

#[derive(Subcommand)]
// One value for the whole run: its size does not matter.
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Compile a program to a native executable
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan"]))]
    Build {
        /// The `.lynx` file with `main`
        file: Option<PathBuf>,
        /// A build plan written by Den (Architecture §2.2), instead of a file
        #[arg(long, conflicts_with_all = ["output", "release"])]
        plan: Option<PathBuf>,
        /// Where to write the executable (default: next to the source file)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Optimize, and wrap on integer overflow instead of stopping
        #[arg(long)]
        release: bool,
        /// The code generator (default: LLVM for release builds when available, else C)
        #[arg(long, value_enum)]
        backend: Option<BuildBackend>,
        /// The target triple to build for, such as aarch64-apple-darwin (LLVM backend)
        #[arg(long, value_name = "TRIPLE")]
        target: Option<String>,
        /// Also write the generated C to this file
        #[arg(long, value_name = "PATH")]
        emit_c: Option<PathBuf>,
        /// Also write the generated LLVM IR to this file
        #[arg(long, value_name = "PATH")]
        emit_llvm: Option<PathBuf>,
        /// Write an object file to this path instead of linking an executable (LLVM
        /// backend; link it with the runtime built with `LYNX_UNWIND`)
        #[arg(long, value_name = "PATH")]
        emit_obj: Option<PathBuf>,
        /// Also write the code annotation processors generate to files in this directory
        #[arg(long, value_name = "DIR", conflicts_with_all = ["test", "build_script"])]
        emit_generated: Option<PathBuf>,
        /// Print the IR (for debugging the compiler)
        #[arg(long)]
        dump_ir: bool,
        /// Build a program that runs the `@Test` functions and methods instead of `main`
        #[arg(long)]
        test: bool,
        /// With `--test`: run only the tests whose name (`Class.method` for methods) is this,
        /// or contains it when none has exactly this name
        #[arg(long, value_name = "NAME", requires = "test")]
        test_filter: Option<String>,
        /// The file is a build file (`lynx.build.lynx`): build the program Den runs it as,
        /// which prints its configuration as JSON or runs one of its tasks
        #[arg(long, conflicts_with_all = ["plan", "test"], group = "build_file")]
        build_script: bool,
        /// Read the text of the entry module from this file, for Den, which makes a module
        /// from the tasks of `project.lynxb`; the module keeps its name and place
        #[arg(long, value_name = "PATH", conflicts_with_all = ["plan", "test"], group = "build_file")]
        source: Option<PathBuf>,
        /// Write the paths of the build file and every file it imports to this file, one
        /// per line, for Den to know when to build it again
        #[arg(long, value_name = "PATH", requires = "build_file")]
        dep_file: Option<PathBuf>,
        /// How to print diagnostics
        #[arg(long, value_enum, default_value_t = MessageFormat::Human)]
        message_format: MessageFormat,
    },
    /// Compile and run a program
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan"]))]
    Run {
        /// The `.lynx` file with `main`
        file: Option<PathBuf>,
        /// A build plan written by Den, for its entry file and packages
        #[arg(long)]
        plan: Option<PathBuf>,
        /// Optimize, and wrap on integer overflow instead of stopping
        #[arg(long)]
        release: bool,
        /// How to run the program (default: LLVM for release builds when available, else C)
        #[arg(long, value_enum)]
        backend: Option<Backend>,
        /// How to print diagnostics
        #[arg(long, value_enum, default_value_t = MessageFormat::Human)]
        message_format: MessageFormat,
        /// Arguments for the program
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Print a program's `@Test` functions and methods as JSON, for `den test`
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan"]))]
    ListTests {
        /// The `.lynx` file with `main`
        file: Option<PathBuf>,
        /// A build plan written by Den, for its entry file and packages
        #[arg(long)]
        plan: Option<PathBuf>,
    },
    /// Check a program for errors without building it
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan"]))]
    Check {
        /// The `.lynx` file to check
        file: Option<PathBuf>,
        /// A build plan written by Den, for its entry file and packages
        #[arg(long)]
        plan: Option<PathBuf>,
        /// Read the text of the module from this file, as `build --source` does
        #[arg(long, value_name = "PATH", conflicts_with_all = ["plan", "dump_types"])]
        source: Option<PathBuf>,
        /// How to print diagnostics
        #[arg(long, value_enum, default_value_t = MessageFormat::Human)]
        message_format: MessageFormat,
        /// Print the type of every expression (for debugging the type checker)
        #[arg(long)]
        dump_types: bool,
    },
    /// Print the code that annotation processors generate for a program
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan"]))]
    Expand {
        /// The `.lynx` file with `main`
        file: Option<PathBuf>,
        /// A build plan written by Den, for its entry file and packages
        #[arg(long)]
        plan: Option<PathBuf>,
    },
    /// Write HTML documentation of a program's modules from their LynxDoc comments
    #[command(group = clap::ArgGroup::new("input").required(true).args(["file", "plan", "stdlib"]))]
    Doc {
        /// The `.lynx` file with `main` (its directory's modules are documented)
        file: Option<PathBuf>,
        /// A build plan written by Den, for its entry file and packages
        #[arg(long)]
        plan: Option<PathBuf>,
        /// Where to write the pages (default: `build/doc` next to the entry file)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Document what is not exported, and private members, too
        #[arg(long)]
        private: bool,
        /// The project's name, at the top of every page (default: the entry's directory)
        #[arg(long)]
        title: Option<String>,
        /// Document the standard library instead (default output: `build/stdlib-doc`)
        #[arg(long)]
        stdlib: bool,
        /// Print the standard library's reference as JSON, for other tools
        #[arg(long, requires = "stdlib")]
        json: bool,
    },
    /// Print a module's Referenceable Lynx (.r.lynx): what it offers, without its code
    Reference {
        /// The `.lynx` file, or a standard library module such as `lynx:collections`
        module: PathBuf,
        /// Write it to this file instead
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Format Lynx files in the house style, keeping their comments
    Fmt {
        /// Files, or directories to format every `.lynx` file in (default: the current
        /// directory); `-` formats standard input to standard output
        paths: Vec<PathBuf>,
        /// Change nothing: list the files that are not formatted, and fail if there are any
        #[arg(long)]
        check: bool,
    },
    /// Parse a source file (for debugging the parser)
    Parse {
        /// The `.lynx` file to parse
        file: PathBuf,
        /// Print the syntax tree, with every compound expression in parentheses
        #[arg(long)]
        dump_ast: bool,
    },
    /// Print the tokens of a source file (for debugging the lexer)
    Lex {
        /// The `.lynx` file to read
        file: PathBuf,
    },
    /// Print a file's tokens, syntax tree, and syntax errors in the canonical form that the
    /// front end written in Lynx prints too (T24.1)
    #[command(hide = true)]
    DumpSyntax {
        /// The `.lynx` file to read
        file: PathBuf,
    },
    /// Print a program's diagnostics and the type of every expression of its entry file in
    /// the canonical form that the checker written in Lynx prints too (T24.2)
    #[command(hide = true)]
    DumpCheck {
        /// The entry `.lynx` file
        file: PathBuf,
    },
    /// Print the host C compiler and its environment as `NAME=VALUE` lines (`LYNX_CC`,
    /// `LYNX_CC_FLAVOR`, then what it needs, such as MSVC's `INCLUDE`), for running the
    /// compiler written in Lynx (T24.3)
    #[command(hide = true)]
    CCompiler,
    /// Print a program's optimized IR (or generated C), without building it, for comparison
    /// with what the compiler written in Lynx produces (T24.2)
    #[command(hide = true)]
    DumpIr {
        /// The entry `.lynx` file
        file: PathBuf,
        /// Lower in release mode (integer overflow wraps)
        #[arg(long)]
        release: bool,
        /// Print the C the C backend generates instead of the IR
        #[arg(long)]
        c: bool,
        /// Also write the generated C to this file, lowering the program only once
        #[arg(long, value_name = "FILE")]
        c_to: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Backend {
    /// Compile to C and run the native executable
    C,
    /// Compile with LLVM and run the native executable
    Llvm,
    /// Run the IR interpreter (the reference semantics)
    Interp,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BuildBackend {
    /// Generate C and compile it with the system's C compiler
    C,
    /// Compile with LLVM
    Llvm,
}

impl BuildBackend {
    fn driver(backend: Option<BuildBackend>, mode: Mode) -> lynx_driver::Backend {
        match backend {
            Some(BuildBackend::C) => lynx_driver::Backend::C,
            Some(BuildBackend::Llvm) => lynx_driver::Backend::Llvm,
            None => lynx_driver::Backend::default_for(mode),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum MessageFormat {
    Human,
    /// One JSON object per diagnostic, one per line, on standard output
    Json,
}

/// Compilers recurse deeply on nested code; give them more than the default stack.
const STACK_SIZE: usize = 64 * 1024 * 1024;

fn main() -> ExitCode {
    let cli = Cli::parse();
    COLOR.get_or_init(|| decide_color(cli.color));
    let Some(command) = cli.command else {
        return match cli.explain {
            Some(code) => explain(&code),
            None => {
                // Only options such as `--color` were given.
                let _ = <Cli as clap::CommandFactory>::command().print_help();
                ExitCode::from(1)
            }
        };
    };
    let worker = std::thread::Builder::new()
        .name("lynxc".to_string())
        .stack_size(STACK_SIZE)
        .spawn(move || run(command))
        .expect("the compiler thread starts");
    worker.join().unwrap_or_else(|_| {
        error!("internal compiler error (the compiler panicked); please report this bug");
        ExitCode::from(2)
    })
}

/// `lynxc --explain CODE`: the explanation, with the test annotations of its examples
/// turned into plain comments.
fn explain(code: &str) -> ExitCode {
    let Some(code) = lynx_diagnostics::codes::lookup_loose(code) else {
        error!("`{code}` is not a Lynx error code; codes look like E0103");
        return ExitCode::from(1);
    };
    let text = lynx_diagnostics::codes::explanation(code)
        .replace("//~ ERROR", "// error")
        .replace("//~ WARNING", "// warning");
    print!("{text}");
    ExitCode::SUCCESS
}

fn run(command: Command) -> ExitCode {
    match command {
        Command::Build {
            file,
            plan,
            output,
            release,
            backend,
            target,
            emit_c,
            emit_llvm,
            emit_obj,
            emit_generated,
            dump_ir,
            test,
            test_filter,
            build_script,
            source,
            dep_file,
            message_format,
        } => {
            let (entry, output, mode, packages) = match plan {
                Some(plan) => match lynx_driver::BuildPlan::load(&plan) {
                    Ok(plan) => (plan.entry, plan.output, plan.mode, plan.packages),
                    Err(message) => {
                        error!("{message}");
                        return ExitCode::from(1);
                    }
                },
                None => {
                    let file = file.expect("clap requires a file or a plan");
                    let output = output.unwrap_or_else(|| lynx_driver::default_output(&file));
                    (
                        file,
                        output,
                        if release { Mode::Release } else { Mode::Debug },
                        Packages::default(),
                    )
                }
            };
            let backend = BuildBackend::driver(backend, mode);
            if (target.is_some() || emit_obj.is_some()) && backend != lynx_driver::Backend::Llvm {
                error!("--target and --emit-obj need the LLVM backend (--backend llvm)");
                return ExitCode::from(1);
            }
            let target = Target {
                backend,
                triple: target,
            };
            if test {
                return build_tests(
                    &entry,
                    &packages,
                    &output,
                    mode,
                    &target,
                    message_format,
                    test_filter.as_deref(),
                );
            }
            if build_script || source.is_some() {
                let compiled = match source {
                    Some(source) => match std::fs::read(&source) {
                        Ok(text) => lynx_driver::front_end_from(&entry, text, &packages, mode),
                        Err(error) => {
                            error!("cannot read {}: {error}", source.display());
                            return ExitCode::from(1);
                        }
                    },
                    None => lynx_driver::build_script_front_end(&entry, mode),
                };
                if let Some(dep_file) = dep_file {
                    let files: String = compiled
                        .sources
                        .files()
                        .map(|(_, file)| file.name())
                        .filter(|name| Path::new(name).is_file())
                        .map(|name| format!("{name}\n"))
                        .collect();
                    if let Err(error) = std::fs::write(&dep_file, files) {
                        error!("cannot write {}: {error}", dep_file.display());
                        return ExitCode::from(1);
                    }
                }
                return build_compiled(compiled, &output, mode, &target, message_format);
            }
            build(
                &entry,
                &packages,
                &output,
                mode,
                &target,
                Emit {
                    c: emit_c.as_deref(),
                    llvm: emit_llvm.as_deref(),
                    obj: emit_obj.as_deref(),
                    generated: emit_generated.as_deref(),
                    ir: dump_ir,
                },
                message_format,
            )
        }
        Command::Run {
            file,
            plan,
            release,
            backend,
            message_format,
            args,
        } => {
            let (entry, packages, mode) = match input(file, plan) {
                Ok((entry, packages, plan_mode)) => {
                    let mode =
                        plan_mode.unwrap_or(if release { Mode::Release } else { Mode::Debug });
                    (entry, packages, mode)
                }
                Err(code) => return code,
            };
            run_program(&entry, &packages, mode, backend, message_format, &args)
        }
        Command::Lex { file } => lex(&file),
        Command::DumpCheck { file } => dump_check(&file),
        Command::CCompiler => match lynx_driver::find_c_compiler() {
            Ok(cc) => {
                println!("LYNX_CC={}", cc.program.to_string_lossy());
                let flavor = match cc.flavor {
                    lynx_driver::Flavor::Gnu => "gnu",
                    lynx_driver::Flavor::Msvc => "msvc",
                };
                println!("LYNX_CC_FLAVOR={flavor}");
                for (name, value) in &cc.envs {
                    println!("{}={}", name.to_string_lossy(), value.to_string_lossy());
                }
                ExitCode::SUCCESS
            }
            Err(message) => {
                error!("{message}");
                ExitCode::from(1)
            }
        },
        Command::DumpIr {
            file,
            release,
            c,
            c_to,
        } => {
            let mode = if release { Mode::Release } else { Mode::Debug };
            match lynx_driver::front_end(&file, mode) {
                Ok(compiled) => match compiled.program {
                    Some(program) => {
                        if let Some(to) = &c_to
                            && let Err(error) = std::fs::write(to, lynx_codegen_c::emit(&program))
                        {
                            error!("cannot write {}: {error}", to.display());
                            return ExitCode::from(1);
                        }
                        if c {
                            print!("{}", lynx_codegen_c::emit(&program));
                        } else {
                            print!("{}", lynx_ir::print_program(&program));
                        }
                        ExitCode::SUCCESS
                    }
                    None => {
                        error!("{} does not compile", file.display());
                        ExitCode::from(1)
                    }
                },
                Err(error) => {
                    error!("cannot read {}: {error}", file.display());
                    ExitCode::from(1)
                }
            }
        }
        Command::DumpSyntax { file } => match std::fs::read(&file) {
            Ok(bytes) => {
                print!(
                    "{}",
                    lynx_syntax::dump_syntax(&String::from_utf8_lossy(&bytes))
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("error: cannot read {}: {error}", file.display());
                ExitCode::from(1)
            }
        },
        Command::Reference { module, output } => reference(&module, output),
        Command::Fmt { paths, check } => fmt(paths, check),
        Command::Doc {
            stdlib: true,
            output,
            private,
            title,
            json,
            ..
        } => doc_stdlib(output, private, title, json),
        Command::Doc {
            file,
            plan,
            output,
            private,
            title,
            stdlib: false,
            ..
        } => match input(file, plan) {
            Ok((entry, packages, _)) => doc(&entry, &packages, output, private, title),
            Err(code) => code,
        },
        Command::Expand { file, plan } => match input(file, plan) {
            Ok((entry, packages, _)) => expand(&entry, &packages),
            Err(code) => code,
        },
        Command::Parse { file, dump_ast } => parse(&file, dump_ast),
        Command::ListTests { file, plan } => match input(file, plan) {
            Ok((entry, packages, _)) => list_tests(&entry, &packages),
            Err(code) => code,
        },
        Command::Check {
            file: Some(file),
            source: Some(source),
            message_format,
            ..
        } => match std::fs::read(&source) {
            Ok(text) => {
                let compiled =
                    lynx_driver::front_end_from(&file, text, &Packages::default(), Mode::Debug);
                report(&compiled.diagnostics, &compiled.sources, message_format);
                ExitCode::from(u8::from(compiled.program.is_none()))
            }
            Err(error) => {
                error!("cannot read {}: {error}", source.display());
                ExitCode::from(1)
            }
        },
        Command::Check {
            file,
            plan,
            source: _,
            message_format,
            dump_types,
        } => match input(file, plan) {
            Ok((entry, packages, _)) => check(&entry, &packages, message_format, dump_types),
            Err(code) => code,
        },
    }
}

/// The entry file and packages from a file argument or a build plan, and the plan's mode.
fn input(
    file: Option<PathBuf>,
    plan: Option<PathBuf>,
) -> Result<(PathBuf, Packages, Option<Mode>), ExitCode> {
    match plan {
        Some(plan) => match lynx_driver::BuildPlan::load(&plan) {
            Ok(plan) => Ok((plan.entry, plan.packages, Some(plan.mode))),
            Err(message) => {
                error!("{message}");
                Err(ExitCode::from(1))
            }
        },
        None => Ok((
            file.expect("clap requires a file or a plan"),
            Packages::default(),
            None,
        )),
    }
}

/// Reads a file into a new source map. On failure the error is already printed.
fn load(path: &Path, format: MessageFormat) -> Result<(SourceMap, FileId), ExitCode> {
    let bytes = std::fs::read(path).map_err(|error| {
        error!("cannot read {}: {error}", path.display());
        ExitCode::from(1)
    })?;
    let mut sources = SourceMap::new();
    match lynx_syntax::add_source(&mut sources, path.display().to_string(), bytes) {
        Ok(file) => Ok((sources, file)),
        Err(diagnostic) => {
            report(&[*diagnostic], &sources, format);
            Err(ExitCode::from(1))
        }
    }
}

/// `lynxc doc`: the HTML documentation of the program's own modules (not its packages or
/// the standard library). Documentation warnings are printed; syntax errors stop it.
fn doc(
    entry: &Path,
    packages: &Packages,
    output: Option<PathBuf>,
    private: bool,
    title: Option<String>,
) -> ExitCode {
    let entry = match std::path::absolute(entry) {
        Ok(entry) => entry,
        Err(error) => {
            error!("cannot find {}: {error}", entry.display());
            return ExitCode::from(1);
        }
    };
    let loaded = match lynx_driver::load_program(&entry, packages) {
        Ok(loaded) => loaded,
        Err(error) => {
            error!("cannot read {}: {error}", entry.display());
            return ExitCode::from(1);
        }
    };
    let sources = &loaded.sources;
    if loaded.parsed.has_errors() {
        report(&loaded.parsed.diagnostics, sources, MessageFormat::Human);
        error!("{} has errors, so it is not documented", entry.display());
        return ExitCode::from(1);
    }
    let module = &loaded.parsed.module;
    let checked = lynx_sema::check_module(
        module,
        lynx_sema::Options {
            require_main: false,
        },
    );
    let warnings: Vec<Diagnostic> = checked
        .diagnostics
        .iter()
        .filter(|d| d.code == Some(lynx_diagnostics::codes::E0151))
        .cloned()
        .collect();
    report(&warnings, sources, MessageFormat::Human);
    let root = entry.parent().unwrap_or(Path::new(".")).to_path_buf();
    let output = output.unwrap_or_else(|| root.join("build").join("doc"));
    let title = title.unwrap_or_else(|| {
        root.file_name().map_or("Lynx program".to_string(), |n| {
            n.to_string_lossy().into_owned()
        })
    });
    let options = lynx_doc::Options {
        title,
        private,
        version: env!("CARGO_PKG_VERSION").to_string(),
        library: false,
    };
    match lynx_doc::generate(module, sources, &root, &output, &options) {
        Ok(pages) => {
            println!("Wrote {} pages to {}", pages.len(), pages[0].display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            error!(
                "cannot write the documentation to {}: {error}",
                output.display()
            );
            ExitCode::from(1)
        }
    }
}

/// `lynxc doc --stdlib`: the standard library's reference, every `lynx:` module.
fn doc_stdlib(
    output: Option<PathBuf>,
    private: bool,
    title: Option<String>,
    json: bool,
) -> ExitCode {
    let dir = lynx_driver::stdlib_dir();
    let mut modules: Vec<String> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|e| {
                e.ok()?
                    .path()
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .filter(|stem| stem != "core")
            .collect(),
        Err(error) => {
            error!(
                "cannot read the standard library in {}: {error}",
                dir.display()
            );
            return ExitCode::from(1);
        }
    };
    modules.sort();
    // A program that imports every module, so all of them are loaded.
    let entry: String = modules
        .iter()
        .map(|m| format!("import \"lynx:{m}\";\n"))
        .collect();
    let loaded = lynx_driver::load_program_from(
        &dir.join("stdlib-reference.lynx"),
        entry.into_bytes(),
        &Packages::default(),
    );
    if loaded.parsed.has_errors() {
        report(
            &loaded.parsed.diagnostics,
            &loaded.sources,
            MessageFormat::Human,
        );
        return ExitCode::from(2);
    }
    let output = output.unwrap_or_else(|| PathBuf::from("build").join("stdlib-doc"));
    let options = lynx_doc::Options {
        title: title.unwrap_or_else(|| "Lynx standard library".to_string()),
        private,
        version: env!("CARGO_PKG_VERSION").to_string(),
        library: true,
    };
    let root = dir.clone();
    if json {
        let data = lynx_doc::data(&loaded.parsed.module, &loaded.sources, &root, &options);
        println!(
            "{}",
            serde_json::to_string_pretty(&data).expect("JSON is text")
        );
        return ExitCode::SUCCESS;
    }
    match lynx_doc::generate(
        &loaded.parsed.module,
        &loaded.sources,
        &root,
        &output,
        &options,
    ) {
        Ok(pages) => {
            println!("Wrote {} pages to {}", pages.len(), pages[0].display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            error!(
                "cannot write the documentation to {}: {error}",
                output.display()
            );
            ExitCode::from(1)
        }
    }
}

/// `lynxc fmt`: formats files in place, or lists the unformatted ones with `--check`.
fn reference(module: &Path, output: Option<PathBuf>) -> ExitCode {
    let given = module.to_string_lossy();
    let (path, name) = match given.strip_prefix("lynx:") {
        Some(library) => (
            lynx_driver::stdlib_dir().join(format!("{library}.lynx")),
            given.to_string(),
        ),
        None => (
            module.to_path_buf(),
            module
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ),
    };
    let (sources, file) = match load(&path, MessageFormat::Human) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let text = sources.file(file).text();
    let parsed = lynx_syntax::parse(file, text);
    if parsed.has_errors() {
        report(&parsed.diagnostics, &sources, MessageFormat::Human);
        return ExitCode::from(1);
    }
    let reference = lynx_syntax::reference(&parsed.module, file, text, &name);
    match output {
        None => {
            print!("{}", reference.text);
            ExitCode::SUCCESS
        }
        Some(output) => match std::fs::write(&output, reference.text) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                error!("cannot write {}: {error}", output.display());
                ExitCode::from(1)
            }
        },
    }
}

fn fmt(paths: Vec<PathBuf>, check: bool) -> ExitCode {
    if paths.len() == 1 && paths[0] == Path::new("-") {
        return fmt_stdin();
    }
    let paths = if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths
    };
    let mut files = Vec::new();
    for path in &paths {
        if path.is_dir() {
            lynx_files(path, &mut files);
        } else {
            files.push(path.clone());
        }
    }
    let mut failed = false;
    for path in &files {
        let (sources, file) = match load(path, MessageFormat::Human) {
            Ok(loaded) => loaded,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        let text = sources.file(file).text();
        match lynx_syntax::format(file, text) {
            Ok(formatted) if formatted == text => {}
            Ok(_) if check => {
                println!("{}", path.display());
                failed = true;
            }
            Ok(formatted) => {
                if let Err(error) = std::fs::write(path, formatted) {
                    error!("cannot write {}: {error}", path.display());
                    failed = true;
                }
            }
            Err(lynx_syntax::FormatError::Syntax(diagnostics)) => {
                report(&diagnostics, &sources, MessageFormat::Human);
                error!("{} has errors, so it is not formatted", path.display());
                failed = true;
            }
            Err(lynx_syntax::FormatError::Unsafe(why)) => {
                error!(
                    "{} is not formatted: {why} (this is a formatter bug; please report it)",
                    path.display()
                );
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// `lynxc fmt -`: standard input to standard output, for editors.
fn fmt_stdin() -> ExitCode {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    if let Err(error) = std::io::stdin().read_to_end(&mut bytes) {
        error!("cannot read standard input: {error}");
        return ExitCode::from(1);
    }
    let mut sources = SourceMap::new();
    let file = match lynx_syntax::add_source(&mut sources, "<stdin>", bytes) {
        Ok(file) => file,
        Err(diagnostic) => {
            report(&[*diagnostic], &sources, MessageFormat::Human);
            return ExitCode::from(1);
        }
    };
    match lynx_syntax::format(file, sources.file(file).text()) {
        Ok(formatted) => {
            print!("{formatted}");
            ExitCode::SUCCESS
        }
        Err(lynx_syntax::FormatError::Syntax(diagnostics)) => {
            report(&diagnostics, &sources, MessageFormat::Human);
            ExitCode::from(1)
        }
        Err(lynx_syntax::FormatError::Unsafe(why)) => {
            error!("not formatted: {why} (this is a formatter bug; please report it)");
            ExitCode::from(1)
        }
    }
}

/// The `.lynx` files under `dir`, skipping hidden directories and build output.
fn lynx_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        error!("cannot read directory {}", dir.display());
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            if !name.starts_with('.') && name != "target" && name != "build" {
                lynx_files(&path, out);
            }
        } else if name.ends_with(".lynx") && !name.ends_with(lynx_syntax::REFERENCE_SUFFIX) {
            out.push(path);
        }
    }
}

fn lex(path: &Path) -> ExitCode {
    let (sources, file) = match load(path, MessageFormat::Human) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let lexed = lynx_syntax::lex(file, sources.file(file).text());
    print!("{}", lynx_syntax::dump_tokens(&lexed, &sources));
    report(&lexed.diagnostics, &sources, MessageFormat::Human);
    exit_code(&lexed.diagnostics)
}

fn parse(path: &Path, dump_ast: bool) -> ExitCode {
    let (sources, file) = match load(path, MessageFormat::Human) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let parsed = lynx_syntax::parse(file, sources.file(file).text());
    if dump_ast {
        print!(
            "{}",
            lynx_syntax::print_module(&parsed.module, lynx_syntax::PrintMode::Parenthesized)
        );
    }
    report(&parsed.diagnostics, &sources, MessageFormat::Human);
    exit_code(&parsed.diagnostics)
}

/// `lynxc expand`: everything annotation processors generated, also when the program does
/// not compile with it.
fn expand(path: &Path, packages: &Packages) -> ExitCode {
    let loaded = match lynx_driver::load_program(path, packages) {
        Ok(loaded) => loaded,
        Err(error) => {
            error!("cannot read {}: {error}", path.display());
            return ExitCode::from(1);
        }
    };
    let texts: Vec<String> = loaded.generated().into_iter().map(|g| g.text).collect();
    print!("{}", texts.join("\n"));
    let mut diagnostics = loaded.parsed.diagnostics;
    diagnostics.extend(loaded.unresolved);
    report(&diagnostics, &loaded.sources, MessageFormat::Human);
    exit_code(&diagnostics)
}

/// `lynxc build --emit-generated`: each generated unit as a file in `dir`.
fn write_generated(generated: &[lynx_driver::GeneratedSource], dir: &Path) -> Result<(), ExitCode> {
    let failed = |path: &Path, error: std::io::Error| {
        error!("cannot write {}: {error}", path.display());
        ExitCode::from(1)
    };
    std::fs::create_dir_all(dir).map_err(|error| failed(dir, error))?;
    for unit in generated {
        let path = dir.join(&unit.file_name);
        std::fs::write(&path, &unit.text).map_err(|error| failed(&path, error))?;
    }
    Ok(())
}

/// The front end, with diagnostics printed. `None` when the program has errors.
fn compile(
    path: &Path,
    packages: &Packages,
    mode: Mode,
    generated: Option<&Path>,
    format: MessageFormat,
) -> Result<(Program, SourceMap), ExitCode> {
    let compiled = match lynx_driver::front_end_with(path, mode, packages) {
        Ok(compiled) => compiled,
        Err(error) => {
            error!("cannot read {}: {error}", path.display());
            return Err(ExitCode::from(1));
        }
    };
    report(&compiled.diagnostics, &compiled.sources, format);
    // Also when the program has errors: they may be in the generated code.
    if let Some(dir) = generated {
        write_generated(&compiled.generated, dir)?;
    }
    match compiled.program {
        Some(program) => Ok((program, compiled.sources)),
        None => Err(ExitCode::from(1)),
    }
}

/// The backend and target to build with.
struct Target {
    backend: lynx_driver::Backend,
    triple: Option<String>,
}

/// What `build` writes besides the executable.
struct Emit<'a> {
    c: Option<&'a Path>,
    llvm: Option<&'a Path>,
    obj: Option<&'a Path>,
    generated: Option<&'a Path>,
    ir: bool,
}

fn build(
    entry: &Path,
    packages: &Packages,
    output: &Path,
    mode: Mode,
    target: &Target,
    emit: Emit,
    format: MessageFormat,
) -> ExitCode {
    let (program, sources) = match compile(entry, packages, mode, emit.generated, format) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    if emit.ir {
        print!("{}", lynx_ir::print_program(&program));
    }
    if let Some(path) = emit.c {
        if let Err(error) = std::fs::write(path, lynx_codegen_c::emit(&program)) {
            error!("cannot write {}: {error}", path.display());
            return ExitCode::from(1);
        }
    }
    let options = BuildOptions {
        mode,
        backend: target.backend,
        target: target.triple.clone(),
        sources: Some(&sources),
    };
    if let Some(path) = emit.llvm {
        if let Err(code) = write_llvm_ir(&program, &options, path) {
            return code;
        }
    }
    if let Some(path) = emit.obj {
        return match write_object(&program, &options, path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => code,
        };
    }
    native_build(&program, &options, output)
}

#[cfg(feature = "llvm")]
fn write_object(program: &Program, options: &BuildOptions, path: &Path) -> Result<(), ExitCode> {
    let object = lynx_driver::llvm_object(program, options).map_err(|error| {
        error!("{error}");
        ExitCode::from(if matches!(error, BuildError::LlvmFailed(_)) {
            2
        } else {
            1
        })
    })?;
    std::fs::write(path, object).map_err(|error| {
        error!("cannot write {}: {error}", path.display());
        ExitCode::from(1)
    })
}

#[cfg(not(feature = "llvm"))]
fn write_object(_: &Program, _: &BuildOptions, _: &Path) -> Result<(), ExitCode> {
    error!("this lynxc was built without the LLVM backend");
    Err(ExitCode::from(1))
}

#[cfg(feature = "llvm")]
fn write_llvm_ir(program: &Program, options: &BuildOptions, path: &Path) -> Result<(), ExitCode> {
    let ir = lynx_driver::llvm_ir(program, options).map_err(|error| {
        error!("{error}");
        ExitCode::from(1)
    })?;
    std::fs::write(path, ir).map_err(|error| {
        error!("cannot write {}: {error}", path.display());
        ExitCode::from(1)
    })
}

#[cfg(not(feature = "llvm"))]
fn write_llvm_ir(_: &Program, _: &BuildOptions, _: &Path) -> Result<(), ExitCode> {
    error!("this lynxc was built without the LLVM backend");
    Err(ExitCode::from(1))
}

/// `lynxc build --test`: an executable that runs the program's tests and exits with 1
/// when one fails (docs/TASKS.md T17.8).
fn build_tests(
    entry: &Path,
    packages: &Packages,
    output: &Path,
    mode: Mode,
    target: &Target,
    format: MessageFormat,
    filter: Option<&str>,
) -> ExitCode {
    let Some(mut tests) = find_tests(entry, packages) else {
        return ExitCode::from(1);
    };
    if let Some(filter) = filter {
        lynx_driver::filter_tests(&mut tests, filter);
    }
    let compiled = lynx_driver::test_front_end(entry, &tests, mode, packages);
    build_compiled(compiled, output, mode, target, format)
}

/// Builds a generated program: a test runner or a build file's.
fn build_compiled(
    compiled: lynx_driver::Compiled,
    output: &Path,
    mode: Mode,
    target: &Target,
    format: MessageFormat,
) -> ExitCode {
    report(&compiled.diagnostics, &compiled.sources, format);
    let options = BuildOptions {
        mode,
        backend: target.backend,
        target: target.triple.clone(),
        sources: Some(&compiled.sources),
    };
    match &compiled.program {
        Some(program) => native_build(program, &options, output),
        None => ExitCode::from(1),
    }
}

fn native_build(program: &Program, options: &BuildOptions, output: &Path) -> ExitCode {
    match lynx_driver::build_with(program, options, output) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error @ (BuildError::CCompilerFailed { .. } | BuildError::LlvmFailed(_))) => {
            error!("internal compiler error: {error}");
            ExitCode::from(2)
        }
        Err(error) => {
            error!("{error}");
            ExitCode::from(1)
        }
    }
}

fn run_program(
    path: &Path,
    packages: &Packages,
    mode: Mode,
    backend: Option<Backend>,
    format: MessageFormat,
    args: &[String],
) -> ExitCode {
    let (program, sources) = match compile(path, packages, mode, None, format) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    let backend = backend.unwrap_or(match lynx_driver::Backend::default_for(mode) {
        lynx_driver::Backend::C => Backend::C,
        lynx_driver::Backend::Llvm => Backend::Llvm,
    });
    match backend {
        Backend::Interp => {
            // The interpreter has the standard library's runtime functions, but not others.
            if program
                .functions
                .iter()
                .any(|f| f.native && !lynx_ir::natives::supported(&f.symbol))
            {
                error!("the interpreter cannot call `native` functions; use `--backend c`");
                return ExitCode::from(1);
            }
            let stdout = std::io::stdout();
            let code =
                lynx_ir::interp::run(&program, args, &mut stdout.lock(), &mut std::io::stderr());
            exit_code_of(code)
        }
        Backend::C | Backend::Llvm => {
            let options = BuildOptions {
                mode,
                backend: if backend == Backend::C {
                    lynx_driver::Backend::C
                } else {
                    lynx_driver::Backend::Llvm
                },
                target: None,
                sources: Some(&sources),
            };
            let dir = match lynx_driver::TempDir::new("run") {
                Ok(dir) => dir,
                Err(error) => {
                    error!("cannot create a temporary directory: {error}");
                    return ExitCode::from(1);
                }
            };
            let executable = dir
                .path()
                .join(format!("program{}", std::env::consts::EXE_SUFFIX));
            let built = native_build(&program, &options, &executable);
            if built != ExitCode::SUCCESS {
                return built;
            }
            match std::process::Command::new(&executable).args(args).status() {
                Ok(status) => exit_code_of(status.code().unwrap_or(1)),
                Err(error) => {
                    error!("cannot run the program: {error}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

/// A program's exit status as this process's exit code (0 to 255).
fn exit_code_of(code: i32) -> ExitCode {
    ExitCode::from(code as u8)
}

fn check(path: &Path, packages: &Packages, format: MessageFormat, dump_types: bool) -> ExitCode {
    let lynx_driver::Loaded {
        sources,
        parsed,
        unresolved,
        ..
    } = match lynx_driver::load_program(path, packages) {
        Ok(loaded) => loaded,
        Err(error) => {
            error!("cannot read {}: {error}", path.display());
            return ExitCode::from(1);
        }
    };
    if parsed.has_errors() {
        // Type checking a broken syntax tree would only add follow-on errors.
        let mut diagnostics = parsed.diagnostics;
        diagnostics.extend(unresolved);
        report(&diagnostics, &sources, format);
        return ExitCode::from(1);
    }
    let checked =
        lynx_sema::check_module(&parsed.module, lynx_sema::Options { require_main: true });
    if dump_types {
        print!(
            "{}",
            lynx_sema::dump_types(&parsed.module, &checked, &sources)
        );
    }
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(unresolved);
    diagnostics.extend(checked.diagnostics);
    report(&diagnostics, &sources, format);
    exit_code(&diagnostics)
}

/// `lynxc dump-check`: like `check`, with every diagnostic on canonical lines
/// (`severity code file:start-end "message"`, then its labels, notes, and help, indented),
/// then `types`, then `--dump-types`. Files are named relative to the entry's directory.
fn dump_check(path: &Path) -> ExitCode {
    let lynx_driver::Loaded {
        sources,
        parsed,
        unresolved,
        ..
    } = match lynx_driver::load_program(path, &Packages::default()) {
        Ok(loaded) => loaded,
        Err(error) => {
            error!("cannot read {}: {error}", path.display());
            return ExitCode::from(1);
        }
    };
    let base = path
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let name = |span: lynx_diagnostics::Span| {
        let name = sources.file(span.file).name().replace('\\', "/");
        let short = name
            .strip_prefix(&format!("{base}/"))
            .map(str::to_string)
            .unwrap_or(name);
        format!("{short}:{}-{}", span.start, span.end)
    };
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(unresolved);
    let checked = (!diagnostics
        .iter()
        .any(lynx_diagnostics::Diagnostic::is_error))
    .then(|| lynx_sema::check_module(&parsed.module, lynx_sema::Options { require_main: true }));
    if let Some(checked) = &checked {
        diagnostics.extend(checked.diagnostics.iter().cloned());
    }
    let quote = lynx_syntax::quote;
    for d in &diagnostics {
        let severity = match d.severity {
            lynx_diagnostics::Severity::Error => "error",
            lynx_diagnostics::Severity::Warning => "warning",
            lynx_diagnostics::Severity::Note => "note",
        };
        let at = d.primary_span().map_or("-".to_string(), name);
        println!(
            "{severity} {} {at} {}",
            d.code.map_or("-", |c| c.code),
            quote(&d.message)
        );
        for label in &d.labels {
            let kind = if label.primary {
                "primary"
            } else {
                "secondary"
            };
            println!(
                "  label {kind} {} {}",
                name(label.span),
                quote(&label.message)
            );
        }
        for note in &d.notes {
            println!("  note {}", quote(note));
        }
        for help in &d.help {
            println!("  help {}", quote(help));
        }
    }
    println!("types");
    if let Some(checked) = &checked {
        print!(
            "{}",
            lynx_sema::dump_types(&parsed.module, checked, &sources)
        );
    }
    ExitCode::SUCCESS
}

/// The `@Test` functions and methods of a program (docs/TASKS.md T15.6), one JSON object
/// on standard output: `{"version":1,"tests":[{"name":..., "owner":..., "file":..., "line":...}]}`.
/// Files are relative to the entry file's directory. Diagnostics go to standard error.
fn list_tests(path: &Path, packages: &Packages) -> ExitCode {
    let Some(tests) = find_tests(path, packages) else {
        return ExitCode::from(1);
    };
    let tests: Vec<serde_json::Value> = tests
        .iter()
        .map(|test| {
            serde_json::json!({
                "name": test.name,
                "owner": test.owner,
                "file": test.file,
                "line": test.line,
            })
        })
        .collect();
    println!("{}", serde_json::json!({ "version": 1, "tests": tests }));
    ExitCode::SUCCESS
}

/// The program's tests, with diagnostics printed; `None` when it does not check.
fn find_tests(path: &Path, packages: &Packages) -> Option<Vec<lynx_driver::TestInfo>> {
    match lynx_driver::find_tests(path, packages) {
        Ok((sources, diagnostics, tests)) => {
            report(&diagnostics, &sources, MessageFormat::Human);
            tests
        }
        Err(error) => {
            error!("cannot read {}: {error}", path.display());
            None
        }
    }
}

fn exit_code(diagnostics: &[Diagnostic]) -> ExitCode {
    if diagnostics.iter().any(Diagnostic::is_error) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn report(diagnostics: &[Diagnostic], sources: &SourceMap, format: MessageFormat) {
    match format {
        MessageFormat::Human => {
            use std::io::Write as _;
            let mut out = stderr();
            for diagnostic in diagnostics {
                let _ = write!(out, "{}", render_human(diagnostic, sources, color()));
            }
        }
        MessageFormat::Json => {
            for diagnostic in diagnostics {
                println!("{}", render_json(diagnostic, sources));
            }
        }
    }
}
