//! Call checking: effect rows, error handling, and inout exclusivity.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, PROFILE_GPU, ParamMode};

use crate::Checker;
use crate::ownership::LocalInfo;
use crate::ty::Ty;

impl Checker<'_> {
    pub(crate) fn check_call(
        &mut self,
        callee: SymId,
        args: &[HirExprId],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if self.resolve(callee) == "consume" {
            if args.len() != 1 {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "consume expects exactly one move argument",
                );
                return Ty::Void;
            }
            let arg = args[0];
            let is_move = self
                .hir
                .exprs
                .get(arg)
                .is_some_and(|expr| matches!(expr.kind, HirExprKind::Move(_)));
            if !is_move {
                self.error(
                    DiagCode::ImplicitCopyOfMoveOnly,
                    span,
                    "consume requires an explicit move",
                );
            }
            let _ = self.check_expr(arg, None, locals);
            return Ty::Void;
        }
        let Some(info) = self.functions.get(&callee).cloned() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("undefined function `{}`", self.resolve(callee)),
            );
            return Ty::Error;
        };
        if self.current_func == Some(callee) && self.profiles.contains(PROFILE_GPU) {
            self.error(
                DiagCode::ProfileConstructForbidden,
                span,
                "gpu profile forbids direct recursion",
            );
        }
        if !info.error_effects.is_empty() {
            self.observed_errors
                .extend(info.error_effects.iter().copied());
            if self.catch_depth == 0 {
                if self.try_depth > 0 {
                    for effect in &info.error_effects {
                        if !self.error_effects.contains(effect) {
                            self.error(
                                DiagCode::UnhandledEffect,
                                span,
                                "callee error effect must be declared by the caller",
                            );
                        }
                    }
                } else {
                    self.error(
                        DiagCode::UnhandledErrorCall,
                        span,
                        "error-returning call must be wrapped in try or catch",
                    );
                }
            }
        }
        let non_error_allowed = info
            .allowed
            .difference(&info.error_symbols)
            .copied()
            .collect::<BTreeSet<_>>();
        if non_error_allowed.difference(&self.allowed).next().is_some() {
            self.error(
                DiagCode::UnhandledEffect,
                span,
                "callee requires an effect not declared by the caller",
            );
        }
        if info.allowed.intersection(&self.forbidden).next().is_some() {
            self.error(
                DiagCode::EffectCeilingBreach,
                span,
                "callee effect violates the caller's negative ceiling",
            );
        }
        if args.len() != info.params.len() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "call argument count does not match the callee",
            );
        }

        let mut arg_paths = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let mode = info
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            if let Some(path) = self.place_path(*arg) {
                if matches!(mode, ParamMode::Inout | ParamMode::Out)
                    && let Some(local) = locals.get(&path.root)
                    && !local.mutable
                {
                    self.error(
                        DiagCode::AssignToImmutable,
                        self.hir
                            .exprs
                            .get(*arg)
                            .map(|expr| expr.span)
                            .unwrap_or(span),
                        "cannot pass an immutable place by inout/out",
                    );
                }
                arg_paths.push((path, mode));
            }
        }
        for left in 0..arg_paths.len() {
            for right in (left + 1)..arg_paths.len() {
                let (left_path, left_mode) = &arg_paths[left];
                let (right_path, right_mode) = &arg_paths[right];
                if (matches!(left_mode, ParamMode::Inout | ParamMode::Out)
                    || matches!(right_mode, ParamMode::Inout | ParamMode::Out))
                    && Self::paths_overlap(left_path, right_path)
                {
                    self.error(
                        DiagCode::ExclusivityViolation,
                        span,
                        "overlapping inout/out arguments",
                    );
                }
            }
        }

        for (index, (arg, expected)) in args.iter().zip(&info.params).enumerate() {
            let mode = info
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            let is_move = self
                .hir
                .exprs
                .get(*arg)
                .is_some_and(|expr| matches!(expr.kind, HirExprKind::Move(_)));
            if mode == ParamMode::Move && self.is_move_only_ty(expected) && !is_move {
                self.error(
                    DiagCode::ImplicitCopyOfMoveOnly,
                    span,
                    "move-only argument requires an explicit move",
                );
            }
            let actual = self.check_expr(*arg, Some(expected.clone()), locals);
            self.require_type(actual, expected.clone(), *arg);
        }
        info.ret
    }
}
