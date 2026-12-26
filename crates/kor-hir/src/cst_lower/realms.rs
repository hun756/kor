//! RFC-0017 Phase 1 realm declaration and function ceiling lowering.
//!
//! Realm syntax reuses `TypeAliasDecl` and `ConstraintExpr` CST envelopes so
//! the generated grammar stays untouched; this module reads their tokens and
//! builds a structured [`RealmExpr`] for sema to resolve into a bitmask.

use std::collections::BTreeSet;

use kor_base::Interner;
use kor_syntax::{AstNode, NodeOrToken, SyntaxKind, ast};

use crate::item::{RealmDeclItem, RealmExpr};

use super::{intern_name, span_of, visibility_of};

fn direct_idents(node: &kor_syntax::KorNode) -> Vec<kor_syntax::KorToken> {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == SyntaxKind::Ident)
        .collect()
}

/// True when a `TypeAliasDecl` envelope actually holds `[vis] realm NAME = ...`.
pub(super) fn is_realm_decl(decl: &ast::TypeAliasDecl) -> bool {
    direct_idents(decl.syntax())
        .first()
        .is_some_and(|token| token.text() == "realm")
}

pub(super) fn lower_realm_decl(decl: &ast::TypeAliasDecl, interner: &Interner) -> RealmDeclItem {
    let idents = direct_idents(decl.syntax());
    let name = intern_name(interner, idents.get(1).cloned());
    let expr = decl
        .syntax()
        .children()
        .find(|node| node.kind() == SyntaxKind::ConstraintExpr)
        .map(|node| lower_realm_expr(&node, interner))
        .unwrap_or(RealmExpr::Allow(BTreeSet::new()));
    RealmDeclItem {
        name,
        visibility: visibility_of(decl.visibility()),
        expr,
        span: span_of(decl.syntax()),
    }
}

/// Reads the optional `realm NAME` ceiling attached to a `FuncDecl`.
pub(super) fn realm_ceiling(func: &ast::FuncDecl, interner: &Interner) -> Option<kor_base::SymId> {
    let ceiling = func.syntax().children().find(|node| {
        node.kind() == SyntaxKind::ConstraintExpr
            && direct_idents(node)
                .first()
                .is_some_and(|token| token.text() == "realm")
    })?;
    let idents = direct_idents(&ceiling);
    (idents.len() >= 2).then(|| interner.intern(idents[1].text()))
}

/// Reads the optional `held { realm NAME }` lease ceiling attached to a
/// `FuncDecl`, from its `ConstraintExpr` envelope.
pub(super) fn held_realm(func: &ast::FuncDecl, interner: &Interner) -> Option<kor_base::SymId> {
    let clause = func.syntax().children().find(|node| {
        node.kind() == SyntaxKind::ConstraintExpr
            && direct_idents(node)
                .first()
                .is_some_and(|token| token.text() == "held")
    })?;
    let idents = direct_idents(&clause);
    (idents.len() >= 3 && idents[1].text() == "realm").then(|| interner.intern(idents[2].text()))
}

fn lower_realm_expr(node: &kor_syntax::KorNode, interner: &Interner) -> RealmExpr {
    let elements = node
        .children_with_tokens()
        .filter(|element| !element.kind().is_trivia())
        .collect::<Vec<_>>();
    let children = elements
        .iter()
        .filter_map(|element| element.as_node())
        .collect::<Vec<_>>();
    let first_token = elements.iter().find_map(|element| match element {
        NodeOrToken::Token(token) => Some(token.kind()),
        NodeOrToken::Node(_) => None,
    });
    let is_allow_literal = elements.iter().any(|element| {
        matches!(element, NodeOrToken::Token(token) if token.kind() == SyntaxKind::Ident && token.text() == "allow")
    });
    match first_token {
        Some(SyntaxKind::Tilde) => children
            .first()
            .map(|child| RealmExpr::Complement(Box::new(lower_realm_expr(child, interner))))
            .unwrap_or(RealmExpr::Allow(BTreeSet::new())),
        Some(SyntaxKind::LParen) => children
            .first()
            .map(|child| lower_realm_expr(child, interner))
            .unwrap_or(RealmExpr::Allow(BTreeSet::new())),
        Some(SyntaxKind::LBrace) => lower_realm_set(node, interner),
        Some(SyntaxKind::Ident) if is_allow_literal => lower_realm_set(node, interner),
        Some(SyntaxKind::Ident) if children.is_empty() => {
            let name = elements.iter().find_map(|element| match element {
                NodeOrToken::Token(token) if token.kind() == SyntaxKind::Ident => {
                    Some(interner.intern(token.text()))
                }
                _ => None,
            });
            name.map(RealmExpr::Ref)
                .unwrap_or(RealmExpr::Allow(BTreeSet::new()))
        }
        _ => {
            let operator = elements.iter().find_map(|element| match element {
                NodeOrToken::Token(token)
                    if matches!(token.kind(), SyntaxKind::Amp | SyntaxKind::Pipe) =>
                {
                    Some(token.kind())
                }
                _ => None,
            });
            match (operator, children.as_slice()) {
                (Some(SyntaxKind::Amp), [first, rest @ ..]) if !rest.is_empty() => {
                    let mut acc = lower_realm_expr(first, interner);
                    for child in rest {
                        acc = RealmExpr::Intersect(
                            Box::new(acc),
                            Box::new(lower_realm_expr(child, interner)),
                        );
                    }
                    acc
                }
                (Some(SyntaxKind::Pipe), [first, rest @ ..]) if !rest.is_empty() => {
                    let mut acc = lower_realm_expr(first, interner);
                    for child in rest {
                        acc = RealmExpr::Union(
                            Box::new(acc),
                            Box::new(lower_realm_expr(child, interner)),
                        );
                    }
                    acc
                }
                (None, [child]) => lower_realm_expr(child, interner),
                _ => RealmExpr::Allow(BTreeSet::new()),
            }
        }
    }
}

fn lower_realm_set(node: &kor_syntax::KorNode, interner: &Interner) -> RealmExpr {
    let mut effects = BTreeSet::new();
    if let Some(expr) = ast::ConstraintExpr::cast(node.clone()) {
        for atom in expr.constraint_atoms() {
            if let Some(name) = atom.qual_ident() {
                effects.insert(interner.intern(name.syntax().text().to_string().trim()));
            }
        }
    }
    RealmExpr::Allow(effects)
}
