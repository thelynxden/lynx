//! `lynxc`, the Lynx compiler command-line tool.
//!
//! Exit codes (Architecture §2.2): 0 success, 1 errors in the program, 2 internal error.
//! More subcommands (`build`, `run`, `check`, ...) arrive with their phases in docs/TASKS.md.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use lynx_diagnostics::{Diagnostic, SourceMap, render_human};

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
    /// Print the tokens of a source file (for debugging the lexer)
    Lex {
        /// The `.lynx` file to read
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Lex { file } => lex(file),
    }
}

fn lex(path: PathBuf) -> ExitCode {
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("error: cannot read {}: {error}", path.display());
            return ExitCode::from(1);
        }
    };
    let mut sources = SourceMap::new();
    let file = match lynx_syntax::add_source(&mut sources, path.display().to_string(), bytes) {
        Ok(file) => file,
        Err(diagnostic) => {
            report(&[*diagnostic], &sources);
            return ExitCode::from(1);
        }
    };
    let lexed = lynx_syntax::lex(file, sources.file(file).text());
    print!("{}", lynx_syntax::dump_tokens(&lexed, &sources));
    report(&lexed.diagnostics, &sources);
    if lexed.has_errors() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn report(diagnostics: &[Diagnostic], sources: &SourceMap) {
    let color = std::io::stderr().is_terminal();
    for diagnostic in diagnostics {
        eprint!("{}", render_human(diagnostic, sources, color));
    }
}
