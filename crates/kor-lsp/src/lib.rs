#![forbid(unsafe_code)]

//! Single-threaded, sans-IO language server frontend for KOR.

pub mod features;
pub mod position;
pub mod server;
pub mod state;
pub mod transport;
pub mod uri;

use std::io;

pub use transport::{read_message, write_message};

/// Runs the LSP server over stdin/stdout.
pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    transport::run_server(stdin.lock(), stdout.lock())
}
