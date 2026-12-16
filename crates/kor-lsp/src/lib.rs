#![forbid(unsafe_code)]

//! Single-threaded, sans-IO language server frontend for KOR.

pub mod features;
pub mod position;
pub mod server;
pub mod snapshot;
pub mod state;
pub mod transport;
pub mod uri;

use std::io;
use std::path::PathBuf;

pub use transport::{read_message, write_message};

/// Runs the LSP server over stdin/stdout.
pub fn run_stdio() -> io::Result<()> {
    run_stdio_with_worker(None)
}

/// Runs the LSP server, optionally backed by `kor1 lsp-snapshot`.
pub fn run_stdio_with_worker(worker: Option<PathBuf>) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    transport::run_server_with_worker(stdin.lock(), stdout.lock(), worker)
}
