#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod bootstrap;
mod codegen;
mod conformance;
mod layers;
mod seed;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let result = match arguments.first().map(String::as_str) {
        Some("codegen") => codegen::run(&arguments[1..]),
        Some("check-layers") => layers::run(),
        Some("conformance") => conformance::run(&arguments[1..]),
        Some("bootstrap") => bootstrap::bootstrap(&workspace_root()).map(|_| ()),
        Some("promote-seed") => {
            let from_genesis = arguments
                .iter()
                .any(|argument| argument == "--from-genesis");
            bootstrap::promote_seed(&workspace_root(), from_genesis)
        }
        Some("fmt-kor1") => {
            let check = arguments.iter().any(|argument| argument == "--check");
            bootstrap::fmt_kor1(&workspace_root(), check)
        }
        _ => {
            eprintln!(
                "usage: cargo xtask <codegen [--check]|check-layers|conformance [--stage1 [--report] [--positive-only] [--jobs N]]|bootstrap|promote-seed [--from-genesis]|fmt-kor1 [--check]>"
            );
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}
