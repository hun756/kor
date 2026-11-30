#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Semantic analysis for KOR-0 expressions, effects, and profiles.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    BinaryOp, HirBlock, HirExprId, HirExprKind, HirFuncId, HirModule, HirStmt, HirStmtKind,
    ItemTree, PROFILE_GPU, ParamMode, ProfileSet, TypeRefSummary, UnaryOp, Visibility,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Void,
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    Isize,
    Usize,
    F32,
    F64,
    Ptr { inner: Box<Ty>, mutable: bool },
    Error,
}

impl Ty {
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Self::I8
                | Self::I16
                | Self::I32
                | Self::I64
                | Self::U8
                | Self::U16
                | Self::U32
                | Self::U64
                | Self::Isize
                | Self::Usize
        )
    }

    pub fn is_signed(&self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::Isize
        )
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Bool => "bool",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::Isize => "isize",
            Self::Usize => "usize",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Ptr { .. } => "ptr",
            Self::Error => "<error>",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSignature {
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub allowed_effects: BTreeSet<SymId>,
    pub forbidden_effects: BTreeSet<SymId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    pub func: HirFuncId,
    pub name: SymId,
    pub visibility: Visibility,
    pub signature: FunctionSignature,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypedModule {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub functions: Vec<TypedFunction>,
    pub expr_types: Vec<Ty>,
}

impl TypedModule {
    pub fn expr_ty(&self, expr: HirExprId) -> Ty {
        self.expr_types
            .get(expr.into_usize())
            .cloned()
            .unwrap_or(Ty::Error)
    }
}

#[derive(Debug, Clone)]
struct FunctionInfo {
    params: Vec<Ty>,
    ret: Ty,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    profiles: ProfileSet,
}

#[derive(Debug, Clone)]
struct LocalInfo {
    ty: Ty,
    mutable: bool,
}

pub fn check_module(
    hir: &HirModule,
    item_tree: &ItemTree,
    file: FileId,
    interner: &Interner,
) -> (TypedModule, DiagnosticBag) {
    let mut functions = BTreeMap::new();
    for function in &item_tree.functions {
        functions.insert(
            function.name,
            FunctionInfo {
                params: function
                    .params
                    .iter()
                    .map(|param| ty_from_summary(Some(&param.ty)))
                    .collect(),
                ret: function
                    .ret_ty
                    .as_ref()
                    .map(|ty| ty_from_summary(Some(ty)))
                    .unwrap_or(Ty::Void),
                allowed: function.effects.allowed.clone(),
                forbidden: function.effects.forbidden.clone(),
                profiles: function.profiles,
            },
        );
    }
    let mut checker = Checker {
        hir,
        interner,
        functions,
        typed_exprs: vec![Ty::Error; hir.exprs.len()],
        diagnostics: DiagnosticBag::default(),
        current: BTreeMap::new(),
        current_func: None,
        allowed: BTreeSet::new(),
        forbidden: BTreeSet::new(),
        profiles: ProfileSet::default(),
        return_ty: Ty::Void,
        file,
        typed_functions: Vec::new(),
    };
    let function_snapshot = hir
        .functions
        .iter()
        .map(|(id, function)| (id, function.clone()))
        .collect::<Vec<_>>();
    for (func_id, function) in function_snapshot {
        checker.check_function(func_id, &function);
    }
    checker.diagnostics.sort_deterministic();
    (
        TypedModule {
            module_path: item_tree.module_path.clone(),
            profiles: item_tree.profiles,
            functions: checker.typed_functions,
            expr_types: checker.typed_exprs,
        },
        checker.diagnostics,
    )
}

struct Checker<'a> {
    hir: &'a HirModule,
    interner: &'a Interner,
    functions: BTreeMap<SymId, FunctionInfo>,
    typed_exprs: Vec<Ty>,
    diagnostics: DiagnosticBag,
    current: BTreeMap<SymId, LocalInfo>,
    current_func: Option<SymId>,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    profiles: ProfileSet,
    return_ty: Ty,
    file: FileId,
    typed_functions: Vec<TypedFunction>,
}

