//! `lynx-lsp`, the Lynx language server, on standard input and output.

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("lynx-lsp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let (connection, threads) = lsp_server::Connection::stdio();
    let result = lynx_lsp::run(&connection);
    drop(connection);
    let joined = threads.join();
    match result.and(joined.map_err(Into::into)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lynx-lsp: {error}");
            ExitCode::FAILURE
        }
    }
}
