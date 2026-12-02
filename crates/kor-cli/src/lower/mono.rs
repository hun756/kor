//! Workspace-global type arena and monomorphization bookkeeping for Q5.
//!
//! `kor-sema` intentionally keeps per-module arenas and kor-db's Barrier-2
//! cache intact. Q5 needs an arena-independent view, so locally declared
//! types/enums are indexed once by `(module path, name)` and every local arena
//! slot maps to a [`GlobalTypeId`]/[`GlobalEnumId`]. [`MonoTy`] mirrors
//! `kor_sema::Ty` but only carries global ids, which keeps substituted generic
//! bodies valid no matter which module is being lowered.

#![allow(dead_code)]

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_hir::{HirFuncId, ParamMode, ReceiverMode};
use kor_sema::{Ty, TypedModule};

use super::{LowerError, WorkspaceModule};

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlobalTypeId(pub usize);

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlobalEnumId(pub usize);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MonoTy {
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
        inner: Box<MonoTy>,
        mutable: bool,
    },
    Option(Box<MonoTy>),
    Array {
        elem: Box<MonoTy>,
        len: u64,
    },
    Slice {
        elem: Box<MonoTy>,
        mutable: bool,
    },
    Aggregate(GlobalTypeId),
    GenericApp {
        base: GlobalTypeId,
        args: Vec<MonoTy>,
    },
    Enum(GlobalEnumId),
    TypeParam(u32),
    Never,
}

#[derive(Debug, Clone)]
pub struct GlobalMethodInfo {
    pub func_id: HirFuncId,
    pub receiver_mode: Option<ReceiverMode>,
    pub owner_module_idx: usize,
    pub generic_params: usize,
    pub param_tys: Vec<MonoTy>,
    pub param_modes: Vec<ParamMode>,
    pub ret_ty: MonoTy,
    pub error_ty: Option<MonoTy>,
}

#[derive(Debug, Clone)]
pub struct GlobalTypeInfo {
    pub owner_module_idx: usize,
    pub owner_module_text: String,
    pub name: SymId,
    pub name_text: String,
    pub generic_param_count: usize,
    pub fields: Vec<(SymId, MonoTy)>,
    pub methods: BTreeMap<SymId, GlobalMethodInfo>,
}

#[derive(Debug, Clone)]
pub struct GlobalEnumInfo {
    pub owner_module_idx: usize,
    pub owner_module_text: String,
    pub name: SymId,
    pub name_text: String,
    pub backing_ty: MonoTy,
    pub variants: Vec<SymId>,
}

#[derive(Debug, Clone, Default)]
pub struct GlobalLayout {
    pub size: u32,
    pub align: u32,
    pub field_offsets: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct GlobalTypeArena {
    pub types: Vec<GlobalTypeInfo>,
    pub enums: Vec<GlobalEnumInfo>,
    keys: BTreeMap<(String, SymId), GlobalTypeId>,
    enum_keys: BTreeMap<(String, SymId), GlobalEnumId>,
    local_types: Vec<Vec<GlobalTypeId>>,
    local_enums: Vec<Vec<GlobalEnumId>>,
    interner_text: BTreeMap<SymId, String>,
}

impl GlobalTypeArena {
    pub fn build(modules: &[WorkspaceModule<'_>], interner: &Interner) -> GlobalTypeArena {
        let mut arena = GlobalTypeArena::default();
        let module_texts = modules
            .iter()
            .map(|module| module_path_text(module.typed.module_path.as_deref(), interner))
            .collect::<Vec<_>>();

        // Pass 1: index locally declared types/enums.
        for (module_idx, module) in modules.iter().enumerate() {
            let mut locals = Vec::new();
            for (id, info) in module.typed.types.iter() {
                if info.origin_module.is_some() {
                    locals.push(GlobalTypeId(usize::MAX));
                    continue;
                }
                let name_text = resolve(interner, info.name);
                let global = GlobalTypeId(arena.types.len());
                arena
                    .keys
                    .insert((module_texts[module_idx].clone(), info.name), global);
                arena.types.push(GlobalTypeInfo {
                    owner_module_idx: module_idx,
                    owner_module_text: module_texts[module_idx].clone(),
                    name: info.name,
                    name_text,
                    generic_param_count: info.generic_params.len(),
                    fields: Vec::new(),
                    methods: BTreeMap::new(),
                });
                debug_assert_eq!(id.into_usize(), locals.len());
                locals.push(global);
            }
            arena.local_types.push(locals);

            let mut locals = Vec::new();
            for (id, info) in module.typed.enums.iter() {
                if info.origin_module.is_some() {
                    locals.push(GlobalEnumId(usize::MAX));
                    continue;
                }
                let name_text = resolve(interner, info.name);
                let global = GlobalEnumId(arena.enums.len());
                arena
                    .enum_keys
                    .insert((module_texts[module_idx].clone(), info.name), global);
                arena.enums.push(GlobalEnumInfo {
                    owner_module_idx: module_idx,
                    owner_module_text: module_texts[module_idx].clone(),
                    name: info.name,
                    name_text,
                    backing_ty: MonoTy::U8,
                    variants: info.variants.clone(),
                });
                debug_assert_eq!(id.into_usize(), locals.len());
                locals.push(global);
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
                        arena.local_types[module_idx][slot] = global;
                    }
                }
            }
            for (id, info) in module.typed.enums.iter() {
                let slot = id.into_usize();
                if info.origin_module.is_some() {
                    let origin = module_path_text(info.origin_module.as_deref(), interner);
                    if let Some(global) = arena.enum_keys.get(&(origin, info.name)).copied() {
                        arena.local_enums[module_idx][slot] = global;
                    }
                }
            }
        }

