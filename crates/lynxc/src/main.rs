//! `lynxc`, the Lynx compiler command-line tool.
//!
//! Exit codes (Architecture §2.2): 0 success, 1 errors in the program, 2 internal error.
//! More subcommands (`build`, `run`, ...) arrive with their phases in docs/TASKS.md.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use lynx_diagnostics::{Diagnostic, FileId, SourceMap, render_human, render_json};

#[derive(Parser)]
#[command(
    name = "lynxc",
    version,
    about = "The Lynx compiler",
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a program for errors without building it
    Check {
        /// The `.lynx` file to check
        file: PathBuf,
        /// How to print diagnostics
        #[arg(long, value_enum, default_value_t = MessageFormat::Human)]
        message_format: MessageFormat,
        /// Print the type of every expression (for debugging the type checker)
        #[arg(long)]
        dump_types: bool,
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
    let worker = std::thread::Builder::new()
        .name("lynxc".to_string())
        .stack_size(STACK_SIZE)
        .spawn(move || run(cli.command))
        .expect("the compiler thread starts");
    worker.join().unwrap_or_else(|_| {
        eprintln!("error: internal compiler error (the compiler panicked); please report this bug");
        ExitCode::from(2)
    })
}

fn run(command: Command) -> ExitCode {
    match command {
        Command::Lex { file } => lex(&file),
        Command::Parse { file, dump_ast } => parse(&file, dump_ast),
        Command::Check {
            file,
            message_format,
            dump_types,
        } => check(&file, message_format, dump_types),
    }
}

/// Reads a file into a new source map. On failure the error is already printed.
fn load(path: &Path, format: MessageFormat) -> Result<(SourceMap, FileId), ExitCode> {
    let bytes = std::fs::read(path).map_err(|error| {
        eprintln!("error: cannot read {}: {error}", path.display());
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

fn check(path: &Path, format: MessageFormat, dump_types: bool) -> ExitCode {
    let (sources, file) = match load(path, format) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let parsed = lynx_syntax::parse(file, sources.file(file).text());
    if parsed.has_errors() {
        // Type checking a broken syntax tree would only add follow-on errors.
        report(&parsed.diagnostics, &sources, format);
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
    diagnostics.extend(checked.diagnostics);
    report(&diagnostics, &sources, format);
    exit_code(&diagnostics)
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
            let color = std::io::stderr().is_terminal();
            for diagnostic in diagnostics {
                eprint!("{}", render_human(diagnostic, sources, color));
            }
        }
        MessageFormat::Json => {
            for diagnostic in diagnostics {
                println!("{}", render_json(diagnostic, sources));
            }
        }
    }
}
