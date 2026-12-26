//! Semantic type model and typed-module output shared across the checker.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, SymId, TextSpan};
use kor_hir::{HirExprId, HirFuncId, ParamMode, ProfileSet, ReceiverMode, Visibility};

use crate::layout::{TypeId, TypeInfo};

pub type EnumId = kor_base::Idx<EnumInfo>;
pub type InterfaceKey = SymId;
pub(crate) type ModulePath = Vec<SymId>;

pub(crate) fn normalize_dims(dims: &mut BTreeMap<String, i8>) {
    dims.retain(|_, exponent| *exponent != 0);
}

pub(crate) fn combine_dims(
    lhs: &BTreeMap<String, i8>,
    rhs: &BTreeMap<String, i8>,
    sign: i8,
) -> BTreeMap<String, i8> {
    let mut result = lhs.clone();
    for (unit, exponent) in rhs {
        let entry = result.entry(unit.clone()).or_insert(0);
        *entry = entry.saturating_add(exponent.saturating_mul(sign));
    }
    normalize_dims(&mut result);
    result
}

/// Compile-time value produced by the meta-const evaluator.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConstVal {
    Int(i128),
    Bool(bool),
    /// Enum-like compile-time tag (`.x86_64`, `.little`, `.Relaxed`, ...).
    Symbol(SymId),
    /// Const generic parameter index (e.g. `N`).
    Param(u32),
}

impl ConstVal {
    pub fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Symbol(_) | Self::Param(_) | Self::Bool(_) => None,
        }
    }
}

/// One resolved generic argument: a type or a compile-time constant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenericArgVal {
    Ty(Ty),
    Const(ConstVal),
}

impl GenericArgVal {
    pub fn ty(&self) -> Option<&Ty> {
        match self {
            Self::Ty(ty) => Some(ty),
            Self::Const(_) => None,
        }
    }
}

/// Length of a fixed-size array; const generic parameters substitute later.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ArrayLen {
    Concrete(u64),
    Param(u32),
}

/// One declared generic parameter of a type or function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenericParamInfo {
    Type { name: SymId, bounds: Vec<SymId> },
    MetaConst { name: SymId, ty: Ty },
}

impl GenericParamInfo {
    pub fn name(&self) -> SymId {
        match self {
            Self::Type { name, .. } | Self::MetaConst { name, .. } => *name,
        }
    }
}

/// Replaces `TypeParam` occurrences with the supplied concrete arguments.
pub fn substitute_ty(ty: &Ty, args: &[GenericArgVal]) -> Ty {
    match ty {
        Ty::TypeParam { index, .. } => args
            .get(*index as usize)
            .and_then(GenericArgVal::ty)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        Ty::GenericApp { base, args: inner } => Ty::GenericApp {
            base: *base,
            args: inner
                .iter()
                .map(|arg| substitute_generic_arg(arg, args))
                .collect(),
        },
        Ty::Ptr {
            inner,
            mutable,
            many,
        } => Ty::Ptr {
            inner: Box::new(substitute_ty(inner, args)),
            mutable: *mutable,
            many: *many,
        },
        Ty::Option(inner) => Ty::Option(Box::new(substitute_ty(inner, args))),
        Ty::Array { elem, len } => Ty::Array {
            elem: Box::new(substitute_ty(elem, args)),
            len: match len {
                ArrayLen::Param(index) => match args.get(*index as usize) {
                    Some(GenericArgVal::Const(ConstVal::Int(value))) => {
                        u64::try_from(*value).map_or(*len, ArrayLen::Concrete)
                    }
                    Some(GenericArgVal::Const(ConstVal::Param(param))) => ArrayLen::Param(*param),
                    _ => *len,
                },
                ArrayLen::Concrete(_) => *len,
            },
        },
        Ty::Slice { elem, mutable } => Ty::Slice {
            elem: Box::new(substitute_ty(elem, args)),
            mutable: *mutable,
        },
        Ty::Tuple(elements) => Ty::Tuple(
            elements
                .iter()
                .map(|element| substitute_ty(element, args))
                .collect(),
        ),
        Ty::Unit { backing, dims } => Ty::Unit {
            backing: Box::new(substitute_ty(backing, args)),
            dims: dims.clone(),
        },
        Ty::AffineUnit {
            name,
            delta,
            backing,
        } => Ty::AffineUnit {
            name: name.clone(),
            delta: delta.clone(),
            backing: Box::new(substitute_ty(backing, args)),
        },
        _ => ty.clone(),
    }
}