impl Checker<'_> {
    fn check_function(&mut self, func_id: HirFuncId, function: &kor_hir::HirFunc) {
        let Some(info) = self.functions.get(&function.name).cloned() else {
            return;
        };
        self.current.clear();
        self.current_func = Some(function.name);
        self.allowed = info.allowed.clone();
        self.forbidden = info.forbidden.clone();
        self.profiles = info.profiles;
        self.return_ty = info.ret.clone();

        if self.allowed.intersection(&self.forbidden).next().is_some() {
            self.error(
                DiagCode::EffectCeilingBreach,
                function.span,
                "function effects intersect its negative ceiling",
            );
        }
        if self.profiles.contains(PROFILE_GPU) && self.effects_contain("Alloc") {
            self.error(
                DiagCode::ProfileEffectForbidden,
                function.span,
                "gpu profile forbids the Alloc effect",
            );
        }

        for (param, ty) in function.params.iter().zip(&info.params) {
            self.current.insert(
                param.name,
                LocalInfo {
                    ty: ty.clone(),
                    mutable: param.mode == ParamMode::Inout,
                },
            );
        }
        let mut locals = self.current.clone();
        let _ = self.check_block(&function.body, Some(info.ret.clone()), &mut locals);
        self.current = locals;
        self.typed_functions.push(TypedFunction {
            func: func_id,
            name: function.name,
            visibility: function.visibility,
            signature: FunctionSignature {
                params: info.params,
                ret: info.ret,
                allowed_effects: info.allowed,
                forbidden_effects: info.forbidden,
            },
        });
    }

    fn check_block(
        &mut self,
        block: &HirBlock,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let mut last = Ty::Void;
        for stmt_id in &block.stmts {
            let Some(stmt) = self.hir.stmts.get(*stmt_id).cloned() else {
                continue;
            };
            last = self.check_stmt(&stmt, expected.clone(), locals);
        }
        last
    }

    fn check_stmt(
        &mut self,
        stmt: &HirStmt,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        match &stmt.kind {
            HirStmtKind::Binding {
                is_mut,
                name,
                ty,
                init,
            } => {
                let declared = ty.as_ref().map(|summary| ty_from_summary(Some(summary)));
                let init_ty = self.check_expr(*init, declared.clone(), locals);
                if let Some(declared) = declared.clone() {
                    self.require_type(init_ty.clone(), declared, *init);
                }
                let binding_ty = declared.unwrap_or(init_ty);
                locals.insert(
                    *name,
                    LocalInfo {
                        ty: binding_ty,
                        mutable: *is_mut,
                    },
                );
                Ty::Void
            }
            HirStmtKind::Return { value } => {
                match value {
                    Some(value) => {
                        let actual = self.check_expr(*value, Some(self.return_ty.clone()), locals);
                        self.require_type(actual, self.return_ty.clone(), *value);
                    }
                    None if self.return_ty != Ty::Void => {
                        self.error(
                            DiagCode::TypeMismatch,
                            stmt.span,
                            format!("expected return value of type `{}`", self.return_ty.name()),
                        );
                    }
                    None => {}
                }
                Ty::Void
            }
            HirStmtKind::Expr { expr } => self.check_expr(*expr, expected, locals),
        }
    }

    fn check_expr(
        &mut self,
        expr_id: HirExprId,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(expr) = self.hir.exprs.get(expr_id).cloned() else {
            return Ty::Error;
        };
        let ty = match expr.kind {
            HirExprKind::IntLit(value) => {
                let ty = expected.filter(|ty| ty.is_integer()).unwrap_or(Ty::I32);
                if let Ty::I32 | Ty::I64 | Ty::U32 | Ty::U64 | Ty::Isize | Ty::Usize = ty {
                    let _ = value;
                    ty
                } else {
                    ty
                }
            }
            HirExprKind::BoolLit(_) => Ty::Bool,
            HirExprKind::FloatLit(_) => expected.filter(|ty| ty.is_float()).unwrap_or(Ty::F64),
            HirExprKind::StringLit(_) | HirExprKind::Null => Ty::Error,
            HirExprKind::LocalRef(name) => match locals.get(&name) {
                Some(local) => local.ty.clone(),
                None => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        expr.span,
                        format!("undefined symbol `{}`", self.resolve(name)),
                    );
                    Ty::Error
                }
            },
            HirExprKind::Unary { op, operand } => {
                let operand_ty = self.check_expr(operand, None, locals);
                match op {
                    UnaryOp::Neg if operand_ty.is_numeric() => operand_ty,
                    UnaryOp::Not if operand_ty == Ty::Bool => Ty::Bool,
                    _ => {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "unary operator has incompatible operand",
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                self.check_binary(op, lhs, rhs, expr.span, locals)
            }
            HirExprKind::Call { callee, args } => self.check_call(callee, &args, expr.span, locals),
            HirExprKind::Deref(base) => {
                let base_ty = self.check_expr(base, None, locals);
                match base_ty {
                    Ty::Ptr { inner, .. } => *inner,
                    Ty::Error => Ty::Error,
                    _ => {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "dereference requires a pointer",
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let cond_ty = self.check_expr(cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        expr.span,
                        "if condition must be bool",
                    );
                }
                let mut then_locals = locals.clone();
                let then_ty = self.check_block(&then_block, expected.clone(), &mut then_locals);
                match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_block(&block, expected.clone(), &mut else_locals);
                        self.unify_branches(then_ty, else_ty, expr.span)
                    }
                    Some(kor_hir::HirElse::If(if_expr)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_expr(if_expr, expected.clone(), &mut else_locals);
                        self.unify_branches(then_ty, else_ty, expr.span)
                    }
                    None => Ty::Void,
                }
            }
            HirExprKind::While { cond, body } => {
                let cond_ty = self.check_expr(cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        expr.span,
                        "while condition must be bool",
                    );
                }
                let mut body_locals = locals.clone();
                self.check_block(&body, None, &mut body_locals);
                Ty::Void
            }
            HirExprKind::Block(block) => {
                let mut block_locals = locals.clone();
                self.check_block(&block, expected, &mut block_locals)
            }
            HirExprKind::Missing => Ty::Error,
        };
        if let Some(slot) = self.typed_exprs.get_mut(expr_id.into_usize()) {
            *slot = ty.clone();
        }
        ty
    }

    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if matches!(
            op,
            BinaryOp::Assign
                | BinaryOp::AddAssign
                | BinaryOp::SubAssign
                | BinaryOp::MulAssign
                | BinaryOp::DivAssign
        ) {
            let lhs_ty = self.check_assignment_target(lhs, locals);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            self.require_type(rhs_ty, lhs_ty, rhs);
            return Ty::Void;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        match op {
            BinaryOp::And | BinaryOp::Or => {
                if lhs_ty != Ty::Bool || rhs_ty != Ty::Bool {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "logical operators require bool operands",
                    );
                    return Ty::Error;
                }
                Ty::Bool
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                self.require_type(rhs_ty, lhs_ty, rhs);
                Ty::Bool
            }
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::AddWrap
            | BinaryOp::SubWrap
            | BinaryOp::MulWrap
            | BinaryOp::AddSat
            | BinaryOp::SubSat
            | BinaryOp::MulSat => {
                if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                    Ty::Error
                } else if lhs_ty.is_numeric() && rhs_ty.is_numeric() {
                    if lhs_ty != rhs_ty {
                        self.error(
                            DiagCode::ImplicitNumericConversion,
                            span,
                            "implicit numeric conversion is forbidden",
                        );
                        Ty::Error
                    } else {
                        lhs_ty
                    }
                } else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "arithmetic operators require numeric operands",
                    );
                    Ty::Error
                }
            }
            BinaryOp::Other => Ty::Error,
            _ => Ty::Error,
        }
    }

    fn check_assignment_target(
        &mut self,
        lhs: HirExprId,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(expr) = self.hir.exprs.get(lhs).cloned() else {
            return Ty::Error;
        };
        let HirExprKind::LocalRef(name) = expr.kind else {
            self.error(
                DiagCode::TypeMismatch,
                expr.span,
                "assignment target must be a local binding",
            );
            return Ty::Error;
        };
        let Some(local) = locals.get(&name) else {
            self.error(
                DiagCode::UndefinedSymbol,
                expr.span,
                format!("undefined symbol `{}`", self.resolve(name)),
            );
            return Ty::Error;
        };
        if !local.mutable {
            self.error(
                DiagCode::AssignToImmutable,
                expr.span,
                "cannot assign to an immutable binding or input parameter",
            );
        }
        local.ty.clone()
    }

    fn check_call(
        &mut self,
        callee: SymId,
        args: &[HirExprId],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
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
        if info.allowed.difference(&self.allowed).next().is_some() {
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
        for (arg, expected) in args.iter().zip(&info.params) {
            let actual = self.check_expr(*arg, Some(expected.clone()), locals);
            self.require_type(actual, expected.clone(), *arg);
        }
        info.ret
    }

    fn unify_branches(&mut self, then_ty: Ty, else_ty: Ty, span: TextSpan) -> Ty {
        if then_ty == Ty::Error || else_ty == Ty::Error {
            return Ty::Error;
        }
        if then_ty == else_ty {
            then_ty
        } else if then_ty.is_numeric() && else_ty.is_numeric() {
            self.error(
                DiagCode::IfBranchTypeMismatch,
                span,
                "if branches have incompatible numeric types",
            );
            Ty::Error
        } else {
            self.error(
                DiagCode::IfBranchTypeMismatch,
                span,
                "if branches have incompatible types",
            );
            Ty::Error
        }
    }

    fn require_type(&mut self, actual: Ty, expected: Ty, expr: HirExprId) {
        if actual == expected || actual == Ty::Error || expected == Ty::Error {
            return;
        }
        let span = self
            .hir
            .exprs
            .get(expr)
            .map(|expr| expr.span)
            .unwrap_or(TextSpan::new(0, 0));
        if actual.is_numeric() && expected.is_numeric() {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                format!(
                    "cannot implicitly convert `{}` to `{}`",
                    actual.name(),
                    expected.name()
                ),
            );
        } else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!("expected `{}`, found `{}`", expected.name(), actual.name()),
            );
        }
    }

    fn effects_contain(&self, name: &str) -> bool {
        self.allowed
            .iter()
            .chain(self.forbidden.iter())
            .any(|symbol| self.resolve(*symbol) == name)
    }

    fn resolve(&self, symbol: SymId) -> String {
        self.interner.resolve(symbol, str::to_string)
    }

    fn error(&mut self, code: DiagCode, span: TextSpan, message: impl Into<String>) {
        self.diagnostics
            .error(code, self.file, span.start, span.end, message);
    }
}

