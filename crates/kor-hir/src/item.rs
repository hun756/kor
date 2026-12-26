//! Item-tree summaries and `.kri` interface types shared across layers.

use std::collections::BTreeSet;

use kor_base::{ContentHash, SymId, TextSpan};

use crate::hir::HirExprId;

pub const PROFILE_NATIVE: u32 = 1 << 0;
pub const PROFILE_GPU: u32 = 1 << 1;
pub const PROFILE_WASM: u32 = 1 << 2;
pub const PROFILE_FREESTANDING: u32 = 1 << 3;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub struct ProfileSet(pub u32);

impl ProfileSet {
    pub const fn native() -> Self {
        Self(PROFILE_NATIVE)
    }

    pub const fn contains(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    pub fn insert(&mut self, flag: u32) {
        self.0 |= flag;
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Visibility {
    Export,
    Internal,
    Private,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ParamMode {
    In,
    Inout,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRefSummary {
    pub name: String,
    pub type_args: Vec<HirGenericArg>,
    pub pointer: bool,
    /// Mutability of a pointer suffix: `T*` is mutable, `T ro*` is read-only.
    pub pointer_mutable: bool,
    /// Multi-element pointer suffix: `T[*]` / `T ro[*]`, as opposed to `T*`.
    pub pointer_many: bool,
    pub optional: bool,
    /// `Some(mutable)` for a slice `T[]` / `T ro[]`.
    pub slice: Option<bool>,
    /// `Some(len)` for a fixed-size array `T[N]`.
    pub array_len: Option<ArrayLenSummary>,
    /// `Some(elements)` for an anonymous product type `(T1, T2)`.
    pub tuple: Option<Vec<TypeRefSummary>>,
    /// `T in lo..=hi` bounds attached to this type reference, when the
    /// reference carries a range refinement.
    pub refinement: Option<TypeRefinementSummary>,
    /// RFC-0017 Phase 2 projected capability slice `I.{m1, m2}` attached to an
    /// interface type reference; `None` for an unprojected type.
    pub projected_methods: Option<Vec<String>>,
    /// RFC-0017 §2.3 explicit dynamic dispatch box `dyn I.{m1, m2}` (canonical
    /// `.rodata` vtable slicing; storable in value/owner positions).
    pub is_dyn: bool,
}

/// Range bounds of a `T in lo..=hi` refinement on a type reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRefinementSummary {
    pub lo: Option<HirExprId>,
    pub hi: Option<HirExprId>,
    /// `true` for `..=`, `false` for `..`.
    pub inclusive: bool,
    pub span: TextSpan,
}

/// A `where` condition reduced to the portable subset: integer literals
/// (including inlined `meta const` values), const-generic parameter indices,
/// and the operators the constant evaluator understands.
///
/// `HirExprId`s point into one module's expression arena, so an imported
/// signature cannot carry them; this form is self-contained instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhereExpr {
    Int(i128),
    Bool(bool),
    Param(u32),
    Unary {
        op: WhereUnaryOp,
        operand: Box<WhereExpr>,
    },
    Binary {
        op: WhereBinaryOp,
        lhs: Box<WhereExpr>,
        rhs: Box<WhereExpr>,
    },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum WhereUnaryOp {
    Neg,
    Not,
    BitNot,
}

/// The arithmetic/comparison/logical operators a portable `where` may use.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum WhereBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HirGenericArg {
    Type(TypeRefSummary),
    Int(i128),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrayLenSummary {
    Literal(u64),
    Expr { expr: HirExprId, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSig {
    pub name: SymId,
    pub mode: ParamMode,
    pub ty: TypeRefSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EffectRowSummary {
    pub allowed: BTreeSet<SymId>,
    pub forbidden: BTreeSet<SymId>,
}

/// RFC-0017 Phase 1 fail-closed effect realm expression, lowered losslessly
/// from the CST before sema resolves realm references into effect bitmasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealmExpr {
    Allow(BTreeSet<SymId>),
    Ref(SymId),
    Complement(Box<RealmExpr>),
    Intersect(Box<RealmExpr>, Box<RealmExpr>),
    Union(Box<RealmExpr>, Box<RealmExpr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealmDeclItem {
    pub name: SymId,
    pub visibility: Visibility,
    pub expr: RealmExpr,
    pub span: TextSpan,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TypeDeclKind {
    Struct,
    Class,
    LinearClass,
    Distinct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiverMode {
    Static,
    In,
    Inout,
    InoutFields(Vec<SymId>),
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantFieldSummary {
    pub name: Option<SymId>,
    pub ty: TypeRefSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDeclSummary {
    pub visibility: Visibility,
    pub name: SymId,
    pub ty: TypeRefSummary,
    pub forward: Option<Vec<TypeRefSummary>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParamSummary {
    pub name: SymId,
    pub bounds: Vec<SymId>,
    /// `Some(ty)` for a const generic parameter (`meta const N: usize`).
    pub meta_ty: Option<TypeRefSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariantSummary {
    pub name: SymId,
    pub fields: Vec<VariantFieldSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaConstSummary {
    pub name: SymId,
    pub visibility: Visibility,
    pub ty: TypeRefSummary,
    pub value_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceDeclSummary {
    pub name: SymId,
    pub visibility: Visibility,
    pub is_sealed: bool,
    pub methods: Vec<FuncSigItem>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDeclSummary {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub visibility: Visibility,
    pub generic_params: Vec<GenericParamSummary>,
    pub conforms_to: Vec<SymId>,
    pub fields: Vec<FieldDeclSummary>,
    pub methods: Vec<FuncSigItem>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDeclSummary {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing_ty: Option<TypeRefSummary>,
    pub common_fields: Vec<FieldDeclSummary>,
    pub variants: Vec<EnumVariantSummary>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitExprSummary {
    pub factors: Vec<(String, i8)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitDeclSummary {
    pub name: SymId,
    pub visibility: Visibility,
    pub affine: bool,
    pub backing: Option<TypeRefSummary>,
    pub expr: Option<UnitExprSummary>,
    pub delta_unit: Option<String>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportItemSummary {
    pub path: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternFuncItem {
    pub name: SymId,
    pub visibility: Visibility,
    pub abi: String,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: EffectRowSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeAliasItem {
    pub name: SymId,
    pub visibility: Visibility,
    pub target: TypeRefSummary,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncSigItem {
    pub name: SymId,
    pub is_operator: bool,
    pub operator: Option<crate::hir::BinaryOp>,
    pub is_symmetric: bool,
    pub is_commutative: bool,
    pub is_verify: bool,
    pub reject_reason: Option<String>,
    pub visibility: Visibility,
    pub generic_params: Vec<GenericParamSummary>,
    pub params: Vec<ParamSig>,
    pub ret_ty: Option<TypeRefSummary>,
    /// RFC-0016 Phase 1.5 DPS destination `-> (dst: Out)` on operator declarations.
    pub dps_dest: Option<(SymId, TypeRefSummary)>,
    pub effects: EffectRowSummary,
    pub is_raw: bool,
    pub profiles: ProfileSet,
    pub owner_type: Option<SymId>,
    pub receiver_mode: Option<ReceiverMode>,
    /// `where` conditions attached to the declaration, checked on instantiation.
    pub where_conds: Vec<HirExprId>,
    /// RFC-0017 Phase 1 fail-closed effect realm ceiling on this function.
    pub realm: Option<SymId>,
    /// RFC-0017 Phase 3 `held { realm R }` lease ceiling on this function.
    pub held_realm: Option<SymId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTree {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub imports: Vec<ImportItemSummary>,
    pub realms: Vec<RealmDeclItem>,
    pub types: Vec<TypeDeclSummary>,
    pub interfaces: Vec<InterfaceDeclSummary>,
    pub enums: Vec<EnumDeclSummary>,
    pub meta_consts: Vec<MetaConstSummary>,
    pub units: Vec<UnitDeclSummary>,
    pub functions: Vec<FuncSigItem>,
    pub extern_funcs: Vec<ExternFuncItem>,
    pub type_aliases: Vec<TypeAliasItem>,
    pub hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFuncSummary {
    pub name: SymId,
    pub params: Vec<TypeRefSummary>,
    pub ret_ty: Option<TypeRefSummary>,
    pub effects: EffectRowSummary,
    pub realm: Option<SymId>,
    pub held_realm: Option<SymId>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KriInterface {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub exported_functions: Vec<ExportFuncSummary>,
    pub exported_types: Vec<TypeDeclSummary>,
    pub exported_interfaces: Vec<InterfaceDeclSummary>,
    pub exported_enums: Vec<EnumDeclSummary>,
    pub exported_meta_consts: Vec<MetaConstSummary>,
    pub exported_units: Vec<UnitDeclSummary>,
    pub exported_extern_funcs: Vec<ExternFuncItem>,
    pub exported_type_aliases: Vec<TypeAliasItem>,
    pub transitive_effects: BTreeSet<SymId>,
    pub kri_hash: ContentHash,
}