fn substitute_generic_arg(arg: &GenericArgVal, args: &[GenericArgVal]) -> GenericArgVal {
    match arg {
        GenericArgVal::Ty(ty) => GenericArgVal::Ty(substitute_ty(ty, args)),
        GenericArgVal::Const(ConstVal::Param(index)) => args
            .get(*index as usize)
            .filter(|arg| matches!(arg, GenericArgVal::Const(_)))
            .cloned()
            .unwrap_or_else(|| arg.clone()),
        GenericArgVal::Const(_) => arg.clone(),
    }
}

pub fn substitute_fields(fields: &[(SymId, Ty)], args: &[GenericArgVal]) -> Vec<(SymId, Ty)> {
    fields
        .iter()
        .map(|(name, ty)| (*name, substitute_ty(ty, args)))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariantInfo {
    pub name: SymId,
    pub fields: Vec<Ty>,
    pub field_names: Vec<Option<SymId>>,
    pub span: TextSpan,
}

impl EnumVariantInfo {
    pub fn field_index(&self, name: SymId) -> Option<usize> {
        self.field_names
            .iter()
            .position(|field| *field == Some(name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumInfo {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing: Ty,
    /// Fixed-offset fields shared by every variant (`common { ... }`).
    pub common_fields: Vec<(SymId, Ty)>,
    /// Absolute offsets of `common_fields`, parallel to the field list.
    pub common_offsets: Vec<u32>,
    pub variants: Vec<EnumVariantInfo>,
    pub span: TextSpan,
    /// Tagged-union payload offset; `None` for scalar enums.
    pub payload_offset: Option<u32>,
    /// Absolute-per-variant field offsets; empty for scalar enums.
    pub variant_offsets: Vec<Vec<u32>>,
    pub size: u32,
    pub align: u32,
    /// Defining module for imported enums; `None` for locally declared ones.
    pub origin_module: Option<ModulePath>,
}

impl EnumInfo {
    pub fn is_tagged_union(&self) -> bool {
        !self.common_fields.is_empty()
            || self
                .variants
                .iter()
                .any(|variant| !variant.fields.is_empty())
    }

    pub fn variant(&self, name: SymId) -> Option<(u32, &EnumVariantInfo)> {
        self.variants
            .iter()
            .enumerate()
            .find(|(_, variant)| variant.name == name)
            .map(|(index, variant)| (u32::try_from(index).unwrap_or(u32::MAX), variant))
    }

    pub fn common_field(&self, name: SymId) -> Option<&(SymId, Ty)> {
        self.common_fields.iter().find(|(field, _)| *field == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceMethodInfo {
    pub name: SymId,
    pub receiver_mode: Option<ReceiverMode>,
    pub signature: FunctionSignature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceInfo {
    pub name: SymId,
    pub visibility: Visibility,
    /// `sealed interface`: conformance is restricted to the defining module.
    pub is_sealed: bool,
    /// True when the interface was merged in from another module.
    pub is_external: bool,
    pub methods: Vec<InterfaceMethodInfo>,
}

impl InterfaceInfo {
    pub fn method(&self, name: SymId) -> Option<&InterfaceMethodInfo> {
        self.methods.iter().find(|method| method.name == name)
    }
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
    I128,
    U128,
    Isize,
    Usize,
    F32,
    F64,
    Ptr {
        inner: Box<Ty>,
        mutable: bool,
        many: bool,
    },
    Option(Box<Ty>),
    Array {
        elem: Box<Ty>,
        len: ArrayLen,
    },
    Slice {
        elem: Box<Ty>,
        mutable: bool,
    },
    Tuple(Vec<Ty>),
    Unit {
        backing: Box<Ty>,
        dims: BTreeMap<String, i8>,
    },
    AffineUnit {
        name: String,
        delta: BTreeMap<String, i8>,
        backing: Box<Ty>,
    },
    TypeParam {
        index: u32,
        name: SymId,
        bounds: Vec<InterfaceKey>,
        /// RFC-0017 Phase 2 projected capability slice methods: `Some` for a
        /// projected slice (possibly empty), `None` for an ordinary generic
        /// parameter.
        allowed_methods: Option<Vec<SymId>>,
    },
    GenericApp {
        base: TypeId,
        args: Vec<GenericArgVal>,
    },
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
                | Self::I128
                | Self::U128
                | Self::Isize
                | Self::Usize
        )
    }

    pub fn is_signed(&self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::I128 | Self::Isize
        )
    }

    /// The value range an integer type admits, `None` for everything else.
    /// `isize`/`usize` are 64-bit, matching the 8-byte layout in `layout.rs`.
    pub fn int_range(&self) -> Option<(i128, i128)> {
        match self {
            Self::I8 => Some((i8::MIN as i128, i8::MAX as i128)),
            Self::I16 => Some((i16::MIN as i128, i16::MAX as i128)),
            Self::I32 => Some((i32::MIN as i128, i32::MAX as i128)),
            Self::I64 | Self::Isize => Some((i64::MIN as i128, i64::MAX as i128)),
            Self::U8 => Some((0, u8::MAX as i128)),
            Self::U16 => Some((0, u16::MAX as i128)),
            Self::U32 => Some((0, u32::MAX as i128)),
            Self::U64 | Self::Usize => Some((0, u64::MAX as i128)),
            Self::I128 => Some((i128::MIN, i128::MAX)),
            // `ConstVal::Int` is an `i128`, so the evaluator cannot represent
            // the upper half of `u128` yet; the ceiling is honest, not silent.
            Self::U128 => Some((0, i128::MAX)),
            _ => None,
        }
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn option_inner(&self) -> Option<&Ty> {
        if let Self::Option(inner) = self {
            Some(inner)
        } else {
            None
        }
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
            Self::I128 => "i128",
            Self::U128 => "u128",
            Self::Isize => "isize",
            Self::Usize => "usize",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Ptr { .. } => "ptr",
            Self::Option(_) => "optional",
            Self::Array { .. } => "array",
            Self::Slice { .. } => "slice",
            Self::Tuple(_) => "tuple",
            Self::Unit { .. } => "unit",
            Self::AffineUnit { .. } => "affine unit",
            Self::TypeParam { .. } => "type parameter",
            Self::GenericApp { .. } => "generic type",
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
    pub param_names: Vec<SymId>,
    pub ret: Ty,
    pub allowed_effects: BTreeSet<SymId>,
    pub forbidden_effects: BTreeSet<SymId>,
    pub error_effects: Vec<EnumId>,
}

/// Constant range bounds of a `T in lo..=hi` refinement.
///
/// Bounds are resolved against the declaration's meta constants when the
/// signature is built, so the value keeps its meaning after import (an
/// `HirExprId` from another module's arena would not).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RefinementBounds {
    pub lo: Option<i128>,
    pub hi: Option<i128>,
    /// `true` for `..=`, `false` for `..`.
    pub inclusive: bool,
}

impl RefinementBounds {
    /// True when `value` provably falls outside the range.
    pub fn violates(&self, value: i128) -> bool {
        let above = match self.hi {
            Some(hi) if self.inclusive => value > hi,
            Some(hi) => value >= hi,
            None => false,
        };
        self.lo.is_some_and(|lo| value < lo) || above
    }

    pub fn is_empty(&self) -> bool {
        self.lo.is_none() && self.hi.is_none()
    }
}

/// A symbol identified by its defining module and declared name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedSymbol {
    pub module: String,
    pub name: SymId,
}

/// Remapped signature of a function imported from another module.
///
/// Type ids and enum ids refer to the importing module's arenas, and
/// `symbol`/`owner` identify the defining module for Q5 planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFunction {
    pub symbol: QualifiedSymbol,
    pub owner: Option<SymId>,
    pub generic_params: Vec<GenericParamInfo>,
    pub signature: FunctionSignature,
    /// Constant range refinements of the declared parameters, parallel to
    /// `signature.params`.
    pub param_refinements: Vec<Option<RefinementBounds>>,
    /// Portable `where` conditions, meaningful across modules.
    pub portable_where: Vec<kor_hir::WhereExpr>,
    pub receiver_mode: Option<ReceiverMode>,
    pub is_raw: bool,
    pub is_extern: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    pub func: HirFuncId,
    pub name: SymId,
    pub is_operator: bool,
    pub operator: Option<kor_hir::BinaryOp>,
    pub is_symmetric: bool,
    pub is_commutative: bool,
    pub is_verify: bool,
    pub reject_reason: Option<String>,
    /// Name of the `-> (dst: Out)` destination for DPS operators.
    pub dps_dest: Option<SymId>,
    pub visibility: Visibility,
    pub owner_type: Option<SymId>,
    pub generic_params: Vec<GenericParamInfo>,
    pub receiver_mode: Option<ReceiverMode>,
    pub signature: FunctionSignature,
    /// Constant range refinements of the declared parameters, parallel to
    /// `signature.params`.
    pub param_refinements: Vec<Option<RefinementBounds>>,
    /// Portable `where` conditions, meaningful across modules.
    pub portable_where: Vec<kor_hir::WhereExpr>,
    pub is_raw: bool,
    pub is_extern: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedExtern {
    pub name: SymId,
    pub symbol: String,
    pub abi: String,
    pub signature: FunctionSignature,
}

/// A module-level `meta const` with its resolved value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaConstValue {
    pub ty: Ty,
    pub value: ConstVal,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedTypeAlias {
    pub name: SymId,
    pub target: Ty,
    pub exported: bool,
    pub span: TextSpan,
}

/// A method synthesized by a `field: T forward IFace` clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardMethodInfo {
    pub field: SymId,
    pub field_ty: Ty,
}

#[derive(Debug, Clone)]
pub struct TypedModule {
    pub module_path: Option<Vec<SymId>>,
    pub profiles: ProfileSet,
    pub functions: Vec<TypedFunction>,
    pub expr_types: Vec<Ty>,
    pub types: Arena<TypeInfo>,
    pub enums: Arena<EnumInfo>,
    pub enum_ids: BTreeMap<SymId, EnumId>,
    pub units: BTreeMap<String, Ty>,
    pub imported_functions: BTreeMap<SymId, ImportedFunction>,
    pub imported_methods: BTreeMap<(SymId, SymId), ImportedFunction>,
    pub module_functions: BTreeMap<(SymId, SymId), ImportedFunction>,
    pub module_aliases: BTreeSet<SymId>,
    pub interfaces: BTreeMap<SymId, InterfaceInfo>,
    pub meta_consts: BTreeMap<SymId, MetaConstValue>,
    pub meta_refs: BTreeMap<HirExprId, ConstVal>,
    pub const_param_refs: BTreeMap<HirExprId, u32>,
    pub variant_calls: BTreeMap<HirExprId, (EnumId, u32)>,
    pub instantiated_calls: BTreeMap<HirExprId, Vec<GenericArgVal>>,
    pub instantiated_types: BTreeMap<HirExprId, Vec<GenericArgVal>>,
    pub externs: Vec<TypedExtern>,
    pub type_aliases: Vec<TypedTypeAlias>,
    pub module_type_aliases: BTreeMap<(SymId, SymId), Ty>,
    pub forward_methods: BTreeMap<(SymId, SymId), ForwardMethodInfo>,
    pub operator_functions: BTreeMap<String, SymId>,
    pub symmetric_operators: BTreeSet<String>,
    pub commutative_operators: BTreeSet<String>,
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
            units: BTreeMap::new(),
            imported_functions: BTreeMap::new(),
            imported_methods: BTreeMap::new(),
            module_functions: BTreeMap::new(),
            module_aliases: BTreeSet::new(),
            interfaces: BTreeMap::new(),
            meta_consts: BTreeMap::new(),
            meta_refs: BTreeMap::new(),
            const_param_refs: BTreeMap::new(),
            variant_calls: BTreeMap::new(),
            instantiated_calls: BTreeMap::new(),
            instantiated_types: BTreeMap::new(),
            externs: Vec::new(),
            type_aliases: Vec::new(),
            module_type_aliases: BTreeMap::new(),
            forward_methods: BTreeMap::new(),
            operator_functions: BTreeMap::new(),
            symmetric_operators: BTreeSet::new(),
            commutative_operators: BTreeSet::new(),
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
pub(crate) struct FunctionInfo {
    pub(crate) is_raw: bool,
    pub(crate) is_extern: bool,
    pub(crate) params: Vec<Ty>,
    pub(crate) param_modes: Vec<ParamMode>,
    pub(crate) param_names: Vec<SymId>,
    pub(crate) ret: Ty,
    pub(crate) allowed: BTreeSet<SymId>,
    pub(crate) forbidden: BTreeSet<SymId>,
    pub(crate) error_effects: Vec<EnumId>,
    pub(crate) error_symbols: BTreeSet<SymId>,
    pub(crate) profiles: ProfileSet,
    pub(crate) receiver_mode: Option<ReceiverMode>,
    pub(crate) generic_params: Vec<GenericParamInfo>,
    /// Constant range refinements of the parameters, parallel to `params`.
    pub(crate) param_refinements: Vec<Option<RefinementBounds>>,
    /// Portable `where` conditions, meaningful across modules.
    pub(crate) portable_where: Vec<kor_hir::WhereExpr>,
    /// `where` conditions attached to the declaration, checked on instantiation.
    pub(crate) where_conds: Vec<HirExprId>,
}

impl FunctionInfo {
    pub(crate) fn substituted(&self, args: &[GenericArgVal]) -> FunctionInfo {
        FunctionInfo {
            params: self
                .params
                .iter()
                .map(|ty| substitute_ty(ty, args))
                .collect(),
            param_modes: self.param_modes.clone(),
            param_names: self.param_names.clone(),
            ret: substitute_ty(&self.ret, args),
            allowed: self.allowed.clone(),
            forbidden: self.forbidden.clone(),
            error_effects: self.error_effects.clone(),
            error_symbols: self.error_symbols.clone(),
            profiles: self.profiles,
            receiver_mode: self.receiver_mode.clone(),
            generic_params: Vec::new(),
            param_refinements: self.param_refinements.clone(),
            portable_where: self.portable_where.clone(),
            where_conds: self.where_conds.clone(),
            is_raw: self.is_raw,
            is_extern: self.is_extern,
        }
    }
}
