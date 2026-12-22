//! Workspace-global type arena and monomorphization bookkeeping for Q5.
//!
//! `kor-sema` intentionally keeps per-module arenas and kor-db's Barrier-2
//! cache intact. Q5 needs an arena-independent view, so locally declared
//! types/enums are indexed once by `(module path, name)` and every local arena
//! slot maps to a [`GlobalTypeId`]/[`GlobalEnumId`]. [`MonoTy`] mirrors
//! `kor_sema::Ty` but only carries global ids, which keeps substituted generic
//! bodies valid no matter which module is being lowered.

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_hir::HirFuncId;
use kor_kir::KirTypeId;
use kor_sema::Ty;

use super::{FuncPlan, LowerError, WorkspaceModule};

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct GlobalTypeId(pub usize);

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct GlobalEnumId(pub usize);

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum MonoArrayLen {
    Concrete(u64),
    Param(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MonoArg {
    Ty(MonoTy),
    ConstInt(i128),
    /// Unresolved const generic parameter inside a generic body.
    Param(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MonoTy {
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
        inner: Box<MonoTy>,
        mutable: bool,
        many: bool,
    },
    Option(Box<MonoTy>),
    Array {
        elem: Box<MonoTy>,
        len: MonoArrayLen,
    },
    Slice {
        elem: Box<MonoTy>,
        mutable: bool,
    },
    Tuple(Vec<MonoTy>),
    Aggregate(GlobalTypeId),
    GenericApp {
        base: GlobalTypeId,
        args: Vec<MonoArg>,
    },
    Enum(GlobalEnumId),
    TypeParam(u32),
    Never,
}

#[derive(Debug, Clone)]
pub(super) struct GlobalMethodInfo {
    pub func_id: HirFuncId,
    pub owner_module_idx: usize,
}

#[derive(Debug, Clone)]
pub(super) struct GlobalTypeInfo {
    pub owner_module_idx: usize,
    pub name: SymId,
    pub name_text: String,
    pub generic_param_count: usize,
    pub fields: Vec<(SymId, MonoTy)>,
    pub methods: BTreeMap<SymId, GlobalMethodInfo>,
}

#[derive(Debug, Clone)]
pub(super) struct GlobalEnumInfo {
    pub name_text: String,
    pub backing_ty: MonoTy,
    pub variants: Vec<(SymId, Vec<MonoTy>)>,
    pub is_tagged_union: bool,
    pub variant_offsets: Vec<Vec<u32>>,
    pub size: u32,
    pub align: u32,
}

#[derive(Debug, Clone, Default)]
pub(super) struct GlobalLayout {
    pub size: u32,
    pub align: u32,
    pub field_offsets: Vec<u32>,
}

#[derive(Debug, Default)]
pub(super) struct GlobalTypeArena {
    pub types: Vec<GlobalTypeInfo>,
    pub enums: Vec<GlobalEnumInfo>,
    keys: BTreeMap<(String, SymId), GlobalTypeId>,
    enum_keys: BTreeMap<(String, SymId), GlobalEnumId>,
    local_types: Vec<Vec<Option<GlobalTypeId>>>,
    local_enums: Vec<Vec<Option<GlobalEnumId>>>,
    module_index: BTreeMap<String, usize>,
}

impl GlobalTypeArena {
    pub(super) fn build(modules: &[WorkspaceModule<'_>], interner: &Interner) -> GlobalTypeArena {
        let mut arena = GlobalTypeArena::default();
        let module_texts = modules
            .iter()
            .map(|module| module_path_text(module.typed.module_path.as_deref(), interner))
            .collect::<Vec<_>>();
        for (module_idx, text) in module_texts.iter().enumerate() {
            arena.module_index.insert(text.clone(), module_idx);
        }

        // Pass 1: index locally declared types/enums.
        for (module_idx, module) in modules.iter().enumerate() {
            let mut locals = Vec::new();
            for (id, info) in module.typed.types.iter() {
                if info.origin_module.is_some() {
                    locals.push(None);
                    continue;
                }
                let name_text = resolve(interner, info.name);
                let global = GlobalTypeId(arena.types.len());
                arena
                    .keys
                    .insert((module_texts[module_idx].clone(), info.name), global);
                arena.types.push(GlobalTypeInfo {
                    owner_module_idx: module_idx,
                    name: info.name,
                    name_text,
                    generic_param_count: info.generic_params.len(),
                    fields: Vec::new(),
                    methods: BTreeMap::new(),
                });
                debug_assert_eq!(id.into_usize(), locals.len());
                locals.push(Some(global));
            }
            arena.local_types.push(locals);

            let mut locals = Vec::new();
            for (id, info) in module.typed.enums.iter() {
                if info.origin_module.is_some() {
                    locals.push(None);
                    continue;
                }
                let name_text = resolve(interner, info.name);
                let global = GlobalEnumId(arena.enums.len());
                arena
                    .enum_keys
                    .insert((module_texts[module_idx].clone(), info.name), global);
                arena.enums.push(GlobalEnumInfo {
                    name_text,
                    backing_ty: MonoTy::U8,
                    variants: info
                        .variants
                        .iter()
                        .map(|variant| (variant.name, Vec::new()))
                        .collect(),
                    is_tagged_union: false,
                    variant_offsets: Vec::new(),
                    size: 1,
                    align: 1,
                });
                debug_assert_eq!(id.into_usize(), locals.len());
                locals.push(Some(global));
            }
            arena.local_enums.push(locals);
        }

        // Pass 2: resolve imported slots to their defining module's entry.
        for (module_idx, module) in modules.iter().enumerate() {
            for (id, info) in module.typed.types.iter() {
                let slot = id.into_usize();
                if info.origin_module.is_some() {
                    let origin = module_path_text(info.origin_module.as_deref(), interner);
                    if let Some(global) = arena.keys.get(&(origin, info.name)).copied() {
                        arena.local_types[module_idx][slot] = Some(global);
                    }
                }
            }
            for (id, info) in module.typed.enums.iter() {
                let slot = id.into_usize();
                if info.origin_module.is_some() {
                    let origin = module_path_text(info.origin_module.as_deref(), interner);
                    if let Some(global) = arena.enum_keys.get(&(origin, info.name)).copied() {
                        arena.local_enums[module_idx][slot] = Some(global);
                    }
                }
            }
        }

        // Pass 3: fill fields, backings and methods in global terms.
        for (module_idx, module) in modules.iter().enumerate() {
            arena.fill_module(module_idx, module);
        }
        arena
    }

    fn fill_module(&mut self, module_idx: usize, module: &WorkspaceModule<'_>) {
        for (id, info) in module.typed.types.iter() {
            if info.origin_module.is_some() {
                continue;
            }
            let Some(global) = self
                .local_types
                .get(module_idx)
                .and_then(|locals| locals.get(id.into_usize()))
                .copied()
                .flatten()
            else {
                continue;
            };
            let fields = info
                .fields
                .iter()
                .map(|(name, ty)| (*name, self.mono_of(module_idx, ty)))
                .collect::<Vec<_>>();
            self.types[global.0].fields = fields;
            let mut methods = BTreeMap::new();
            for function in &module.typed.functions {
                if function.owner_type != Some(info.name) {
                    continue;
                }
                methods.insert(
                    function.name,
                    GlobalMethodInfo {
                        func_id: function.func,
                        owner_module_idx: module_idx,
                    },
                );
            }
            self.types[global.0].methods = methods;
        }
        for (id, info) in module.typed.enums.iter() {
            if info.origin_module.is_some() {
                continue;
            }
            let Some(global) = self
                .local_enums
                .get(module_idx)
                .and_then(|locals| locals.get(id.into_usize()))
                .copied()
                .flatten()
            else {
                continue;
            };
            self.enums[global.0].backing_ty = self.mono_of(module_idx, &info.backing);
            self.enums[global.0].variants = info
                .variants
                .iter()
                .map(|variant| {
                    (
                        variant.name,
                        variant
                            .fields
                            .iter()
                            .map(|ty| self.mono_of(module_idx, ty))
                            .collect(),
                    )
                })
                .collect();
            self.enums[global.0].is_tagged_union = info.is_tagged_union();
            self.enums[global.0].variant_offsets = info.variant_offsets.clone();
            self.enums[global.0].size = info.size;
            self.enums[global.0].align = info.align;
        }
    }

    pub(super) fn mono_of(&self, module_idx: usize, ty: &Ty) -> MonoTy {
        match ty {
            Ty::Void => MonoTy::Void,
            Ty::Bool => MonoTy::Bool,
            Ty::I8 => MonoTy::I8,
            Ty::I16 => MonoTy::I16,
            Ty::I32 => MonoTy::I32,
            Ty::I64 => MonoTy::I64,
            Ty::U8 => MonoTy::U8,
            Ty::U16 => MonoTy::U16,
            Ty::U32 => MonoTy::U32,
            Ty::U64 => MonoTy::U64,
            Ty::I128 => MonoTy::I128,
            Ty::U128 => MonoTy::U128,
            Ty::Isize => MonoTy::Isize,
            Ty::Usize => MonoTy::Usize,
            Ty::F32 => MonoTy::F32,
            Ty::F64 => MonoTy::F64,
            Ty::Ptr {
                inner,
                mutable,
                many,
            } => MonoTy::Ptr {
                inner: Box::new(self.mono_of(module_idx, inner)),
                mutable: *mutable,
                many: *many,
            },
            Ty::Option(inner) => MonoTy::Option(Box::new(self.mono_of(module_idx, inner))),
            Ty::Array { elem, len } => MonoTy::Array {
                elem: Box::new(self.mono_of(module_idx, elem)),
                len: match len {
                    kor_sema::ArrayLen::Concrete(value) => MonoArrayLen::Concrete(*value),
                    kor_sema::ArrayLen::Param(index) => MonoArrayLen::Param(*index),
                },
            },
            Ty::Slice { elem, mutable } => MonoTy::Slice {
                elem: Box::new(self.mono_of(module_idx, elem)),
                mutable: *mutable,
            },
            Ty::Tuple(elements) => MonoTy::Tuple(
                elements
                    .iter()
                    .map(|element| self.mono_of(module_idx, element))
                    .collect(),
            ),
            Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
                self.mono_of(module_idx, backing)
            }
            Ty::Aggregate(id) => self
                .local_types
                .get(module_idx)
                .and_then(|locals| locals.get(id.into_usize()))
                .copied()
                .flatten()
                .map(MonoTy::Aggregate)
                .unwrap_or(MonoTy::Never),
            Ty::Enum(id) => {
                let Some(global) = self.mono_enum(module_idx, id.into_usize()) else {
                    return MonoTy::Never;
                };
                MonoTy::Enum(global)
            }
            Ty::GenericApp { base, args } => {
                let base_mono = self.mono_of(module_idx, &Ty::Aggregate(*base));
                let args = args
                    .iter()
                    .map(|arg| match arg {
                        kor_sema::GenericArgVal::Ty(ty) => {
                            MonoArg::Ty(self.mono_of(module_idx, ty))
                        }
                        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Int(value)) => {
                            MonoArg::ConstInt(*value)
                        }
                        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Param(index)) => {
                            MonoArg::Param(*index)
                        }
                        kor_sema::GenericArgVal::Const(
                            kor_sema::ConstVal::Bool(_) | kor_sema::ConstVal::Symbol(_),
                        ) => MonoArg::ConstInt(0),
                    })
                    .collect();
                match base_mono {
                    MonoTy::Aggregate(base) => MonoTy::GenericApp { base, args },
                    _ => MonoTy::Never,
                }
            }
            Ty::TypeParam { index, .. } => MonoTy::TypeParam(*index),
            Ty::Never => MonoTy::Never,
            Ty::Error => MonoTy::Never,
        }
    }

    /// Local enum slot to global enum id, for plan building.
    pub(super) fn mono_enum(&self, module_idx: usize, slot: usize) -> Option<GlobalEnumId> {
        self.local_enums
            .get(module_idx)?
            .get(slot)
            .copied()
            .flatten()
    }

    pub(super) fn type_info(&self, id: GlobalTypeId) -> Option<&GlobalTypeInfo> {
        self.types.get(id.0)
    }

    pub(super) fn module_idx(&self, module_text: &str) -> Option<usize> {
        self.module_index.get(module_text).copied()
    }

    pub(super) fn local_type_global(&self, module_idx: usize, slot: usize) -> Option<GlobalTypeId> {
        self.local_types.get(module_idx)?.get(slot)?.to_owned()
    }

    pub(super) fn generic_param_count(&self, module_idx: usize, slot: usize) -> usize {
        self.local_types
            .get(module_idx)
            .and_then(|locals| locals.get(slot))
            .and_then(|global| global.map(|id| self.types[id.0].generic_param_count))
            .unwrap_or(0)
    }

    /// Global type declared in `module_idx` under `name` (methods of generic types).
    pub(super) fn type_global_of(&self, module_idx: usize, name: SymId) -> Option<GlobalTypeId> {
        self.types
            .iter()
            .enumerate()
            .find(|(_, info)| info.owner_module_idx == module_idx && info.name == name)
            .map(|(index, _)| GlobalTypeId(index))
    }

    pub(super) fn enum_info(&self, id: GlobalEnumId) -> Option<&GlobalEnumInfo> {
        self.enums.get(id.0)
    }

    /// Field list of an aggregate-shaped type with generic arguments applied.
    pub(super) fn concrete_fields(&self, ty: &MonoTy) -> Option<Vec<(SymId, MonoTy)>> {
        match ty {
            MonoTy::Aggregate(id) => self.types.get(id.0).map(|info| info.fields.clone()),
            MonoTy::GenericApp { base, args } => self.types.get(base.0).map(|info| {
                info.fields
                    .iter()
                    .map(|(name, ty)| (*name, substitute_mono_ty(ty, args)))
                    .collect()
            }),
            _ => None,
        }
    }

    pub(super) fn layout_of(&self, ty: &MonoTy) -> Result<GlobalLayout, LowerError> {
        self.layout_of_depth(ty, 0)
    }

    fn layout_of_depth(&self, ty: &MonoTy, depth: u32) -> Result<GlobalLayout, LowerError> {
        if depth > 32 {
            return Err(LowerError::new("cyclic monomorphized layout"));
        }
        match ty {
            MonoTy::Aggregate(id) => {
                let info = self
                    .types
                    .get(id.0)
                    .ok_or_else(|| LowerError::new("unknown global type"))?;
                Ok(self.layout_fields(&info.fields, &[], depth)?)
            }
            MonoTy::GenericApp { base, args } => {
                let info = self
                    .types
                    .get(base.0)
                    .ok_or_else(|| LowerError::new("unknown generic base"))?;
                Ok(self.layout_fields(&info.fields, args, depth)?)
            }
            MonoTy::Tuple(elements) => {
                let mut offsets = Vec::with_capacity(elements.len());
                let mut offset = 0u32;
                let mut max_align = 1u32;
                for element in elements {
                    let (size, align) = self.size_align(element, &[], depth + 1)?;
                    offset = align_up(offset, align);
                    offsets.push(offset);
                    offset = offset.saturating_add(size);
                    max_align = max_align.max(align);
                }
                Ok(GlobalLayout {
                    size: align_up(offset, max_align),
                    align: max_align,
                    field_offsets: offsets,
                })
            }
            other => {
                let (size, align) = self.size_align(other, &[], depth)?;
                Ok(GlobalLayout {
                    size,
                    align,
                    field_offsets: Vec::new(),
                })
            }
        }
    }

    fn layout_fields(
        &self,
        fields: &[(SymId, MonoTy)],
        subst: &[MonoArg],
        depth: u32,
    ) -> Result<GlobalLayout, LowerError> {
        let mut offsets = Vec::with_capacity(fields.len());
        let mut offset = 0u32;
        let mut max_align = 1u32;
        for (_, ty) in fields {
            let concrete = substitute_mono_ty(ty, subst);
            let (size, align) = self.size_align(&concrete, &[], depth + 1)?;
            offset = align_up(offset, align);
            offsets.push(offset);
            offset = offset.saturating_add(size);
            max_align = max_align.max(align);
        }
        Ok(GlobalLayout {
            size: align_up(offset, max_align),
            align: max_align,
            field_offsets: offsets,
        })
    }

    fn size_align(
        &self,
        ty: &MonoTy,
        subst: &[MonoArg],
        depth: u32,
    ) -> Result<(u32, u32), LowerError> {
        let ty = substitute_mono_ty(ty, subst);
        if depth > 32 {
            return Err(LowerError::new("cyclic monomorphized layout"));
        }
        let result = match &ty {
            MonoTy::Bool | MonoTy::I8 | MonoTy::U8 => (1, 1),
            MonoTy::I16 | MonoTy::U16 => (2, 2),
            MonoTy::I32 | MonoTy::U32 | MonoTy::F32 => (4, 4),
            MonoTy::I64
            | MonoTy::U64
            | MonoTy::F64
            | MonoTy::Isize
            | MonoTy::Usize
            | MonoTy::Ptr { .. } => (8, 8),
            MonoTy::I128 | MonoTy::U128 => (16, 16),
            MonoTy::Option(inner) => {
                let (size, align) = self.size_align(inner, &[], depth + 1)?;
                (
                    align_up(align_up(1, align).saturating_add(size), align),
                    align,
                )
            }
            MonoTy::Array { elem, len } => {
                let (size, align) = self.size_align(elem, &[], depth + 1)?;
                let count = match len {
                    MonoArrayLen::Concrete(value) => u32::try_from(*value).unwrap_or(u32::MAX),
                    MonoArrayLen::Param(_) => 0,
                };
                (size.saturating_mul(count), align)
            }
            MonoTy::Slice { .. } => (16, 8),
            MonoTy::Tuple(elements) => {
                let mut offset = 0u32;
                let mut max_align = 1u32;
                for element in elements {
                    let (size, align) = self.size_align(element, &[], depth + 1)?;
                    offset = align_up(offset, align);
                    offset = offset.saturating_add(size);
                    max_align = max_align.max(align);
                }
                (align_up(offset, max_align), max_align)
            }
            MonoTy::Aggregate(_) | MonoTy::GenericApp { .. } => {
                let layout = self.layout_of_depth(&ty, depth + 1)?;
                (layout.size, layout.align)
            }
            MonoTy::Enum(id) => {
                let info = self
                    .enums
                    .get(id.0)
                    .ok_or_else(|| LowerError::new("unknown global enum"))?;
                if info.is_tagged_union {
                    (info.size, info.align)
                } else {
                    self.size_align(&info.backing_ty, &[], depth + 1)?
                }
            }
            MonoTy::TypeParam(_) | MonoTy::Void | MonoTy::Never => (0, 1),
        };
        Ok(result)
    }
}

pub(super) fn substitute_mono_ty(ty: &MonoTy, args: &[MonoArg]) -> MonoTy {
    match ty {
        MonoTy::TypeParam(index) => match args.get(*index as usize) {
            Some(MonoArg::Ty(ty)) => ty.clone(),
            _ => ty.clone(),
        },
        MonoTy::GenericApp { base, args: inner } => MonoTy::GenericApp {
            base: *base,
            args: inner
                .iter()
                .map(|arg| substitute_mono_arg(arg, args))
                .collect(),
        },
        MonoTy::Ptr {
            inner,
            mutable,
            many,
        } => MonoTy::Ptr {
            inner: Box::new(substitute_mono_ty(inner, args)),
            mutable: *mutable,
            many: *many,
        },
        MonoTy::Option(inner) => MonoTy::Option(Box::new(substitute_mono_ty(inner, args))),
        MonoTy::Array { elem, len } => MonoTy::Array {
            elem: Box::new(substitute_mono_ty(elem, args)),
            len: match len {
                MonoArrayLen::Param(index) => match args.get(*index as usize) {
                    Some(MonoArg::ConstInt(value)) => match u64::try_from(*value) {
                        Ok(value) => MonoArrayLen::Concrete(value),
                        Err(_) => *len,
                    },
                    _ => *len,
                },
                MonoArrayLen::Concrete(_) => *len,
            },
        },
        MonoTy::Slice { elem, mutable } => MonoTy::Slice {
            elem: Box::new(substitute_mono_ty(elem, args)),
            mutable: *mutable,
        },
        MonoTy::Tuple(elements) => MonoTy::Tuple(
            elements
                .iter()
                .map(|element| substitute_mono_ty(element, args))
                .collect(),
        ),
        _ => ty.clone(),
    }
}

fn substitute_mono_arg(arg: &MonoArg, args: &[MonoArg]) -> MonoArg {
    match arg {
        MonoArg::Ty(ty) => MonoArg::Ty(substitute_mono_ty(ty, args)),
        MonoArg::ConstInt(value) => MonoArg::ConstInt(*value),
        MonoArg::Param(index) => args
            .get(*index as usize)
            .cloned()
            .unwrap_or_else(|| arg.clone()),
    }
}

pub(super) fn mangle_mono_ty(ty: &MonoTy, arena: &GlobalTypeArena) -> String {
    match ty {
        MonoTy::Void => "void".into(),
        MonoTy::Bool => "bool".into(),
        MonoTy::I8 => "i8".into(),
        MonoTy::I16 => "i16".into(),
        MonoTy::I32 => "i32".into(),
        MonoTy::I64 => "i64".into(),
        MonoTy::U8 => "u8".into(),
        MonoTy::U16 => "u16".into(),
        MonoTy::U32 => "u32".into(),
        MonoTy::U64 => "u64".into(),
        MonoTy::I128 => "i128".into(),
        MonoTy::U128 => "u128".into(),
        MonoTy::Isize => "isize".into(),
        MonoTy::Usize => "usize".into(),
        MonoTy::F32 => "f32".into(),
        MonoTy::F64 => "f64".into(),
        MonoTy::Ptr { inner, many, .. } => format!(
            "{}_{}",
            if *many { "mptr" } else { "ptr" },
            mangle_mono_ty(inner, arena)
        ),
        MonoTy::Option(inner) => format!("opt_{}", mangle_mono_ty(inner, arena)),
        MonoTy::Array { elem, len } => {
            let len = match len {
                MonoArrayLen::Concrete(value) => value.to_string(),
                MonoArrayLen::Param(index) => format!("P{index}"),
            };
            format!("arr_{len}_{}", mangle_mono_ty(elem, arena))
        }
        MonoTy::Slice { elem, .. } => format!("slice_{}", mangle_mono_ty(elem, arena)),
        MonoTy::Tuple(elements) => format!(
            "tuple_{}",
            elements
                .iter()
                .map(|element| mangle_mono_ty(element, arena))
                .collect::<Vec<_>>()
                .join("_")
        ),
        MonoTy::Aggregate(id) => arena
            .type_info(*id)
            .map(|info| info.name_text.clone())
            .unwrap_or_else(|| format!("t{}", id.0)),
        MonoTy::GenericApp { base, args } => {
            let base_name = arena
                .type_info(*base)
                .map(|info| info.name_text.clone())
                .unwrap_or_else(|| format!("t{}", base.0));
            format!(
                "{base_name}__{}",
                args.iter()
                    .map(|arg| mangle_mono_arg(arg, arena))
                    .collect::<Vec<_>>()
                    .join("_")
            )
        }
        MonoTy::Enum(id) => arena
            .enum_info(*id)
            .map(|info| info.name_text.clone())
            .unwrap_or_else(|| format!("e{}", id.0)),
        MonoTy::TypeParam(index) => format!("T{index}"),
        MonoTy::Never => "never".into(),
    }
}

pub(super) fn mangle_mono_arg(arg: &MonoArg, arena: &GlobalTypeArena) -> String {
    match arg {
        MonoArg::Ty(ty) => mangle_mono_ty(ty, arena),
        MonoArg::ConstInt(value) => value.to_string(),
        MonoArg::Param(index) => format!("P{index}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct MonoCallKey {
    pub module_idx: usize,
    pub func_id: HirFuncId,
    pub subst: Vec<MonoArg>,
}

#[derive(Debug, Default)]
pub(super) struct MonoWorklist {
    queue: std::collections::VecDeque<MonoCallKey>,
    seen: std::collections::BTreeSet<MonoCallKey>,
}

impl MonoWorklist {
    pub(super) fn enqueue(&mut self, key: MonoCallKey) {
        if self.seen.insert(key.clone()) {
            self.queue.push_back(key);
        }
    }

    pub(super) fn pop(&mut self) -> Option<MonoCallKey> {
        self.queue.pop_front()
    }
}

#[derive(Debug, Clone)]
pub(super) struct MonoLambdaPlan {
    pub plan: FuncPlan,
}

#[derive(Debug, Default)]
pub(super) struct MonoRuntime {
    pub kir_structs: BTreeMap<String, KirTypeId>,
    pub kir_unions: BTreeMap<String, KirTypeId>,
    /// Concrete method plans so generic bodies can resolve method calls on
    /// materialized types workspace-wide.
    pub concrete_method_lambdas: BTreeMap<(GlobalTypeId, SymId), MonoLambdaPlan>,
    pub mono_lambdas: BTreeMap<MonoCallKey, MonoLambdaPlan>,
    pub worklist: MonoWorklist,
}

pub(super) fn module_path_text(path: Option<&[SymId]>, interner: &Interner) -> String {
    path.map(|symbols| {
        symbols
            .iter()
            .map(|symbol| resolve(interner, *symbol))
            .collect::<Vec<_>>()
            .join(".")
    })
    .unwrap_or_default()
}

fn resolve(interner: &Interner, symbol: SymId) -> String {
    interner.resolve(symbol, str::to_string)
}

fn align_up(value: u32, align: u32) -> u32 {
    let align = align.max(1);
    value.saturating_add(align - 1) / align * align
}
