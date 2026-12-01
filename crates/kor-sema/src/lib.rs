#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Semantic analysis for KOR-0 expressions, effects, and profiles.

pub mod layout;

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    BinaryOp, HirBlock, HirExprId, HirExprKind, HirFuncId, HirModule, HirStmt, HirStmtKind,
    ItemTree, PROFILE_GPU, ParamMode, ProfileSet, TypeDeclKind, TypeRefSummary, UnaryOp,
    Visibility,
};
use layout::{TypeId, TypeInfo, build_type_table};

pub type EnumId = kor_base::Idx<EnumInfo>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumInfo {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing: Ty,
    pub variants: Vec<SymId>,
    pub span: TextSpan,
}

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
    Aggregate(TypeId),
    Enum(EnumId),
    Never,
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
            Self::Aggregate(_) => "aggregate",
            Self::Enum(_) => "enum",
            Self::Never => "never",
            Self::Error => "<error>",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSignature {
    pub params: Vec<Ty>,
    pub param_modes: Vec<ParamMode>,
    pub ret: Ty,
    pub allowed_effects: BTreeSet<SymId>,
    pub forbidden_effects: BTreeSet<SymId>,
    pub error_effects: Vec<EnumId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    pub func: HirFuncId,
    pub name: SymId,
    pub visibility: Visibility,
    pub signature: FunctionSignature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedModule {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub functions: Vec<TypedFunction>,
    pub expr_types: Vec<Ty>,
    pub types: Arena<TypeInfo>,
    pub enums: Arena<EnumInfo>,
    pub enum_ids: BTreeMap<SymId, EnumId>,
}

impl Default for TypedModule {
    fn default() -> Self {
        Self {
            module_path: None,
            profiles: ProfileSet::default(),
            functions: Vec::new(),
            expr_types: Vec::new(),
            types: Arena::new(),
            enums: Arena::new(),
            enum_ids: BTreeMap::new(),
        }
    }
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
    param_modes: Vec<ParamMode>,
    ret: Ty,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    error_effects: Vec<EnumId>,
    error_symbols: BTreeSet<SymId>,
    profiles: ProfileSet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnershipState {
    Live,
    Moved(TextSpan),
}

#[derive(Debug, Clone)]
struct LocalInfo {
    ty: Ty,
    mutable: bool,
    state: OwnershipState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlacePath {
    root: SymId,
    fields: Vec<SymId>,
}

pub fn check_module(
    hir: &HirModule,
    item_tree: &ItemTree,
    file: FileId,
    interner: &Interner,
) -> (TypedModule, DiagnosticBag) {
    let (enums, enum_ids, mut enum_diagnostics) = build_enum_table(hir, interner, file);
    let (types, type_ids, type_diagnostics) =
        build_type_table(hir, &enums, &enum_ids, interner, file);
    for diagnostic in type_diagnostics.items() {
        enum_diagnostics.push(diagnostic.clone());
    }
    let mut functions = BTreeMap::new();
    for function in &item_tree.functions {
        let error_symbols = function
            .effects
            .allowed
            .iter()
            .filter(|symbol| enum_ids.contains_key(symbol))
            .copied()
            .collect::<BTreeSet<_>>();
        let error_effects = error_symbols
            .iter()
            .filter_map(|symbol| enum_ids.get(symbol).copied())
            .collect::<Vec<_>>();
        functions.insert(
            function.name,
            FunctionInfo {
                params: function
                    .params
                    .iter()
                    .map(|param| {
                        ty_from_summary_with(Some(&param.ty), &type_ids, &enum_ids, interner)
                    })
                    .collect(),
                param_modes: function.params.iter().map(|param| param.mode).collect(),
                ret: function
                    .ret_ty
                    .as_ref()
                    .map(|ty| ty_from_summary_with(Some(ty), &type_ids, &enum_ids, interner))
                    .unwrap_or(Ty::Void),
                allowed: function.effects.allowed.clone(),
                forbidden: function.effects.forbidden.clone(),
                error_effects,
                error_symbols,
                profiles: function.profiles,
            },
        );
    }
    let mut checker = Checker {
        hir,
        interner,
        functions,
        types,
        type_ids,
        enums,
        enum_ids,
        typed_exprs: vec![Ty::Error; hir.exprs.len()],
        diagnostics: enum_diagnostics,
        current: BTreeMap::new(),
        current_func: None,
        allowed: BTreeSet::new(),
        forbidden: BTreeSet::new(),
        error_effects: BTreeSet::new(),
        profiles: ProfileSet::default(),
        return_ty: Ty::Void,
        defer_depth: 0,
        try_depth: 0,
        catch_depth: 0,
        observed_errors: BTreeSet::new(),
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
            types: checker.types,
            enums: checker.enums,
            enum_ids: checker.enum_ids,
        },
        checker.diagnostics,
    )
}

fn build_enum_table(
    hir: &HirModule,
    interner: &Interner,
    file: FileId,
) -> (Arena<EnumInfo>, BTreeMap<SymId, EnumId>, DiagnosticBag) {
    let mut enums = Arena::new();
    let mut ids = BTreeMap::new();
    let mut diagnostics = DiagnosticBag::default();
    for (_, decl) in hir.enums.iter() {
        let backing = decl
            .backing_ty
            .as_ref()
            .and_then(|summary| match summary.name.trim() {
                "u8" => Some(Ty::U8),
                "u16" => Some(Ty::U16),
                "u32" => Some(Ty::U32),
                "i32" => Some(Ty::I32),
                other => {
                    diagnostics.error(
                        DiagCode::TypeMismatch,
                        file,
                        decl.span.start,
                        decl.span.end,
                        format!("unsupported enum backing type `{other}`"),
                    );
                    None
                }
            })
            .unwrap_or(Ty::U8);
        let _ = interner;
        let id = enums.alloc(EnumInfo {
            name: decl.name,
            visibility: decl.visibility,
            backing,
            variants: decl.variants.clone(),
            span: decl.span,
        });
        ids.insert(decl.name, id);
    }
    (enums, ids, diagnostics)
}

struct Checker<'a> {
    hir: &'a HirModule,
    interner: &'a Interner,
    functions: BTreeMap<SymId, FunctionInfo>,
    types: Arena<TypeInfo>,
    type_ids: BTreeMap<SymId, TypeId>,
    enums: Arena<EnumInfo>,
    enum_ids: BTreeMap<SymId, EnumId>,
    typed_exprs: Vec<Ty>,
    diagnostics: DiagnosticBag,
    current: BTreeMap<SymId, LocalInfo>,
    current_func: Option<SymId>,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    error_effects: BTreeSet<EnumId>,
    profiles: ProfileSet,
    return_ty: Ty,
    defer_depth: usize,
    try_depth: usize,
    catch_depth: usize,
    observed_errors: BTreeSet<EnumId>,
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
        self.error_effects = info.error_effects.iter().copied().collect();
        self.profiles = info.profiles;
        self.return_ty = info.ret.clone();
        self.defer_depth = 0;
        self.try_depth = 0;
        self.catch_depth = 0;
        self.observed_errors.clear();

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
                    state: OwnershipState::Live,
                },
            );
        }
        let mut locals = self.current.clone();
        let _ = self.check_block(&function.body, Some(info.ret.clone()), &mut locals);
        self.current = locals;
        for (name, local) in self.current.clone() {
            if self.is_linear_ty(&local.ty) && local.state == OwnershipState::Live {
                self.error(
                    DiagCode::UnconsumedLinearResource,
                    function.span,
                    format!("linear value `{}` is not consumed", self.resolve(name)),
                );
            }
        }
        self.typed_functions.push(TypedFunction {
            func: func_id,
            name: function.name,
            visibility: function.visibility,
            signature: FunctionSignature {
                params: info.params,
                param_modes: info.param_modes,
                ret: info.ret,
                allowed_effects: info.allowed,
                forbidden_effects: info.forbidden,
                error_effects: info.error_effects,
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
                let declared = ty
                    .as_ref()
                    .map(|summary| self.ty_from_summary(Some(summary)));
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
                        state: OwnershipState::Live,
                    },
                );
                Ty::Void
            }
            HirStmtKind::Return { value } => {
                if self.defer_depth > 0 {
                    self.error(
                        DiagCode::ControlFlowEscapesDefer,
                        stmt.span,
                        "return is forbidden inside defer/errdefer/okdefer",
                    );
                }
                match value {
                    Some(value) => {
                        let actual = self.check_expr(*value, Some(self.return_ty.clone()), locals);
                        self.require_type(actual, self.return_ty.clone(), *value);
                        if let Some(path) = self.place_path(*value)
                            && path.fields.is_empty()
                            && let Some(local) = locals.get_mut(&path.root)
                            && self.is_move_only_ty(&local.ty)
                        {
                            local.state = OwnershipState::Moved(stmt.span);
                        }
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
                Ty::Never
            }
            HirStmtKind::Guard {
                cond,
                else_block,
                span: guard_span,
            } => {
                let cond_ty = self.check_expr(*cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        *guard_span,
                        "guard condition must be bool",
                    );
                }
                let mut else_locals = locals.clone();
                let else_ty = self.check_block(else_block, None, &mut else_locals);
                if else_ty != Ty::Never {
                    self.error(
                        DiagCode::GuardElseMustDiverge,
                        *guard_span,
                        "guard else block must diverge with return or throw",
                    );
                }
                Ty::Void
            }
            HirStmtKind::Defer { body, .. } => {
                let mut defer_locals = locals.clone();
                self.defer_depth += 1;
                let _ = self.check_expr(*body, None, &mut defer_locals);
                self.defer_depth -= 1;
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
                Some(local) if matches!(local.state, OwnershipState::Moved(_)) => {
                    self.error(
                        DiagCode::ImplicitCopyOfMoveOnly,
                        expr.span,
                        format!("`{}` was moved and cannot be used", self.resolve(name)),
                    );
                    Ty::Error
                }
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
            HirExprKind::Move(inner) => {
                let ty = self.check_expr(inner, None, locals);
                self.move_root(inner, expr.span, locals);
                ty
            }
            HirExprKind::Inout(inner) => self.check_expr(inner, None, locals),
            HirExprKind::Try(inner) => {
                let saved = std::mem::take(&mut self.observed_errors);
                self.try_depth += 1;
                let ty = self.check_expr(inner, None, locals);
                self.try_depth -= 1;
                let observed = std::mem::replace(&mut self.observed_errors, saved);
                if observed.is_empty() && ty != Ty::Error {
                    self.error(
                        DiagCode::RedundantTry,
                        expr.span,
                        "try applied to an expression that cannot fail",
                    );
                }
                ty
            }
            HirExprKind::Throw(value) => {
                if self.defer_depth > 0 {
                    self.error(
                        DiagCode::ControlFlowEscapesDefer,
                        expr.span,
                        "throw is forbidden inside defer/errdefer/okdefer",
                    );
                }
                let err_ty = self.check_expr(value, None, locals);
                match err_ty {
                    Ty::Enum(id) => {
                        if !self.error_effects.contains(&id) {
                            self.error(
                                DiagCode::UnhandledEffect,
                                expr.span,
                                "thrown error effect is not declared by the caller",
                            );
                        }
                    }
                    Ty::Error => {}
                    _ => {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "throw requires an enum error value",
                        );
                    }
                }
                Ty::Never
            }
            HirExprKind::Catch {
                expr: inner,
                fallback,
            } => {
                self.catch_depth += 1;
                let ty = self.check_expr(inner, expected.clone(), locals);
                self.catch_depth -= 1;
                let fallback_ty = self.check_expr(fallback, Some(ty.clone()), locals);
                self.unify_branches(ty, fallback_ty, expr.span)
            }
            HirExprKind::StructLit { type_name, fields } => {
                self.check_struct_lit(type_name, &fields, expr.span, locals)
            }
            HirExprKind::FieldAccess { base, field } => {
                self.check_field_access(base, field, expr.span, locals)
            }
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
                let (else_ty, else_locals) = match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_block(&block, expected.clone(), &mut else_locals);
                        (else_ty, else_locals)
                    }
                    Some(kor_hir::HirElse::If(if_expr)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_expr(if_expr, expected.clone(), &mut else_locals);
                        (else_ty, else_locals)
                    }
                    None => (Ty::Void, locals.clone()),
                };
                self.merge_linear_branches(locals, &then_locals, &else_locals, expr.span);
                self.unify_branches(then_ty, else_ty, expr.span)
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

    fn check_struct_lit(
        &mut self,
        type_name: SymId,
        fields: &[(SymId, HirExprId)],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(type_id) = self.type_ids.get(&type_name).copied() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("undefined type `{}`", self.resolve(type_name)),
            );
            return Ty::Error;
        };
        let Some(info) = self.types.get(type_id).cloned() else {
            return Ty::Error;
        };
        let mut seen = BTreeSet::new();
        for (name, value) in fields {
            if !seen.insert(*name) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    format!("duplicate field `{}`", self.resolve(*name)),
                );
                continue;
            }
            let Some((_, field_ty)) = info
                .fields
                .iter()
                .find(|(field_name, _)| field_name == name)
            else {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!("unknown field `{}`", self.resolve(*name)),
                );
                continue;
            };
            let actual = self.check_expr(*value, Some(field_ty.clone()), locals);
            self.require_type(actual, field_ty.clone(), *value);
        }
        for (field_name, _) in &info.fields {
            if !seen.contains(field_name) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    format!("missing field `{}`", self.resolve(*field_name)),
                );
            }
        }
        Ty::Aggregate(type_id)
    }

    fn check_field_access(
        &mut self,
        base: HirExprId,
        field: SymId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if let Some(base_expr) = self.hir.exprs.get(base)
            && let HirExprKind::LocalRef(name) = base_expr.kind
            && let Some(enum_id) = self.enum_ids.get(&name).copied()
        {
            let has_variant = self
                .enums
                .get(enum_id)
                .is_some_and(|info| info.variants.contains(&field));
            if has_variant {
                return Ty::Enum(enum_id);
            }
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("unknown variant `{}`", self.resolve(field)),
            );
            return Ty::Error;
        }
        let base_ty = self.check_expr(base, None, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        let Some(info) = self.type_info(&base_ty).cloned() else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "field access requires an aggregate value",
            );
            return Ty::Error;
        };
        match info
            .fields
            .iter()
            .find(|(field_name, _)| field_name == &field)
        {
            Some((_, ty)) => ty.clone(),
            None => {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!("unknown field `{}`", self.resolve(field)),
                );
                Ty::Error
            }
        }
    }

    fn move_root(
        &mut self,
        expr: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        if let Some(path) = self.place_path(expr)
            && let Some(local) = locals.get_mut(&path.root)
        {
            local.state = OwnershipState::Moved(span);
        }
    }

    fn place_path(&self, expr: HirExprId) -> Option<PlacePath> {
        let expr = self.hir.exprs.get(expr)?;
        match &expr.kind {
            HirExprKind::LocalRef(name) => Some(PlacePath {
                root: *name,
                fields: Vec::new(),
            }),
            HirExprKind::FieldAccess { base, field } => {
                let mut path = self.place_path(*base)?;
                path.fields.push(*field);
                Some(path)
            }
            HirExprKind::Move(inner) | HirExprKind::Inout(inner) | HirExprKind::Deref(inner) => {
                self.place_path(*inner)
            }
            _ => None,
        }
    }

    fn path_type(&self, path: &PlacePath, locals: &BTreeMap<SymId, LocalInfo>) -> Option<Ty> {
        let mut ty = locals.get(&path.root)?.ty.clone();
        for field in &path.fields {
            let info = self.type_info(&ty)?;
            ty = info
                .fields
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ty)| ty.clone())?;
        }
        Some(ty)
    }

    fn paths_overlap(left: &PlacePath, right: &PlacePath) -> bool {
        if left.root != right.root {
            return false;
        }
        let common = left.fields.len().min(right.fields.len());
        left.fields[..common] == right.fields[..common]
    }

    fn merge_linear_branches(
        &mut self,
        parent: &mut BTreeMap<SymId, LocalInfo>,
        then_locals: &BTreeMap<SymId, LocalInfo>,
        else_locals: &BTreeMap<SymId, LocalInfo>,
        span: TextSpan,
    ) {
        for (name, local) in parent.iter_mut() {
            if !self.is_linear_ty(&local.ty) {
                continue;
            }
            let then_state = then_locals.get(name).map(|local| local.state);
            let else_state = else_locals.get(name).map(|local| local.state);
            match (then_state, else_state) {
                (Some(OwnershipState::Moved(_)), Some(OwnershipState::Moved(_))) => {
                    local.state = OwnershipState::Moved(span);
                }
                (Some(OwnershipState::Moved(_)), Some(OwnershipState::Live))
                | (Some(OwnershipState::Live), Some(OwnershipState::Moved(_))) => {
                    self.error(
                        DiagCode::AsymmetricLinearBranch,
                        span,
                        format!(
                            "linear value `{}` is consumed in only one branch",
                            self.resolve(*name)
                        ),
                    );
                    local.state = OwnershipState::Moved(span);
                }
                _ => {}
            }
        }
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
        let Some(path) = self.place_path(lhs) else {
            self.error(
                DiagCode::TypeMismatch,
                self.hir
                    .exprs
                    .get(lhs)
                    .map(|expr| expr.span)
                    .unwrap_or(TextSpan::new(0, 0)),
                "assignment target must be a place",
            );
            return Ty::Error;
        };
        let Some(local) = locals.get(&path.root) else {
            self.error(
                DiagCode::UndefinedSymbol,
                self.hir
                    .exprs
                    .get(lhs)
                    .map(|expr| expr.span)
                    .unwrap_or(TextSpan::new(0, 0)),
                format!("undefined symbol `{}`", self.resolve(path.root)),
            );
            return Ty::Error;
        };
        if !local.mutable {
            let span = self
                .hir
                .exprs
                .get(lhs)
                .map(|expr| expr.span)
                .unwrap_or(TextSpan::new(0, 0));
            self.error(
                DiagCode::AssignToImmutable,
                span,
                "cannot assign to an immutable binding or input parameter",
            );
        }
        self.path_type(&path, locals).unwrap_or(Ty::Error)
    }

    fn check_call(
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

    fn unify_branches(&mut self, then_ty: Ty, else_ty: Ty, span: TextSpan) -> Ty {
        if then_ty == Ty::Error || else_ty == Ty::Error {
            return Ty::Error;
        }
        if then_ty == Ty::Never {
            return else_ty;
        }
        if else_ty == Ty::Never {
            return then_ty;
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
        if actual == expected
            || actual == Ty::Error
            || expected == Ty::Error
            || actual == Ty::Never
            || expected == Ty::Never
        {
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

    fn ty_from_summary(&self, summary: Option<&TypeRefSummary>) -> Ty {
        ty_from_summary_with(summary, &self.type_ids, &self.enum_ids, self.interner)
    }

    fn type_info(&self, ty: &Ty) -> Option<&TypeInfo> {
        match ty {
            Ty::Aggregate(id) => self.types.get(*id),
            _ => None,
        }
    }

    fn is_move_only_ty(&self, ty: &Ty) -> bool {
        let mut visited = BTreeSet::new();
        self.type_flag(ty, false, &mut visited)
    }

    fn is_linear_ty(&self, ty: &Ty) -> bool {
        let mut visited = BTreeSet::new();
        self.type_flag(ty, true, &mut visited)
    }

    fn type_flag(&self, ty: &Ty, linear: bool, visited: &mut BTreeSet<TypeId>) -> bool {
        let Ty::Aggregate(id) = ty else {
            return false;
        };
        if !visited.insert(*id) {
            return false;
        }
        let Some(info) = self.types.get(*id) else {
            return false;
        };
        if linear && info.kind == TypeDeclKind::LinearClass {
            return true;
        }
        if !linear && info.kind != TypeDeclKind::Struct {
            return true;
        }
        info.fields
            .iter()
            .any(|(_, field)| self.type_flag(field, linear, visited))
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

fn ty_from_summary_with(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
) -> Ty {
    let Some(summary) = summary else {
        return Ty::Error;
    };
    if summary.pointer {
        return Ty::Ptr {
            inner: Box::new(ty_from_name(&summary.name, type_ids, enum_ids, interner)),
            mutable: true,
        };
    }
    if summary.optional || summary.array {
        return Ty::Error;
    }
    ty_from_name(&summary.name, type_ids, enum_ids, interner)
}

fn ty_from_name(
    name: &str,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
) -> Ty {
    if let Some(primitive) = layout::primitive_type(name) {
        return primitive;
    }
    let symbol = interner.intern(name.trim());
    type_ids
        .get(&symbol)
        .copied()
        .map(Ty::Aggregate)
        .or_else(|| enum_ids.get(&symbol).copied().map(Ty::Enum))
        .unwrap_or(Ty::Error)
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
    fn accepts_struct_field_and_disjoint_inout_access() {
        let source = "@profile(.native)\nmodule geom.point\n\nexport struct Point {\n    export x: i32\n    export y: i32\n}\n\nexport func swapI32(inout a: i32, inout b: i32) {\n    const tmp = a\n    a = b\n    b = tmp\n}\n\nexport func translate(inout p: Point, dx: i32, dy: i32) {\n    p.x += dx\n    p.y += dy\n}\n\nexport func main(): i32 {\n    let p = Point { x: 10, y: 30 }\n    swapI32(inout p.x, inout p.y)\n    translate(inout p, 2, 10)\n    return p.x + p.y\n}\n";
        let (_, diagnostics) = check(source);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    }

    #[test]
    fn accepts_linear_move_and_consume() {
        let source = "@profile(.native)\nmodule tx.linear_demo\n\nexport linear class DbTx {\n    export id: i32\n}\n\nexport func commitTx(move tx: DbTx): i32 {\n    const res = tx.id + 100\n    consume(move tx)\n    return res\n}\n\nexport func main(): i32 {\n    const tx = DbTx { id: 42 }\n    return commitTx(move tx)\n}\n";
        let (_, diagnostics) = check(source);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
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

    #[test]
    fn accepts_error_guard_and_catch() {
        let source = "export enum MathErr: u8 {\n    DivZero,\n    Negative\n}\n\nexport func safeDiv(a: i32, b: i32): i32 ! MathErr {\n    guard b != 0 else { throw MathErr.DivZero }\n    guard a >= 0 else { throw MathErr.Negative }\n    return a / b\n}\n\nexport func chainDiv(a: i32, b: i32): i32 ! MathErr {\n    const q = try safeDiv(a, b)\n    return q + 10\n}\n\nexport func main(): i32 {\n    const okVal = chainDiv(60, 2) catch -1\n    const errVal = chainDiv(60, 0) catch 2\n    return okVal + errVal\n}\n";
        let (_, diagnostics) = check(source);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    }

    #[test]
    fn rejects_guard_without_diverge() {
        let (_, diagnostics) =
            check("export func f(x: i32): i32 { guard x > 0 else { const y = 1 }\n return x }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::GuardElseMustDiverge)
        );
    }

    #[test]
    fn rejects_unhandled_error_call() {
        let source = "export enum E: u8 { Bad }\nexport func g(): i32 ! E { throw E.Bad }\nexport func f(): i32 { return g() }\n";
        let (_, diagnostics) = check(source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::UnhandledErrorCall)
        );
    }

    #[test]
    fn rejects_redundant_try() {
        let source = "export func pureAdd(a: i32, b: i32): i32 { return a + b }\nexport func f(): i32 { return try pureAdd(1, 2) }\n";
        let (_, diagnostics) = check(source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::RedundantTry)
        );
    }

    #[test]
    fn rejects_defer_return() {
        let (_, diagnostics) = check("export func f(): i32 { defer { return 1 }\n return 0 }\n");
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::ControlFlowEscapesDefer)
        );
    }

    #[test]
    fn rejects_throw_with_undeclared_error() {
        let source =
            "export enum MathErr: u8 { DivZero }\nexport func f(): i32 { throw MathErr.DivZero }\n";
        let (_, diagnostics) = check(source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::UnhandledEffect)
        );
    }
}