fn ty_from_summary(summary: Option<&TypeRefSummary>) -> Ty {
    let Some(summary) = summary else {
        return Ty::Error;
    };
    if summary.pointer {
        return Ty::Ptr {
            inner: Box::new(ty_from_name(&summary.name)),
            mutable: true,
        };
    }
    if summary.optional || summary.array {
        return Ty::Error;
    }
    ty_from_name(&summary.name)
}

fn ty_from_name(name: &str) -> Ty {
    match name.trim() {
        "void" => Ty::Void,
        "bool" => Ty::Bool,
        "i8" => Ty::I8,
        "i16" => Ty::I16,
        "i32" => Ty::I32,
        "i64" => Ty::I64,
        "u8" => Ty::U8,
        "u16" => Ty::U16,
        "u32" => Ty::U32,
        "u64" => Ty::U64,
        "isize" => Ty::Isize,
        "usize" => Ty::Usize,
        "f32" => Ty::F32,
        "f64" => Ty::F64,
        _ => Ty::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kor_diag::DiagnosticBag;
    use kor_hir::lower_cst_to_hir;
    use kor_parser::parse;
    use kor_syntax::{AstNode, ast};

    fn check(source: &str) -> (TypedModule, DiagnosticBag) {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        let ast = ast::SourceFile::cast(root).unwrap();
        let interner = Interner::default();
        let (item_tree, _, hir) = lower_cst_to_hir(FileId(0), &ast, &interner);
        check_module(&hir, &item_tree, FileId(0), &interner)
    }

    #[test]
    fn rejects_const_assignment() {
        let (_, diagnostics) = check("export func f(): i32 { const x = 1\n x = 2\n return x }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::AssignToImmutable)
        );
    }

    #[test]
    fn rejects_non_numeric_binding_type() {
        let (_, diagnostics) = check("export func f(): i32 { let x: i32 = true\n return x }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::TypeMismatch)
        );
    }

    #[test]
    fn rejects_non_bool_condition() {
        let (_, diagnostics) = check("export func f(): i32 { if 1 { return 1 }\n return 0 }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::NonBoolCondition)
        );
    }

    #[test]
    fn rejects_mixed_integer_widths() {
        let (_, diagnostics) = check("export func f(a: i32, b: i64): i32 { return a + b }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::ImplicitNumericConversion)
        );
    }

    #[test]
    fn accepts_factorial_while() {
        let (module, diagnostics) = check(
            "export func main(): i32 {\n  let n = 6\n  let result = 1\n  while n > 0 {\n    result *= n\n    n -= 1\n  }\n  return result\n}\n",
        );
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(module.functions.len(), 1);
    }
}
