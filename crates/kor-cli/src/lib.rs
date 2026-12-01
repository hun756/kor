#![forbid(unsafe_code)]

//! Command-line support library, including the Q5 KIR lowering bridge.

pub mod lower;
pub mod workspace;

pub use lower::{LowerError, WorkspaceModule, lower_to_kir, lower_workspace_to_kir};