        // Pass 3: fill fields, backings and methods in global terms.
        for module_idx in 0..modules.len() {
            arena.fill_module(module_idx, &modules[module_idx]);
        }
        arena
    }

    fn fill_module(&mut self, module_idx: usize, module: &WorkspaceModule<'_>) {
        for (id, info) in module.typed.types.iter() {
            if info.origin_module.is_some() {
                continue;
            }
            let global = self.local_types[module_idx][id.into_usize()];
            if global.0 == usize::MAX || global.0 >= self.types.len() {
                continue;
            }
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
                let error_ty = function
                    .signature
                    .error_effects
                    .first()
                    .and_then(|enum_id| module.typed.enums.get(*enum_id))
                    .map(|info| self.mono_of(module_idx, &info.backing));
                methods.insert(
                    function.name,
                    GlobalMethodInfo {
                        func_id: function.func,
                        receiver_mode: function.receiver_mode.clone(),
                        owner_module_idx: module_idx,
                        generic_params: function.generic_params.len(),
                        param_tys: function
                            .signature
                            .params
                            .iter()
                            .map(|ty| self.mono_of(module_idx, ty))
                            .collect(),
                        param_modes: function.signature.param_modes.clone(),
                        ret_ty: self.mono_of(module_idx, &function.signature.ret),
                        error_ty,
                    },
                );
            }
            self.types[global.0].methods = methods;
        }
        for (id, info) in module.typed.enums.iter() {
            if info.origin_module.is_some() {
                continue;
            }
            let global = self.local_enums[module_idx][id.into_usize()];
            if global.0 == usize::MAX || global.0 >= self.enums.len() {
                continue;
            }
            self.enums[global.0].backing_ty = self.mono_of(module_idx, &info.backing);
            self.enums[global.0].variants = info.variants.clone();
        }
    }

    pub fn mono_of(&self, module_idx: usize, ty: &Ty) -> MonoTy {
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
            Ty::Isize => MonoTy::Isize,
            Ty::Usize => MonoTy::Usize,
            Ty::F32 => MonoTy::F32,
            Ty::F64 => MonoTy::F64,
            Ty::Ptr { inner, mutable } => MonoTy::Ptr {
                inner: Box::new(self.mono_of(module_idx, inner)),
                mutable: *mutable,
            },
            Ty::Option(inner) => MonoTy::Option(Box::new(self.mono_of(module_idx, inner))),
            Ty::Array { elem, len } => MonoTy::Array {
                elem: Box::new(self.mono_of(module_idx, elem)),
                len: *len,
            },
            Ty::Slice { elem, mutable } => MonoTy::Slice {
                elem: Box::new(self.mono_of(module_idx, elem)),
                mutable: *mutable,
            },
            Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
                self.mono_of(module_idx, backing)
            }
            Ty::Aggregate(id) => {
                let global = self.local_types[module_idx][id.into_usize()];
                if global.0 == usize::MAX {
                    MonoTy::Never
                } else {
                    MonoTy::Aggregate(global)
                }
            }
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
                    .map(|arg| self.mono_of(module_idx, arg))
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

    fn mono_enum(&self, module_idx: usize, slot: usize) -> Option<GlobalEnumId> {
        let global = *self.local_enums.get(module_idx)?.get(slot)?;
        if global.0 == usize::MAX || global.0 >= self.enums.len() {
            None
        } else {
            Some(global)
        }
    }

    pub fn text(&self, symbol: SymId) -> Option<&str> {
        self.interner_text.get(&symbol).map(String::as_str)
    }

    pub fn type_info(&self, id: GlobalTypeId) -> Option<&GlobalTypeInfo> {
        self.types.get(id.0)
    }

    pub fn enum_info(&self, id: GlobalEnumId) -> Option<&GlobalEnumInfo> {
        self.enums.get(id.0)
    }

    pub fn layout_of(&self, ty: &MonoTy) -> Result<GlobalLayout, LowerError> {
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
                let fields = info.fields.clone();
                Ok(self.layout_fields(&fields, &[], depth)?)
            }
            MonoTy::GenericApp { base, args } => {
                let info = self
                    .types
                    .get(base.0)
                    .ok_or_else(|| LowerError::new("unknown generic base"))?;
                let fields = info.fields.clone();
                Ok(self.layout_fields(&fields, args, depth)?)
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
        subst: &[MonoTy],
        depth: u32,
    ) -> Result<GlobalLayout, LowerError> {
        let mut offsets = Vec::with_capacity(fields.len());
        let mut offset = 0u32;
        let mut max_align = 1u32;
        for (_, ty) in fields {
            let concrete = substitute_mono_ty(ty, subst);
            let (size, align) = self.size_align(&concrete, subst, depth + 1)?;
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
        subst: &[MonoTy],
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
            MonoTy::Option(inner) => {
                let (size, align) = self.size_align(inner, &[], depth + 1)?;
                (size.saturating_add(1), align)
            }
            MonoTy::Array { elem, len } => {
                let (size, align) = self.size_align(elem, &[], depth + 1)?;
                (
                    size.saturating_mul(u32::try_from(*len).unwrap_or(u32::MAX)),
                    align,
                )
            }
            MonoTy::Slice { .. } => (16, 8),
            MonoTy::Aggregate(_) | MonoTy::GenericApp { .. } => {
                let layout = self.layout_of_depth(&ty, depth + 1)?;
                (layout.size, layout.align)
            }
            MonoTy::Enum(id) => {
                let info = self
                    .enums
                    .get(id.0)
                    .ok_or_else(|| LowerError::new("unknown global enum"))?;
                self.size_align(&info.backing_ty, &[], depth + 1)?
            }
            MonoTy::TypeParam(_) | MonoTy::Void | MonoTy::Never => (0, 1),
        };
        Ok(result)
    }
}

