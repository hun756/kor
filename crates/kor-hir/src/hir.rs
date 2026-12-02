//! Arena-backed HIR node definitions produced from the CST.

use kor_base::{Arena, Idx, SymId, TextSpan};

use crate::item::{
    HirGenericArg, ParamSig, ProfileSet, ReceiverMode, TypeDeclKind, TypeRefSummary, Visibility,
};

pub type HirExprId = Idx<HirExpr>;
pub type HirStmtId = Idx<HirStmt>;
pub type HirFuncId = Idx<HirFunc>;

#[derive(Debug, Clone, PartialEq)]
pub struct HirExpr {
    pub span: TextSpan,
    pub kind: HirExprKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirExprKind {
    IntLit(i128),
    BoolLit(bool),
    FloatLit(f64),
    StringLit(SymId),
    Null,
    LocalRef(SymId),
    Unary {
        op: UnaryOp,
        operand: HirExprId,
    },
    Binary {
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
    },
    Call {
        callee: SymId,
        type_args: Vec<HirGenericArg>,
        args: Vec<HirExprId>,
    },
    MethodCall {
        receiver: HirExprId,
        method: SymId,
        type_args: Vec<HirGenericArg>,
        args: Vec<HirExprId>,
    },
    This,
    Switch {
        scrutinee: HirExprId,
        arms: Vec<HirSwitchArm>,
    },
    IfConst {
        name: SymId,
        value: HirExprId,
        then_block: HirBlock,
        else_branch: Option<HirElse>,
    },
    Loop {
        body: HirBlock,
    },
    ArrayLit(Vec<HirExprId>),
    ArrayRepeat {
        value: HirExprId,
        count: HirExprId,
    },
    Index {
        base: HirExprId,
        index: HirExprId,
    },
    Range {
        start: HirExprId,
        end: HirExprId,
        inclusive: bool,
    },
    For {
        binding: SymId,
        iterable: HirExprId,
        body: HirBlock,
        span: TextSpan,
    },
    Coalesce {
        lhs: HirExprId,
        rhs: HirExprId,
    },
    Deref(HirExprId),
    Move(HirExprId),
    Inout(HirExprId),
    StructLit {
        type_name: SymId,
        type_args: Vec<HirGenericArg>,
        fields: Vec<(SymId, HirExprId)>,
    },
    TypeInst {
        base: HirExprId,
        type_args: Vec<HirGenericArg>,
    },
    FieldAccess {
        base: HirExprId,
        field: SymId,
    },
    Try(HirExprId),
    Throw(HirExprId),
    Catch {
        expr: HirExprId,
        fallback: HirExprId,
    },
    If {
        cond: HirExprId,
        then_block: HirBlock,
        else_branch: Option<HirElse>,
    },
    While {
        cond: HirExprId,
        body: HirBlock,
    },
    Block(HirBlock),
    Missing,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    AddWrap,
    SubWrap,
    MulWrap,
    AddSat,
    SubSat,
    MulSat,
    AddChecked,
    SubChecked,
    MulChecked,
    DivChecked,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirElse {
    If(HirExprId),
    Block(HirBlock),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirSwitchArm {
    pub pattern: HirSwitchPattern,
    pub body: HirExprId,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HirSwitchPattern {
    Wildcard,
    DotVariant {
        variant: SymId,
        bindings: Option<Vec<Option<SymId>>>,
    },
    EnumVariant {
        enum_name: SymId,
        variant: SymId,
        bindings: Option<Vec<Option<SymId>>>,
    },
    BoolLit(bool),
    IntLit(i128),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirBlock {
    pub span: TextSpan,
    pub stmts: Vec<HirStmtId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirStmt {
    pub span: TextSpan,
    pub kind: HirStmtKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirStmtKind {
    Binding {
        is_mut: bool,
        name: SymId,
        ty: Option<TypeRefSummary>,
        init: HirExprId,
    },
    MetaConst {
        name: SymId,
        ty: TypeRefSummary,
        value: HirExprId,
    },
    Return {
        value: Option<HirExprId>,
    },
    Guard {
        cond: HirExprId,
        else_block: HirBlock,
        span: TextSpan,
    },
    GuardConst {
        name: SymId,
        value: HirExprId,
        else_block: HirBlock,
        span: TextSpan,
    },
    Break {
        span: TextSpan,
    },
    Continue {
        span: TextSpan,
    },
    Defer {
        kind: DeferKind,
        body: HirExprId,
        span: TextSpan,
    },
    Expr {
        expr: HirExprId,
    },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DeferKind {
    Defer,
    Errdefer,
    Okdefer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFunc {
    pub name: SymId,
    pub generic_params: Vec<HirGenericParam>,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: crate::item::EffectRowSummary,
    pub is_raw: bool,
    pub visibility: Visibility,
    pub profiles: ProfileSet,
    pub owner_type: Option<SymId>,
    pub receiver_mode: Option<ReceiverMode>,
    pub body: HirBlock,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeDecl {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub visibility: Visibility,
    pub generic_params: Vec<HirGenericParam>,
    pub conforms_to: Vec<Vec<SymId>>,
    pub fields: Vec<HirFieldDecl>,
    pub methods: Vec<HirFuncId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HirGenericParamKind {
    Type { bounds: Vec<Vec<SymId>> },
    MetaConst { ty: TypeRefSummary },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirGenericParam {
    pub name: SymId,
    pub kind: HirGenericParamKind,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirInterfaceDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub methods: Vec<HirInterfaceMethod>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirInterfaceMethod {
    pub name: SymId,
    pub receiver_mode: Option<ReceiverMode>,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: crate::item::EffectRowSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFieldDecl {
    pub name: SymId,
    pub ty: TypeRefSummary,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnumVariant {
    pub name: SymId,
    pub fields: Vec<TypeRefSummary>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnumDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing_ty: Option<TypeRefSummary>,
    pub variants: Vec<HirEnumVariant>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirMetaConstDecl {
    pub name: SymId,
    pub visibility: Visibility,
    pub ty: TypeRefSummary,
    pub value: HirExprId,
    pub span: TextSpan,
}

#[derive(Debug, Clone)]
pub struct HirModule {
    pub exprs: Arena<HirExpr>,
    pub stmts: Arena<HirStmt>,
    pub functions: Arena<HirFunc>,
    pub types: Arena<HirTypeDecl>,
    pub interfaces: Arena<HirInterfaceDecl>,
    pub enums: Arena<HirEnumDecl>,
    pub meta_consts: Arena<HirMetaConstDecl>,
}

impl Default for HirModule {
    fn default() -> Self {
        Self {
            exprs: Arena::new(),
            stmts: Arena::new(),
            functions: Arena::new(),
            types: Arena::new(),
            interfaces: Arena::new(),
            enums: Arena::new(),
            meta_consts: Arena::new(),
        }
    }
}
