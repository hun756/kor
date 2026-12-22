//! Module-level `static mut` validation and the alpha.1 `@thread_local`
//! contract (RFC-0007, `E0621 InvalidThreadLocal`).
//!
//! Alpha.1 licenses `@thread_local` only on scalar `static mut` items whose
//! initializer is omitted or the zero literal, with at most [`TLS_MAX_SLOTS`]
//! slots per module. Statics themselves are registered as mutable globals so
//! function bodies may read and write them.

use kor_base::TextSpan;
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, HirStaticDecl};

use crate::Checker;
use crate::ty::Ty;

/// Alpha.1 per-module cap on `@thread_local` declarations.
pub(crate) const TLS_MAX_SLOTS: usize = 32;

impl Checker<'_> {
    /// Validates every module-level `static mut` declaration, records its type
    /// for name resolution, and enforces the `@thread_local` restrictions.
    pub(crate) fn check_statics(&mut self) {
        let invalid_targets = self.hir.thread_local_invalid_targets.clone();
        for span in invalid_targets {
            self.error(
                DiagCode::InvalidThreadLocal,
                span,
                "@thread_local is only allowed on a module-level `static mut` declaration",
            );
        }
        let statics = self
            .hir
            .statics
            .iter()
            .map(|(_, decl)| decl.clone())
            .collect::<Vec<_>>();
        let mut thread_local_slots = 0usize;
        for decl in &statics {
            let declared = decl
                .ty
                .as_ref()
                .map(|summary| self.ty_from_summary(Some(summary)));
            let ty = declared.clone().unwrap_or(Ty::Error);
            if decl.thread_local_count > 0 {
                self.check_thread_local(decl, declared.as_ref(), &mut thread_local_slots);
            }
            self.static_globals.insert(decl.name, ty);
        }
    }

    fn check_thread_local(
        &mut self,
        decl: &HirStaticDecl,
        declared: Option<&Ty>,
        slots: &mut usize,
    ) {
        if decl.thread_local_count > 1 {
            self.error(
                DiagCode::InvalidThreadLocal,
                attr_span(decl),
                "duplicate `@thread_local` attribute",
            );
        }
        if decl.thread_local_args {
            self.error(
                DiagCode::InvalidThreadLocal,
                attr_span(decl),
                "`@thread_local` does not accept arguments",
            );
        }
        let scalar = declared.is_some_and(is_scalar_thread_local_ty);
        if !scalar {
            self.error(
                DiagCode::InvalidThreadLocal,
                decl.ty_span.unwrap_or(decl.span),
                "`@thread_local` requires a scalar `bool`, integer, or float type",
            );
        }
        if let Some(init) = decl.init
            && !is_zero_literal(self, init)
        {
            self.error(
                DiagCode::InvalidThreadLocal,
                decl.init_span.unwrap_or(decl.span),
                "`@thread_local` initializer must be omitted or the zero literal",
            );
        }
        *slots += 1;
        if *slots > TLS_MAX_SLOTS {
            self.error(
                DiagCode::InvalidThreadLocal,
                attr_span(decl),
                format!("at most {TLS_MAX_SLOTS} `@thread_local` slots are allowed per module"),
            );
        }
    }
}

fn attr_span(decl: &HirStaticDecl) -> TextSpan {
    decl.thread_local_span.unwrap_or(decl.span)
}

fn is_scalar_thread_local_ty(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::Isize
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::I128
            | Ty::U128
            | Ty::Usize
            | Ty::F32
            | Ty::F64
    )
}

fn is_zero_literal(checker: &Checker<'_>, init: HirExprId) -> bool {
    match checker.hir.exprs.get(init).map(|expr| &expr.kind) {
        Some(HirExprKind::IntLit(0)) => true,
        Some(HirExprKind::BoolLit(false)) => true,
        Some(HirExprKind::FloatLit(value)) => *value == 0.0,
        _ => false,
    }
}
