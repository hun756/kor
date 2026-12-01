#![forbid(unsafe_code)]

//! Command-line support library, including the Q5 KIR lowering bridge.

pub mod lower;
pub mod workspace;

pub use lower::{LowerError, lower_to_kir};
