//! Semantic type model and typed-module output shared across the checker.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, SymId, TextSpan};
use kor_hir::{HirExprId, HirFuncId, ParamMode, ProfileSet, ReceiverMode, Visibility};

use crate::layout::{TypeId, TypeInfo};

pub type EnumId = kor_base::Idx<EnumInfo>;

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
        *result.entry(unit.clone()).or_insert(0) += exponent * sign;
    }
    normalize_dims(&mut result);
    result
}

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
    Ptr {
        inner: Box<Ty>,
        mutable: bool,
    },
    Option(Box<Ty>),
    Array {
        elem: Box<Ty>,
        len: u64,
    },
    Slice {
        elem: Box<Ty>,
        mutable: bool,
    },
    Unit {
        backing: Box<Ty>,
        dims: BTreeMap<String, i8>,
    },
    AffineUnit {
        name: String,
        delta: BTreeMap<String, i8>,
        backing: Box<Ty>,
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
            Self::Isize => "isize",
            Self::Usize => "usize",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Ptr { .. } => "ptr",
            Self::Option(_) => "optional",
            Self::Array { .. } => "array",
            Self::Slice { .. } => "slice",
            Self::Unit { .. } => "unit",
            Self::AffineUnit { .. } => "affine unit",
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
    pub signature: FunctionSignature,
    pub receiver_mode: Option<ReceiverMode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    pub func: HirFuncId,
    pub name: SymId,
    pub visibility: Visibility,
    pub owner_type: Option<SymId>,
    pub receiver_mode: Option<ReceiverMode>,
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
    pub units: BTreeMap<String, Ty>,
    pub imported_functions: BTreeMap<SymId, ImportedFunction>,
    pub imported_methods: BTreeMap<(SymId, SymId), ImportedFunction>,
    pub module_functions: BTreeMap<(SymId, SymId), ImportedFunction>,
    pub module_aliases: BTreeSet<SymId>,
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
    pub(crate) params: Vec<Ty>,
    pub(crate) param_modes: Vec<ParamMode>,
    pub(crate) ret: Ty,
    pub(crate) allowed: BTreeSet<SymId>,
    pub(crate) forbidden: BTreeSet<SymId>,
    pub(crate) error_effects: Vec<EnumId>,
    pub(crate) error_symbols: BTreeSet<SymId>,
    pub(crate) profiles: ProfileSet,
    pub(crate) receiver_mode: Option<ReceiverMode>,
}