pub fn substitute_mono_ty(ty: &MonoTy, args: &[MonoTy]) -> MonoTy {
    match ty {
        MonoTy::TypeParam(index) => args
            .get(*index as usize)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        MonoTy::GenericApp { base, args: inner } => MonoTy::GenericApp {
            base: *base,
            args: inner
                .iter()
                .map(|arg| substitute_mono_ty(arg, args))
                .collect(),
        },
        MonoTy::Ptr { inner, mutable } => MonoTy::Ptr {
            inner: Box::new(substitute_mono_ty(inner, args)),
            mutable: *mutable,
        },
        MonoTy::Option(inner) => MonoTy::Option(Box::new(substitute_mono_ty(inner, args))),
        MonoTy::Array { elem, len } => MonoTy::Array {
            elem: Box::new(substitute_mono_ty(elem, args)),
            len: *len,
        },
        MonoTy::Slice { elem, mutable } => MonoTy::Slice {
            elem: Box::new(substitute_mono_ty(elem, args)),
            mutable: *mutable,
        },
        _ => ty.clone(),
    }
}

pub fn mangle_mono_ty(ty: &MonoTy, arena: &GlobalTypeArena) -> String {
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
        MonoTy::Isize => "isize".into(),
        MonoTy::Usize => "usize".into(),
        MonoTy::F32 => "f32".into(),
        MonoTy::F64 => "f64".into(),
        MonoTy::Ptr { inner, .. } => format!("ptr_{}", mangle_mono_ty(inner, arena)),
        MonoTy::Option(inner) => format!("opt_{}", mangle_mono_ty(inner, arena)),
        MonoTy::Array { elem, len } => format!("arr_{len}_{}", mangle_mono_ty(elem, arena)),
        MonoTy::Slice { elem, .. } => format!("slice_{}", mangle_mono_ty(elem, arena)),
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
                    .map(|arg| mangle_mono_ty(arg, arena))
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonoCallKey {
    pub module_idx: usize,
    pub func_id: HirFuncId,
    pub subst: Vec<MonoTy>,
}

#[derive(Debug, Default)]
pub struct MonoWorklist {
    queue: std::collections::VecDeque<MonoCallKey>,
    seen: std::collections::BTreeSet<MonoCallKey>,
}

impl MonoWorklist {
    pub fn enqueue(&mut self, key: MonoCallKey) -> bool {
        if self.seen.insert(key.clone()) {
            self.queue.push_back(key);
            true
        } else {
            false
        }
    }

    pub fn pop(&mut self) -> Option<MonoCallKey> {
        self.queue.pop_front()
    }
}

pub fn module_path_text(path: Option<&[SymId]>, interner: &Interner) -> String {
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

#[allow(dead_code)]
fn typed_of<'a>(modules: &'a [WorkspaceModule<'a>], index: usize) -> &'a TypedModule {
    modules[index].typed
}
