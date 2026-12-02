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
        *result.entry(unit.clone()).or_insert(0) += exponent * sign;
    }
    normalize_dims(&mut result);
    result
}

/// Replaces `TypeParam` occurrences with the supplied concrete arguments.
pub fn substitute_ty(ty: &Ty, args: &[Ty]) -> Ty {
    match ty {
        Ty::TypeParam { index, .. } => args
            .get(*index as usize)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        Ty::GenericApp { base, args: inner } => Ty::GenericApp {
            base: *base,
            args: inner.iter().map(|arg| substitute_ty(arg, args)).collect(),
        },
        Ty::Ptr { inner, mutable } => Ty::Ptr {
            inner: Box::new(substitute_ty(inner, args)),
            mutable: *mutable,
        },
        Ty::Option(inner) => Ty::Option(Box::new(substitute_ty(inner, args))),
        Ty::Array { elem, len } => Ty::Array {
            elem: Box::new(substitute_ty(elem, args)),
            len: *len,
        },
        Ty::Slice { elem, mutable } => Ty::Slice {
            elem: Box::new(substitute_ty(elem, args)),
            mutable: *mutable,
        },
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

pub fn substitute_fields(fields: &[(SymId, Ty)], args: &[Ty]) -> Vec<(SymId, Ty)> {
    fields
        .iter()
        .map(|(name, ty)| (*name, substitute_ty(ty, args)))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumInfo {
    pub name: SymId,
    pub visibility: Visibility,
    pub backing: Ty,
    pub variants: Vec<SymId>,
    pub span: TextSpan,
    /// Defining module for imported enums; `None` for locally declared ones.
    pub origin_module: Option<ModulePath>,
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
    TypeParam {
        index: u32,
        name: SymId,
        bounds: Vec<InterfaceKey>,
    },
    GenericApp {
        base: TypeId,
        args: Vec<Ty>,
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
    pub generic_params: Vec<(SymId, Vec<SymId>)>,
    pub signature: FunctionSignature,
    pub receiver_mode: Option<ReceiverMode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    pub func: HirFuncId,
    pub name: SymId,
    pub visibility: Visibility,
    pub owner_type: Option<SymId>,
    pub generic_params: Vec<(SymId, Vec<SymId>)>,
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
    pub interfaces: BTreeMap<SymId, InterfaceInfo>,
    pub instantiated_calls: BTreeMap<HirExprId, Vec<Ty>>,
    pub instantiated_types: BTreeMap<HirExprId, Vec<Ty>>,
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
            instantiated_calls: BTreeMap::new(),
            instantiated_types: BTreeMap::new(),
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
    pub(crate) generic_params: BTreeMap<SymId, Ty>,
}

impl FunctionInfo {
    pub(crate) fn substituted(&self, args: &[Ty]) -> FunctionInfo {
        FunctionInfo {
            params: self
                .params
                .iter()
                .map(|ty| substitute_ty(ty, args))
                .collect(),
            param_modes: self.param_modes.clone(),
            ret: substitute_ty(&self.ret, args),
            allowed: self.allowed.clone(),
            forbidden: self.forbidden.clone(),
            error_effects: self.error_effects.clone(),
            error_symbols: self.error_symbols.clone(),
            profiles: self.profiles,
            receiver_mode: self.receiver_mode.clone(),
            generic_params: BTreeMap::new(),
        }
    }
}
