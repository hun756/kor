#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Item-tree, `.kri` interface summaries, and arena-backed HIR.
//!
//! The crate is split by responsibility: [`item`] holds the early-cut barrier
//! summaries, [`hir`] holds the arena-backed nodes, [`cst_lower`] performs the
//! lossless CST-to-HIR lowering, and [`hash`] computes the deterministic
//! barrier hashes.

mod cst_lower;
mod hash;
mod hir;
mod item;

#[cfg(test)]
mod tests;

pub use cst_lower::{kri_from_item_tree, lower_cst_to_hir};
pub use hir::*;
pub use item::*;
