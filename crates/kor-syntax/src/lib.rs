#![forbid(unsafe_code)]

//! Lossless concrete syntax tree and generated typed AST facade.

pub mod ast;

pub use ast::{KorLanguage, SyntaxKind};
pub use rowan::ast::AstNode;
pub use rowan::{
    Checkpoint, GreenNodeBuilder, GreenToken, NodeOrToken, SyntaxElement, SyntaxNode,
    SyntaxNodeChildren, SyntaxToken,
};

pub type KorNode = SyntaxNode<KorLanguage>;
pub type KorToken = SyntaxToken<KorLanguage>;
