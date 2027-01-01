//! Pure RVSDG-to-Cranelift lowering. No `unsafe` code lives here.

use std::collections::HashMap;

use cranelift_codegen::ir::{
    Block, FuncRef, Function, GlobalValue, InstBuilder, SigRef, Type, UserFuncName, Value,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use kor_kir::{
    KirDeltaId, KirExternId, KirLambda, KirLambdaId, KirNodeId, KirOp, KirRegionId, KirType,
    KirTypeId, KirValId, Omega,
};

use crate::CodegenError;

mod abi;
mod control;
mod ops;
mod signature;

use signature::{build_signature, build_signature_of};

pub(crate) struct LoweredFunction {
    pub lambda: KirLambdaId,
    pub function: Function,
}

/// Sprint 44 trap-report codes (mirror of kor1 `TRAP_*` meta consts in
/// sys/rt.kr; the runtime shim maps them to reason strings).
pub(crate) const TRAP_CODE_BOUNDS: u32 = 3;
pub(crate) const TRAP_CODE_OVERFLOW: u32 = 4;
pub(crate) const TRAP_CODE_DIV_ZERO: u32 = 5;

/// Lambdas that must use `CallConv::Tail`: every lambda containing a
/// `TailCall` node plus every lambda reachable as a tail-call target from
/// that set (closure). Cranelift's verifier requires both sides of a
/// `return_call` to carry the tail convention; all other lambdas keep the
/// target default (C ABI), so entry points called from Rust shims are
/// unaffected unless they themselves participate in tail calls.
pub(crate) fn tail_cc_set(omega: &Omega) -> std::collections::HashSet<usize> {
    // Entry points invoked through C shims (`main`, `kor_entry_main`) keep
    // the default convention: their TailCall nodes fall back to call+return
    // in the lowering, which is always available.
    let is_entry = |name: &str| name == "main" || name == "kor_entry_main";
    let mut set: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (lambda_id, lambda) in omega.lambdas.iter() {
            // Visit every region reachable from this lambda's root.
            let mut stack = vec![lambda.root_region];
            let mut visited: Vec<kor_kir::KirRegionId> = Vec::new();
            while let Some(region_id) = stack.pop() {
                if visited.contains(&region_id) {
                    continue;
                }
                visited.push(region_id);
                let Some(region) = omega.regions.get(region_id) else {
                    continue;
                };
                for node_id in &region.nodes {
                    let Some(node) = omega.nodes.get(*node_id) else {
                        continue;
                    };
                    match &node.op {
                        kor_kir::KirOp::TailCall { callee, .. } => {
                            if !is_entry(&lambda.name) && set.insert(lambda_id.into_usize()) {
                                changed = true;
                            }
                            let callee_is_entry = omega
                                .lambdas
                                .get(*callee)
                                .is_some_and(|target| is_entry(&target.name));
                            if !callee_is_entry && set.insert(callee.into_usize()) {
                                changed = true;
                            }
                        }
                        kor_kir::KirOp::Gamma { branches, .. } => {
                            stack.extend(branches.iter().copied());
                        }
                        kor_kir::KirOp::Theta { body, .. } => {
                            stack.push(*body);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    set
}

fn lambda_call_conv(
    default_conv: CallConv,
    tail_set: &std::collections::HashSet<usize>,
    lambda_id: KirLambdaId,
) -> CallConv {
    if tail_set.contains(&lambda_id.into_usize()) {
        CallConv::Tail
    } else {
        default_conv
    }
}

pub(crate) struct DeclareOut {
    pub func_ids: Vec<FuncId>,
    pub signatures: Vec<cranelift_codegen::ir::Signature>,
    pub tail_set: std::collections::HashSet<usize>,
}

/// Host FMA availability for `SimdFma` lowering. The x86 `has_fma`
/// setting lives in the ISA-specific flag group (not the shared
/// `settings::Flags` reachable from a generic `Module`), and this
/// backend only ever targets the host ISA, so std's runtime feature
/// detection is the same fact. False on targets without detection:
/// lowering falls back to `fmul`+`fadd` and can never panic in ISLE.
fn detect_fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("fma")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Sprint 40 Faz 0.1: declares and defines a Local dummy function
/// whose body traps. CGU modules slot this id for lambdas/externs
/// they never reference; an Import dummy would be an undefined symbol
/// at link time, and a trap body makes any accidental call loud
/// instead of silently wrong.
fn define_dummy_func<M: Module>(
    module: &mut M,
    name: &str,
    sig: &cranelift_codegen::ir::Signature,
) -> Result<FuncId, CodegenError> {
    let id = module
        .declare_function(name, Linkage::Local, sig)
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut function =
        Function::with_name_signature(UserFuncName::user(0, u32::MAX - 1), sig.clone());
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut function, &mut builder_context);
        let block = builder.create_block();
        builder.switch_to_block(block);
        builder
            .ins()
            .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
        builder.seal_block(block);
        builder.finalize();
    }
    let mut ctx = cranelift_codegen::Context::new();
    ctx.func = function;
    module
        .define_function(id, &mut ctx)
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    Ok(id)
}

/// Sprint 43: C-ABI export thunks synthesized by kor1 bind carry the
/// `__kabi_export__` marker in their lambda name; the suffix after the
/// last marker is the real C symbol. Thunks are declared `Export` with
/// the plain platform C calling convention (never the tail-call conv).
pub(crate) fn kabi_export_symbol(name: &str) -> Option<&str> {
    let marker = "__kabi_export__";
    let pos = name.rfind(marker)?;
    let suffix = &name[pos + marker.len()..];
    if suffix.is_empty()
        || !suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(suffix)
}

pub(crate) fn declare_lambdas<M: Module>(
    module: &mut M,
    omega: &Omega,
    own: Option<&std::collections::HashSet<usize>>,
    imports: Option<&std::collections::HashSet<usize>>,
    tail_set: &std::collections::HashSet<usize>,
) -> Result<DeclareOut, CodegenError> {
    let call_conv = module.isa().default_call_conv();
    let tail_set = tail_set.clone();
    let pointer_type = module.target_config().pointer_type();
    let mut ids = Vec::with_capacity(omega.lambdas.len());
    let mut signatures = Vec::with_capacity(omega.lambdas.len());
    // Sprint 40 Faz 0.1: in CGU mode, foreign lambdas the CGU never
    // calls are not declared at all (one shared dummy import takes
    // their slots; lowering only ever reads slots for called callees
    // and delta-reloc targets, which the caller includes in
    // `imports`). This turns 53 x 2015 declarations into own +
    // actually-referenced ones.
    // Sprint 43: C symbols claimed by `__kabi_export__` thunks. An
    // ordinary lambda whose own (entry-module, unmangled) name equals
    // a claimed symbol — the very kor func the thunk wraps — is
    // declared under a `<name>__kor_local` alias so the thunk alone
    // owns the C symbol; the alias is a pure function of the name, so
    // every CGU agrees on it.
    let kabi_syms: std::collections::HashSet<String> = omega
        .lambdas
        .iter()
        .map(|(_, lambda)| lambda.name.as_str())
        .filter_map(kabi_export_symbol)
        .map(str::to_string)
        .collect();
    let mut dummy_func: Option<FuncId> = None;
    let dummy_sig = cranelift_codegen::ir::Signature::new(call_conv);
    for (lambda_id, lambda) in omega.lambdas.iter() {
        let idx = lambda_id.into_usize();
        let kabi_sym = kabi_export_symbol(&lambda.name);
        let needed = match (own, imports) {
            (Some(own_set), Some(import_set)) => {
                own_set.contains(&idx) || import_set.contains(&idx)
            }
            _ => true,
        } || kabi_sym.is_some();
        if !needed {
            if dummy_func.is_none() {
                dummy_func = Some(define_dummy_func(
                    module,
                    "__kor_cgu_unused_9f3a",
                    &dummy_sig,
                )?);
            }
            if let Some(id) = dummy_func {
                ids.push(id);
            }
            signatures.push(dummy_sig.clone());
            continue;
        }
        let conv = if kabi_sym.is_some() {
            call_conv
        } else {
            lambda_call_conv(call_conv, &tail_set, lambda_id)
        };
        let signature = build_signature(omega, lambda, conv, pointer_type)?;
        let linkage = if kabi_sym.is_some() {
            Linkage::Export
        } else {
            match own {
                Some(own_set) if !own_set.contains(&idx) => Linkage::Import,
                _ => Linkage::Export,
            }
        };
        let decl_name: String = match kabi_sym {
            Some(sym) => sym.to_string(),
            None if kabi_syms.contains(&lambda.name) => format!("{}__kor_local", lambda.name),
            None => lambda.name.clone(),
        };
        let id = module
            .declare_function(&decl_name, linkage, &signature)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        ids.push(id);
        signatures.push(signature);
    }
    Ok(DeclareOut {
        func_ids: ids,
        signatures,
        tail_set,
    })
}

/// Backend memory intrinsics recognized by their synthetic KIR extern names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemIntrinsic {
    Copy,
    Move,
    Set,
}

pub(crate) fn mem_intrinsic_of(name: &str) -> Option<MemIntrinsic> {
    match name {
        "__kor_intrin_mem_copy" => Some(MemIntrinsic::Copy),
        "__kor_intrin_mem_move" => Some(MemIntrinsic::Move),
        "__kor_intrin_mem_set" => Some(MemIntrinsic::Set),
        _ => None,
    }
}

/// Wasm32 linear-memory intrinsics. Native lowering keeps the KBC valid
/// (unreachable on the native PAL path) by returning 0/-1 instead of
/// importing a host symbol.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WasmMemoryIntrinsic {
    Size,
    Grow,
}

pub(crate) fn wasm_memory_intrinsic_of(name: &str) -> Option<WasmMemoryIntrinsic> {
    match name {
        "__kor_intrin_wasm_memory_size" => Some(WasmMemoryIntrinsic::Size),
        "__kor_intrin_wasm_memory_grow" => Some(WasmMemoryIntrinsic::Grow),
        _ => None,
    }
}

/// Immutable catalog shared by all lowering workers (Sprint 32A): function
/// and data ids are allocated serially up front; workers import callees
/// lazily into each `Function` directly from this table (replicating
/// cranelift-module's default `declare_*_in_func` bodies), so lowering runs
/// fully parallel without touching the module.
pub(crate) struct LowerCatalog {
    func_ids: Vec<FuncId>,
    signatures: Vec<cranelift_codegen::ir::Signature>,
    frontend_config: cranelift_codegen::isa::TargetFrontendConfig,
    extern_ids: Vec<FuncId>,
    extern_signatures: Vec<cranelift_codegen::ir::Signature>,
    data_ids: Vec<cranelift_module::DataId>,
    clif_types: std::sync::Arc<HashMap<KirTypeId, Type>>,
    tail_set: std::collections::HashSet<usize>,
    pointer_type: Type,
    pointer_bits: u16,
    has_fma: bool,
    /// Sprint 44: `kor_rt_trap_at` import + per-lambda name data so
    /// backend traps can report `kor panic[T<code>]: ... in <fn>`.
    trap_extern: Option<FuncId>,
    trap_sig: cranelift_codegen::ir::Signature,
    /// WP10 (tags 100/101): imports for the runtime spin hint and thread
    /// yield. Declared only when the program actually contains the op, and
    /// shared with a front-end-declared PAL extern of the same name when one
    /// exists. Both are void/void, hence the single signature.
    pause_extern: Option<FuncId>,
    yield_extern: Option<FuncId>,
    runtime_void_sig: cranelift_codegen::ir::Signature,
    trap_names: Vec<Option<(cranelift_module::DataId, u32)>>,
    extern_lambda: Vec<Option<KirLambdaId>>,
    trap_lambda: Option<KirLambdaId>,
    err_alloc_extern: Option<FuncId>,
    err_alloc_sig: cranelift_codegen::ir::Signature,
}

/// Returns the aggregate pointee when `ty` is a pointer to a struct or
/// tagged union, which is how aggregate values (including struct error
/// payloads) travel through KIR.
pub(crate) fn aggregate_pointee(omega: &Omega, ty: KirTypeId) -> Option<KirTypeId> {
    let Some(KirType::Ptr { pointee, .. }) = omega.types.get(ty) else {
        return None;
    };
    match omega.types.get(*pointee) {
        Some(KirType::Struct { .. } | KirType::TaggedUnion { .. }) => Some(*pointee),
        _ => None,
    }
}

/// True when any `ResultErr` carries an aggregate error payload. Those
/// payloads are built in a stack slot in the throwing frame, so the backend
/// must copy them to stable storage before returning the Result pointer.
pub(crate) fn result_err_needs_heap(omega: &Omega) -> bool {
    for (_, node) in omega.nodes.iter() {
        if let KirOp::ResultErr { result_ty, .. } = node.op
            && let Some(KirType::Result { err, .. }) = omega.types.get(result_ty)
            && aggregate_pointee(omega, *err).is_some()
        {
            return true;
        }
    }
    false
}

fn lower_one(
    omega: &Omega,
    catalog: &LowerCatalog,
    lambda_id: KirLambdaId,
    lambda: &KirLambda,
) -> Result<LoweredFunction, CodegenError> {
    let signature = catalog
        .signatures
        .get(lambda_id.into_usize())
        .cloned()
        .ok_or_else(|| CodegenError::CraneliftError("missing lambda signature".into()))?;
    let mut function =
        Function::with_name_signature(UserFuncName::user(0, lambda_id.raw_u32()), signature);
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut function, &mut builder_context);
        let mut lowerer = FunctionLowerer {
            omega,
            builder: &mut builder,
            values: HashMap::new(),
            catalog,
            func_refs: HashMap::new(),
            extern_refs: HashMap::new(),
            data_refs: HashMap::new(),
            sig_refs: HashMap::new(),
            tail_lambdas: &catalog.tail_set,
            frontend_config: catalog.frontend_config,
            pointer_type: catalog.pointer_type,
            pointer_bits: catalog.pointer_bits,
            clif_types: &catalog.clif_types,
            cur_lambda: lambda_id.into_usize(),
            trap_ref: None,
            pause_ref: None,
            yield_ref: None,
            err_alloc_ref: None,
            sret_ptr: None,
        };
        lowerer.lower_lambda(lambda)?;
        builder.seal_all_blocks();
        builder.finalize();
    }
    if let Ok(want) = std::env::var("KOR_DUMP_CLIF")
        && !want.is_empty()
        && lambda.name.contains(&want)
    {
        eprintln!("{function}");
    }
    Ok(LoweredFunction {
        lambda: lambda_id,
        function,
    })
}

/// Sprint 40 Faz 0.1: the KirType→CLIF type map, built once per
/// program instead of once per CGU.
pub(crate) fn build_clif_types(
    omega: &Omega,
    pointer_type: Type,
) -> std::sync::Arc<HashMap<KirTypeId, Type>> {
    let mut clif_types = HashMap::new();
    for (ty_id, _) in omega.types.iter() {
        if let Ok(Some(clif)) = signature::clif_type(omega, ty_id, pointer_type) {
            clif_types.insert(ty_id, clif);
        }
    }
    std::sync::Arc::new(clif_types)
}

/// Optional CGU-mode narrowing for [`lower_module`] (Sprint 40):
/// `only` restricts lowered lambdas, the sets trim which externs /
/// foreign deltas get real declarations, and `clif_types` reuses the
/// once-per-program type map. All-`None` is the legacy full lowering.
#[derive(Default)]
pub(crate) struct LowerOptions<'a> {
    pub only: Option<&'a [usize]>,
    pub data_owned: Option<&'a std::collections::HashSet<usize>>,
    pub extern_only: Option<&'a std::collections::HashSet<usize>>,
    pub data_imports: Option<&'a std::collections::HashSet<usize>>,
    pub clif_types: Option<std::sync::Arc<HashMap<KirTypeId, Type>>>,
}

pub(crate) fn lower_module<M: Module>(
    module: &mut M,
    omega: &Omega,
    func_ids: &[FuncId],
    signatures: &[cranelift_codegen::ir::Signature],
    tail_set: &std::collections::HashSet<usize>,
    options: &LowerOptions<'_>,
) -> Result<Vec<LoweredFunction>, CodegenError> {
    let only = options.only;
    let data_owned = options.data_owned;
    let extern_only = options.extern_only;
    let data_imports = options.data_imports;
    let clif_types_in = options.clif_types.clone();
    if func_ids.len() != omega.lambdas.len() {
        return Err(CodegenError::CraneliftError(
            "function id table does not match lambda count".into(),
        ));
    }
    let call_conv = module.isa().default_call_conv();
    let frontend_config = module.target_config();
    let pointer_type = frontend_config.pointer_type();
    let pointer_bits = u16::try_from(pointer_type.bytes().saturating_mul(8)).unwrap_or(64);
    let mut lambda_by_name: HashMap<&str, KirLambdaId> = HashMap::new();
    for (lambda_id, lambda) in omega.lambdas.iter() {
        lambda_by_name
            .entry(lambda.name.as_str())
            .or_insert(lambda_id);
    }
    let trap_lambda = lambda_by_name.get("rt_panic__trapAtR").copied();
    let mut extern_ids = Vec::with_capacity(omega.externs.len());
    let mut extern_signatures = Vec::with_capacity(omega.externs.len());
    let mut extern_lambda: Vec<Option<KirLambdaId>> = Vec::with_capacity(omega.externs.len());
    // WP10: the real (non-dummy) declarations, keyed by symbol. A runtime
    // helper import reuses one of these instead of declaring the same symbol
    // twice, which cranelift-module rejects as a name conflict.
    let mut extern_decls: HashMap<String, (FuncId, cranelift_codegen::ir::Signature)> =
        HashMap::new();
    // Sprint 40 Faz 0.1: in CGU mode only externs the CGU actually
    // calls are declared; the rest share one dummy import slot.
    let mut dummy_extern: Option<FuncId> = None;
    let dummy_sig = cranelift_codegen::ir::Signature::new(call_conv);
    for (extern_id, extern_func) in omega.externs.iter() {
        let idx = extern_id.into_usize();
        if let Some(&lambda_id) = lambda_by_name.get(extern_func.name.as_str()) {
            if dummy_extern.is_none() {
                dummy_extern = Some(define_dummy_func(
                    module,
                    "__kor_cgu_unused_extern_9f3a",
                    &dummy_sig,
                )?);
            }
            if let Some(id) = dummy_extern {
                extern_ids.push(id);
            }
            extern_signatures.push(dummy_sig.clone());
            extern_lambda.push(Some(lambda_id));
            continue;
        }
        extern_lambda.push(None);
        if mem_intrinsic_of(&extern_func.name).is_some()
            || wasm_memory_intrinsic_of(&extern_func.name).is_some()
        {
            if dummy_extern.is_none() {
                dummy_extern = Some(define_dummy_func(
                    module,
                    "__kor_intrinsic_dummy_9f3a",
                    &dummy_sig,
                )?);
            }
            if let Some(id) = dummy_extern {
                extern_ids.push(id);
            }
            extern_signatures.push(dummy_sig.clone());
            continue;
        }
        if let Some(only_set) = extern_only
            && !only_set.contains(&idx)
        {
            if dummy_extern.is_none() {
                dummy_extern = Some(define_dummy_func(
                    module,
                    "__kor_cgu_unused_extern_9f3a",
                    &dummy_sig,
                )?);
            }
            if let Some(id) = dummy_extern {
                extern_ids.push(id);
            }
            extern_signatures.push(dummy_sig.clone());
            continue;
        }
        let signature = build_signature_of(omega, extern_func.sig, call_conv, pointer_type)?;
        let symbol_name = if trap_lambda.is_none() {
            match extern_func.name.as_str() {
                "rt_panic__trapAtR" => "kor_rt_trap_at",
                "rt_panic__trapIfR" => "kor_rt_trap_if",
                "rt_panic__trapIf2" => "kor_rt_trap_if2",
                _ => extern_func.name.as_str(),
            }
        } else {
            extern_func.name.as_str()
        };
        let id = module
            .declare_function(symbol_name, Linkage::Import, &signature)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        extern_ids.push(id);
        extern_signatures.push(signature.clone());
        extern_decls.insert(symbol_name.to_string(), (id, signature));
    }
    let mut data_ids = Vec::with_capacity(omega.deltas.len());
    // Sprint 40 Faz 0.1: foreign deltas the CGU never references share
    // one dummy data slot instead of an Import declaration each.
    let mut dummy_data: Option<cranelift_module::DataId> = None;
    for (delta_id, delta) in omega.deltas.iter() {
        let didx = delta_id.into_usize();
        let owned_here = match data_owned {
            Some(owned) => owned.contains(&didx),
            None => true,
        };
        if !owned_here {
            if let Some(imports_set) = data_imports
                && !imports_set.contains(&didx)
            {
                if dummy_data.is_none() {
                    let id = module
                        .declare_data("__kor_cgu_unused_data_9f3a", Linkage::Local, false, false)
                        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
                    let mut description = DataDescription::new();
                    description.define(vec![0u8].into_boxed_slice());
                    module
                        .define_data(id, &description)
                        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
                    dummy_data = Some(id);
                }
                if let Some(id) = dummy_data {
                    data_ids.push(id);
                }
                continue;
            }
            let pal_state_import = delta.bytes.starts_with(b"__kor_pal_state_v1__");
            let id = module
                .declare_data(
                    &delta.name,
                    Linkage::Import,
                    delta.writable || pal_state_import,
                    false,
                )
                .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
            let _ = pal_state_import;
            data_ids.push(id);
            continue;
        }
        let linkage = if data_owned.is_some() {
            Linkage::Export
        } else {
            Linkage::Local
        };
        let pal_state = delta.bytes.starts_with(b"__kor_pal_state_v1__");
        let id = module
            .declare_data(&delta.name, linkage, delta.writable || pal_state, false)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        let mut description = DataDescription::new();
        // The PAL state marker string is only a compile-time sentinel: the
        // linked buffer starts zeroed and is mutated at runtime (argv/TLS
        // slots). Defining the literal text would poison offsets 0/8/16.
        let initial_bytes = if pal_state {
            vec![0u8; delta.bytes.len()].into_boxed_slice()
        } else {
            delta.bytes.clone().into_boxed_slice()
        };
        description.define(initial_bytes);
        if delta.align > 1 && delta.align.is_power_of_two() {
            let align = if pal_state {
                delta.align.max(16)
            } else {
                delta.align
            };
            description.set_align(u64::from(align));
        } else if pal_state {
            description.set_align(16);
        }
        for (offset, lambda) in &delta.relocs {
            let Some(func_id) = func_ids.get(lambda.into_usize()) else {
                return Err(CodegenError::CraneliftError(
                    "delta relocation references an unknown lambda".into(),
                ));
            };
            let func_ref = module.declare_func_in_data(*func_id, &mut description);
            description.write_function_addr(*offset, func_ref);
        }
        module
            .define_data(id, &description)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        data_ids.push(id);
    }
    // Sprint 44: trap-report support — one Import declaration plus a
    // Local rodata blob per lowered lambda carrying its readable name.
    let mut trap_sig = cranelift_codegen::ir::Signature::new(call_conv);
    trap_sig.params.push(cranelift_codegen::ir::AbiParam::new(
        cranelift_codegen::ir::types::I32,
    ));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    trap_sig.params.push(cranelift_codegen::ir::AbiParam::new(
        cranelift_codegen::ir::types::I32,
    ));
    trap_sig.params.push(cranelift_codegen::ir::AbiParam::new(
        cranelift_codegen::ir::types::I32,
    ));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    trap_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    let trap_extern = if trap_lambda.is_some() {
        None
    } else {
        module
            .declare_function("kor_rt_trap_at", Linkage::Import, &trap_sig)
            .ok()
    };
    // WP10 tags 100/101: `CpuPause`/`ThreadYield` reach the runtime through
    // fixed symbols the front end never declares as KIR externs, so whether
    // the import is needed is decided by scanning the program's nodes.
    let mut needs_pause = false;
    let mut needs_yield = false;
    for (_, node) in omega.nodes.iter() {
        match node.op {
            KirOp::CpuPause { .. } => needs_pause = true,
            KirOp::ThreadYield { .. } => needs_yield = true,
            _ => {}
        }
        if needs_pause && needs_yield {
            break;
        }
    }
    let runtime_void_sig = cranelift_codegen::ir::Signature::new(call_conv);
    let pause_extern = if needs_pause {
        Some(runtime_helper_import(
            module,
            "__kor_pal_cpu_pause",
            &runtime_void_sig,
            &extern_decls,
        )?)
    } else {
        None
    };
    let yield_extern = if needs_yield {
        Some(runtime_helper_import(
            module,
            "__kor_pal_thread_yield",
            &runtime_void_sig,
            &extern_decls,
        )?)
    } else {
        None
    };
    let mut err_alloc_sig = cranelift_codegen::ir::Signature::new(call_conv);
    err_alloc_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    err_alloc_sig
        .params
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    err_alloc_sig
        .returns
        .push(cranelift_codegen::ir::AbiParam::new(pointer_type));
    let err_alloc_extern = if result_err_needs_heap(omega) {
        Some(runtime_helper_import(
            module,
            "kor_rt_alloc",
            &err_alloc_sig,
            &extern_decls,
        )?)
    } else {
        None
    };
    let mut trap_names: Vec<Option<(cranelift_module::DataId, u32)>> =
        vec![None; omega.lambdas.len()];
    {
        let lambda_refs: Vec<(KirLambdaId, &KirLambda)> = omega.lambdas.iter().collect();
        let wanted: Vec<usize> = match only {
            Some(list) => list.to_vec(),
            None => (0..omega.lambdas.len()).collect(),
        };
        for index in wanted {
            let Some(&(_, lambda)) = lambda_refs.get(index) else {
                continue;
            };
            let data_name = format!("__kor_trap_fn_{index}");
            if let Ok(data_id) = module.declare_data(&data_name, Linkage::Local, false, false) {
                let mut description = DataDescription::new();
                description.define(lambda.name.as_bytes().to_vec().into_boxed_slice());
                if module.define_data(data_id, &description).is_ok() {
                    trap_names[index] = Some((data_id, lambda.name.len() as u32));
                }
            }
        }
    }
    let clif_types = clif_types_in.unwrap_or_else(|| build_clif_types(omega, pointer_type));
    let catalog = LowerCatalog {
        func_ids: func_ids.to_vec(),
        signatures: signatures.to_vec(),
        frontend_config,
        extern_ids,
        extern_signatures,
        data_ids,
        clif_types,
        tail_set: tail_set.clone(),
        pointer_type,
        pointer_bits,
        has_fma: detect_fma(),
        trap_extern,
        trap_sig,
        pause_extern,
        yield_extern,
        runtime_void_sig,
        trap_names,
        extern_lambda,
        trap_lambda,
        err_alloc_extern,
        err_alloc_sig,
    };

    let mut indices: Vec<usize> = match only {
        Some(only) => only.to_vec(),
        None => (0..omega.lambdas.len()).collect(),
    };
    let threads = compile_threads(indices.len());
    if threads <= 1 {
        let mut lowered = Vec::with_capacity(indices.len());
        let lambda_refs: Vec<(KirLambdaId, &KirLambda)> = omega.lambdas.iter().collect();
        for &index in &indices {
            let (lambda_id, lambda) = lambda_refs[index];
            lowered.push(lower_one(omega, &catalog, lambda_id, lambda)?);
        }
        return Ok(lowered);
    }
    let lambda_refs: Vec<(KirLambdaId, &KirLambda)> = omega.lambdas.iter().collect();
    // split_chunks drains `indices`; keep the collect order aside.
    let collect_order = indices.clone();
    let mut chunks = split_chunks(&mut indices, threads);
    let mut slots: Vec<Option<Result<LoweredFunction, CodegenError>>> =
        (0..omega.lambdas.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in &mut chunks {
            handles.push(scope.spawn(|| {
                let mut out: Vec<(usize, Result<LoweredFunction, CodegenError>)> =
                    Vec::with_capacity(chunk.len());
                for &index in chunk.iter() {
                    let (lambda_id, lambda) = lambda_refs[index];
                    out.push((index, lower_one(omega, &catalog, lambda_id, lambda)));
                }
                out
            }));
        }
        for handle in handles {
            match handle.join() {
                Ok(part) => {
                    for (index, result) in part {
                        slots[index] = Some(result);
                    }
                }
                Err(_) => {
                    // Leave the chunk's slots empty; reported below as a panic error
                    // at the first missing index.
                }
            }
        }
    });
    let mut lowered = Vec::with_capacity(collect_order.len());
    for &index in &collect_order {
        match slots[index].take() {
            Some(Ok(function)) => lowered.push(function),
            Some(Err(error)) => return Err(error),
            None => {
                return Err(CodegenError::CraneliftError(
                    "lowering thread panicked".into(),
                ));
            }
        }
    }
    Ok(lowered)
}

const PARALLEL_MIN_FUNCTIONS: usize = 16;

/// Worker count for parallel verification/compilation. Defaults to the
/// available parallelism; `KOR_COMPILE_THREADS` overrides it (benchmarks
/// use it to force the serial path). Small modules always stay serial.
pub(crate) fn compile_threads(total: usize) -> usize {
    if total < PARALLEL_MIN_FUNCTIONS {
        return 1;
    }
    let cap = std::thread::available_parallelism().map_or(1, usize::from);
    let wanted = std::env::var("KOR_COMPILE_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(cap);
    wanted.clamp(1, cap).min(total).max(1)
}

fn split_chunks<T>(items: &mut Vec<T>, threads: usize) -> Vec<Vec<T>> {
    if threads <= 1 || items.is_empty() {
        return vec![std::mem::take(items)];
    }
    let chunk_size = items.len().div_ceil(threads);
    let mut chunks = Vec::new();
    while !items.is_empty() {
        let count = chunk_size.min(items.len());
        chunks.push(items.drain(..count).collect());
    }
    chunks
}

/// Sprint 40 Faz 0.1: the CLIF verifier is a debug/test aid. IR that
/// passed `kor_kir::verify_module` does not need it again on the
/// production path (53 CGUs re-verified serially cost ~5 s), so it runs
/// only under `KOR_VERIFY_CLIF=1` or in debug builds.
fn clif_verify_enabled() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    std::env::var_os("KOR_VERIFY_CLIF").is_some_and(|value| value != "0")
}

/// Runs Cranelift's CLIF verifier on every lowered function before machine
/// lowering, naming the failing lambda and its IR in the error. With at
/// least [`PARALLEL_MIN_FUNCTIONS`] functions the work is spread over
/// scoped worker threads; the lowered order (and the first reported
/// error) is identical to the serial path.
pub(crate) fn verify_lowered(
    omega: &Omega,
    lowered: &mut Vec<LoweredFunction>,
    isa: &dyn cranelift_codegen::isa::TargetIsa,
) -> Result<(), CodegenError> {
    if !clif_verify_enabled() {
        return Ok(());
    }
    let threads = compile_threads(lowered.len());
    if threads <= 1 {
        for function in lowered.iter() {
            if let Err(errors) = cranelift_codegen::verify_function(&function.function, isa) {
                let name = omega
                    .lambdas
                    .get(function.lambda)
                    .map_or("<unknown>", |lambda| lambda.name.as_str());
                return Err(CodegenError::CraneliftError(format!(
                    "verifier rejected lambda `{name}`:\n{errors}"
                )));
            }
        }
        return Ok(());
    }
    let total = lowered.len();
    let mut chunks = split_chunks(lowered, threads);
    let mut first_error: Option<(usize, String)> = None;
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let mut base = 0_usize;
        for chunk in &mut chunks {
            let chunk_base = base;
            base += chunk.len();
            handles.push(scope.spawn(move || {
                let mut local: Option<(usize, String)> = None;
                for (offset, function) in chunk.iter().enumerate() {
                    if let Err(errors) = cranelift_codegen::verify_function(&function.function, isa)
                    {
                        local = Some((chunk_base + offset, errors.to_string()));
                        break;
                    }
                }
                (chunk, local)
            }));
        }
        let mut reassembled: Vec<LoweredFunction> = Vec::with_capacity(total);
        for handle in handles {
            match handle.join() {
                Ok((chunk, local)) => {
                    if first_error.is_none() {
                        first_error = local;
                    }
                    reassembled.append(chunk);
                }
                Err(_) => {
                    if first_error.is_none() {
                        first_error = Some((usize::MAX, "verifier thread panicked".into()));
                    }
                }
            }
        }
        *lowered = reassembled;
    });
    match first_error {
        Some((index, errors)) => {
            let name = lowered
                .get(index)
                .and_then(|function| omega.lambdas.get(function.lambda))
                .map_or("<unknown>", |lambda| lambda.name.as_str());
            Err(CodegenError::CraneliftError(format!(
                "verifier rejected lambda `{name}`:\n{errors}"
            )))
        }
        None => Ok(()),
    }
}

/// Compiles every lowered function to machine-code bytes (in parallel when
/// there are enough functions) and defines them on `module` strictly in
/// the original `lowered` order, so the resulting module is identical to
/// the serial path.
type CompiledFunction = (u64, Vec<u8>, Vec<cranelift_module::ModuleReloc>);

/// Compiles every lowered function to machine-code bytes (in parallel when
/// there are enough functions), preserving the original lambda order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_parallel(
    isa: &dyn cranelift_codegen::isa::TargetIsa,
    mut lowered: Vec<LoweredFunction>,
    func_ids: &[FuncId],
) -> Result<Vec<CompiledFunction>, CodegenError> {
    use cranelift_module::ModuleReloc;

    let threads = compile_threads(lowered.len());
    let mut chunks = split_chunks(&mut lowered, threads);
    let mut compiled_all: Vec<CompiledFunction> = Vec::with_capacity(func_ids.len());
    let mut first_error: Option<String> = None;
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in &mut chunks {
            handles.push(
                scope.spawn(move || -> Result<Vec<CompiledFunction>, String> {
                    let mut ctx = cranelift_codegen::Context::new();
                    let mut ctrl = Default::default();
                    let mut out = Vec::with_capacity(chunk.len());
                    for function in chunk.drain(..) {
                        let func_id = *func_ids
                            .get(function.lambda.into_usize())
                            .ok_or_else(|| "function id table is incomplete".to_string())?;
                        ctx.clear();
                        ctx.func = function.function;
                        let compiled = ctx
                            .compile(isa, &mut ctrl)
                            .map_err(|error| error.inner.to_string())?;
                        let alignment = compiled.buffer.alignment as u64;
                        let buffer = ctx
                            .compiled_code()
                            .ok_or_else(|| "missing compiled code".to_string())?;
                        let bytes = buffer.buffer.data().to_vec();
                        let relocs = buffer
                            .buffer
                            .relocs()
                            .iter()
                            .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &ctx.func, func_id))
                            .collect();
                        out.push((alignment, bytes, relocs));
                    }
                    Ok(out)
                }),
            );
        }
        for handle in handles {
            match handle.join() {
                Ok(Ok(part)) => {
                    if first_error.is_none() {
                        compiled_all.extend(part);
                    }
                }
                Ok(Err(error)) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
                Err(_) => {
                    if first_error.is_none() {
                        first_error = Some("compile thread panicked".into());
                    }
                }
            }
        }
    });
    if let Some(error) = first_error {
        return Err(CodegenError::CraneliftError(error));
    }
    Ok(compiled_all)
}

/// Defines pre-compiled function bytes on `module` strictly in lambda order.
pub(crate) fn define_compiled<M: Module>(
    module: &mut M,
    order: &[KirLambdaId],
    compiled: &[CompiledFunction],
    func_ids: &[FuncId],
) -> Result<(), CodegenError> {
    if compiled.len() != order.len() {
        return Err(CodegenError::CraneliftError(
            "compiled function count does not match the lowered order".into(),
        ));
    }
    for (lambda_id, (alignment, bytes, relocs)) in order.iter().zip(compiled) {
        let func_id = *func_ids.get(lambda_id.into_usize()).ok_or_else(|| {
            CodegenError::CraneliftError("function id table is incomplete".into())
        })?;
        module
            .define_function_bytes(func_id, *alignment, bytes, relocs)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    }
    Ok(())
}

pub(crate) fn compile_and_define<M: Module>(
    module: &mut M,
    lowered: Vec<LoweredFunction>,
    func_ids: &[FuncId],
) -> Result<(), CodegenError> {
    let order: Vec<KirLambdaId> = lowered.iter().map(|function| function.lambda).collect();
    let compiled = compile_parallel(module.isa(), lowered, func_ids)?;
    define_compiled(module, &order, &compiled, func_ids)
}

struct FunctionLowerer<'omega, 'func, 'builder> {
    omega: &'omega Omega,
    builder: &'builder mut FunctionBuilder<'func>,
    values: HashMap<KirValId, LoweredVal>,
    catalog: &'omega LowerCatalog,
    func_refs: HashMap<KirLambdaId, FuncRef>,
    extern_refs: HashMap<KirExternId, FuncRef>,
    data_refs: HashMap<KirDeltaId, GlobalValue>,
    sig_refs: HashMap<KirTypeId, SigRef>,
    tail_lambdas: &'omega std::collections::HashSet<usize>,
    frontend_config: cranelift_codegen::isa::TargetFrontendConfig,
    pointer_type: Type,
    pointer_bits: u16,
    clif_types: &'omega HashMap<KirTypeId, Type>,
    cur_lambda: usize,
    trap_ref: Option<FuncRef>,
    pause_ref: Option<FuncRef>,
    yield_ref: Option<FuncRef>,
    err_alloc_ref: Option<FuncRef>,
    sret_ptr: Option<Value>,
}

fn import_func_ref(
    function: &mut Function,
    func_id: FuncId,
    signature: cranelift_codegen::ir::Signature,
) -> FuncRef {
    use cranelift_codegen::ir::{ExtFuncData, ExternalName, UserExternalName};
    let sig_ref = function.import_signature(signature);
    let user_ref = function.declare_imported_user_function(UserExternalName {
        namespace: 0,
        index: func_id.as_u32(),
    });
    function.import_function(ExtFuncData {
        name: ExternalName::user(user_ref),
        signature: sig_ref,
        colocated: false,
    })
}

/// WP10: declare (or reuse) a void/void runtime helper import. Front ends
/// already declare some PAL symbols as KIR externs — kor1's `sys.pal`
/// declares `__kor_pal_thread_yield` — so a matching declaration is reused;
/// re-declaring the same symbol would fail as a name conflict. A same-named
/// declaration with a different shape is reported rather than silently
/// mis-called.
fn runtime_helper_import<M: Module>(
    module: &mut M,
    name: &str,
    signature: &cranelift_codegen::ir::Signature,
    declared: &HashMap<String, (FuncId, cranelift_codegen::ir::Signature)>,
) -> Result<FuncId, CodegenError> {
    if let Some((func_id, declared_sig)) = declared.get(name) {
        if declared_sig == signature {
            return Ok(*func_id);
        }
        return Err(CodegenError::CraneliftError(format!(
            "runtime helper '{name}' is already declared with an incompatible signature"
        )));
    }
    module
        .declare_function(name, Linkage::Import, signature)
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))
}

#[derive(Copy, Clone)]
enum LoweredVal {
    Scalar(Value),
    Void,
    Option {
        is_some: Value,
        val: Value,
    },
    OptionSlice {
        is_some: Value,
        ptr: Value,
        len: Value,
    },
    Slice {
        ptr: Value,
        len: Value,
    },
    Result {
        is_ok: Value,
        ok_val: OkVal,
        err_val: Value,
    },
}

/// The success payload of a `Result` value. Nested options (a fallible
/// function returning `T?`) expand into a flag plus payload components, so
/// the payload is kept in its expanded shape instead of one opaque register.
#[derive(Copy, Clone)]
enum OkVal {
    None,
    Scalar(Value),
    Option {
        is_some: Value,
        val: Value,
    },
    OptionSlice {
        is_some: Value,
        ptr: Value,
        len: Value,
    },
    Slice {
        ptr: Value,
        len: Value,
    },
}

impl OkVal {
    fn flatten(self) -> Vec<Value> {
        match self {
            OkVal::None => Vec::new(),
            OkVal::Scalar(value) => vec![value],
            OkVal::Option { is_some, val } => vec![is_some, val],
            OkVal::OptionSlice { is_some, ptr, len } => vec![is_some, ptr, len],
            OkVal::Slice { ptr, len } => vec![ptr, len],
        }
    }
}

struct NodeOutcome {
    values: Vec<LoweredVal>,
    terminated: bool,
}

struct RegionOutcome {
    values: Vec<LoweredVal>,
    terminated: bool,
}

impl FunctionLowerer<'_, '_, '_> {
    /// Lazily imports a callee into this function (Sprint 32A: replaces the
    /// O(L²) all-callees pre-import; mirrors cranelift-module's default
    /// `declare_func_in_func` body from the shared catalog).
    fn func_ref(&mut self, callee: KirLambdaId) -> Result<FuncRef, CodegenError> {
        if let Some(existing) = self.func_refs.get(&callee) {
            return Ok(*existing);
        }
        let index = callee.into_usize();
        let func_id = *self
            .catalog
            .func_ids
            .get(index)
            .ok_or_else(|| CodegenError::CraneliftError("missing callee function id".into()))?;
        let signature = self
            .catalog
            .signatures
            .get(index)
            .cloned()
            .ok_or_else(|| CodegenError::CraneliftError("missing callee signature".into()))?;
        let imported = import_func_ref(self.builder.func, func_id, signature);
        self.func_refs.insert(callee, imported);
        Ok(imported)
    }

    fn extern_ref(&mut self, callee: KirExternId) -> Result<FuncRef, CodegenError> {
        if let Some(existing) = self.extern_refs.get(&callee) {
            return Ok(*existing);
        }
        let index = callee.into_usize();
        let func_id = *self
            .catalog
            .extern_ids
            .get(index)
            .ok_or_else(|| CodegenError::CraneliftError("missing extern function id".into()))?;
        let signature = self
            .catalog
            .extern_signatures
            .get(index)
            .cloned()
            .ok_or_else(|| CodegenError::CraneliftError("missing extern signature".into()))?;
        let imported = import_func_ref(self.builder.func, func_id, signature);
        self.extern_refs.insert(callee, imported);
        Ok(imported)
    }

    fn data_ref(&mut self, delta: KirDeltaId) -> Result<GlobalValue, CodegenError> {
        use cranelift_codegen::ir::{
            ExternalName, GlobalValueData, UserExternalName, immediates::Imm64,
        };
        if let Some(existing) = self.data_refs.get(&delta) {
            return Ok(*existing);
        }
        let data_id = *self
            .catalog
            .data_ids
            .get(delta.into_usize())
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown data delta".into()))?;
        let user_ref = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName {
                namespace: 1,
                index: data_id.as_u32(),
            });
        let global = self
            .builder
            .func
            .create_global_value(GlobalValueData::Symbol {
                name: ExternalName::user(user_ref),
                offset: Imm64::new(0),
                colocated: true,
                tls: false,
            });
        self.data_refs.insert(delta, global);
        Ok(global)
    }

    /// Sprint 44: lazily import `kor_rt_trap_at` into this function.
    fn trap_func_ref(&mut self) -> Option<FuncRef> {
        if let Some(existing) = self.trap_ref {
            return Some(existing);
        }
        if let Some(lambda_id) = self.catalog.trap_lambda
            && let Ok(imported) = self.func_ref(lambda_id)
        {
            self.trap_ref = Some(imported);
            return Some(imported);
        }
        let func_id = self.catalog.trap_extern?;
        let imported = import_func_ref(self.builder.func, func_id, self.catalog.trap_sig.clone());
        self.trap_ref = Some(imported);
        Some(imported)
    }

    /// WP10 (tag 100): lazily import `__kor_pal_cpu_pause` into this
    /// function. Returns `None` when the program contained no such node.
    fn pause_func_ref(&mut self) -> Option<FuncRef> {
        if let Some(existing) = self.pause_ref {
            return Some(existing);
        }
        let func_id = self.catalog.pause_extern?;
        let imported = import_func_ref(
            self.builder.func,
            func_id,
            self.catalog.runtime_void_sig.clone(),
        );
        self.pause_ref = Some(imported);
        Some(imported)
    }

    /// WP10 (tag 101): lazily import `__kor_pal_thread_yield` into this
    /// function. Returns `None` when the program contained no such node.
    fn yield_func_ref(&mut self) -> Option<FuncRef> {
        if let Some(existing) = self.yield_ref {
            return Some(existing);
        }
        let func_id = self.catalog.yield_extern?;
        let imported = import_func_ref(
            self.builder.func,
            func_id,
            self.catalog.runtime_void_sig.clone(),
        );
        self.yield_ref = Some(imported);
        Some(imported)
    }

    fn err_alloc_func_ref(&mut self) -> Option<FuncRef> {
        if let Some(existing) = self.err_alloc_ref {
            return Some(existing);
        }
        let func_id = self.catalog.err_alloc_extern?;
        let imported = import_func_ref(
            self.builder.func,
            func_id,
            self.catalog.err_alloc_sig.clone(),
        );
        self.err_alloc_ref = Some(imported);
        Some(imported)
    }

    /// Sprint 44: emit a `kor_rt_trap_at(code, null, 0, 0, 0, fn, len,
    /// null, 0)` call naming the current lambda. The runtime prints
    /// the `kor panic[...]` line and exits; the caller still emits
    /// its own trap afterwards, preserving the existing trap contract
    /// on every path the report cannot reach.
    pub(crate) fn emit_trap_at_call(&mut self, code: u32) {
        use cranelift_codegen::ir::{
            ExternalName, GlobalValueData, UserExternalName, immediates::Imm64,
        };
        let Some(func_ref) = self.trap_func_ref() else {
            return;
        };
        let pt = self.pointer_type;
        let null_ptr = self.builder.ins().iconst(pt, 0);
        let zero = self.builder.ins().iconst(pt, 0);
        let (fn_ptr, fn_len) = match self
            .catalog
            .trap_names
            .get(self.cur_lambda)
            .copied()
            .flatten()
        {
            Some((data_id, len)) => {
                let user_ref = self
                    .builder
                    .func
                    .declare_imported_user_function(UserExternalName {
                        namespace: 1,
                        index: data_id.as_u32(),
                    });
                let global = self
                    .builder
                    .func
                    .create_global_value(GlobalValueData::Symbol {
                        name: ExternalName::user(user_ref),
                        offset: Imm64::new(0),
                        colocated: true,
                        tls: false,
                    });
                let ptr = self.builder.ins().global_value(pt, global);
                let len_val = self.builder.ins().iconst(pt, i64::from(len));
                (ptr, len_val)
            }
            None => (null_ptr, zero),
        };
        let code_val = self
            .builder
            .ins()
            .iconst(cranelift_codegen::ir::types::I32, i64::from(code));
        let zero32 = self
            .builder
            .ins()
            .iconst(cranelift_codegen::ir::types::I32, 0);
        self.builder.ins().call(
            func_ref,
            &[
                code_val, null_ptr, zero, zero32, zero32, fn_ptr, fn_len, null_ptr, zero,
            ],
        );
    }

    /// Sprint 44: conditional backend trap with a preceding report
    /// call — replaces a bare `trapnz` so overflow/div-zero/bounds
    /// failures print `kor panic[T<code>]: ... in <fn>` first.
    pub(crate) fn emit_cond_trap(
        &mut self,
        cond: Value,
        code: u32,
        trap: cranelift_codegen::ir::TrapCode,
    ) {
        let trap_blk = self.builder.create_block();
        let after_blk = self.builder.create_block();
        self.builder.ins().brif(cond, trap_blk, &[], after_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        self.builder.seal_block(trap_blk);
        self.emit_trap_at_call(code);
        self.builder.ins().trap(trap);
        self.builder.switch_to_block(after_blk);
        self.builder.seal_block(after_blk);
    }

    fn lower_lambda(&mut self, lambda: &KirLambda) -> Result<(), CodegenError> {
        let root = self
            .omega
            .regions
            .get(lambda.root_region)
            .ok_or_else(|| CodegenError::UnsupportedOp("lambda root region is missing".into()))?
            .clone();
        let entry = self.builder.create_block();
        self.builder.switch_to_block(entry);
        self.builder.append_block_params_for_function_params(entry);
        let function_params = self.builder.block_params(entry).to_vec();

        let mut next_param = 0usize;
        let sret_ptr =
            if signature::sig_returns_via_sret(self.omega, lambda.sig, self.pointer_type)? {
                let pointer = function_params.first().copied().ok_or_else(|| {
                    CodegenError::UnsupportedOp("sret lambda missing its hidden pointer".into())
                })?;
                next_param = 1;
                Some(pointer)
            } else {
                None
            };
        self.sret_ptr = sret_ptr;
        let mut root_params = Vec::with_capacity(root.params.len());
        for param in &root.params {
            let components = self.abi_component_types(*param)?;
            let end = next_param + components.len();
            let slice = function_params.get(next_param..end).ok_or_else(|| {
                CodegenError::UnsupportedOp("root parameter count exceeds ABI parameters".into())
            })?;
            root_params.push(self.abi_unpack(*param, slice)?);
            next_param = end;
        }
        if next_param != function_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "ABI parameters do not match runtime root parameters".into(),
            ));
        }

        let outcome = self.lower_region(lambda.root_region, entry, &root_params)?;
        if !outcome.terminated {
            if let Some(sret) = sret_ptr {
                let types = self.result_component_types(&root.results)?;
                let mut values = Vec::with_capacity(types.len());
                for (result, value) in root.results.iter().zip(&outcome.values) {
                    values.extend(self.abi_flatten(*result, *value)?);
                }
                self.store_sret_values(sret, &types, &values)?;
                self.builder.ins().return_(&[]);
            } else {
                let mut returns = Vec::new();
                for (result, value) in root.results.iter().zip(&outcome.values) {
                    returns.extend(self.abi_flatten(*result, *value)?);
                }
                self.builder.ins().return_(&returns);
            }
        }
        Ok(())
    }

    fn lower_region(
        &mut self,
        region_id: KirRegionId,
        block: Block,
        params: &[LoweredVal],
    ) -> Result<RegionOutcome, CodegenError> {
        let region = self
            .omega
            .regions
            .get(region_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown KIR region".into()))?
            .clone();
        if params.len() != region.params.len() {
            return Err(CodegenError::UnsupportedOp(
                "region parameter arity mismatch".into(),
            ));
        }
        self.builder.switch_to_block(block);
        for (param, value) in region.params.iter().zip(params) {
            self.values.insert(*param, *value);
        }
        for node_id in &region.nodes {
            let outcome = self.lower_node(*node_id)?;
            if outcome.terminated {
                return Ok(RegionOutcome {
                    values: vec![LoweredVal::Void; region.results.len()],
                    terminated: true,
                });
            }
        }
        let mut values = Vec::with_capacity(region.results.len());
        for result in &region.results {
            values.push(self.value(*result)?);
        }
        Ok(RegionOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_node(&mut self, node_id: KirNodeId) -> Result<NodeOutcome, CodegenError> {
        let node = self
            .omega
            .nodes
            .get(node_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown KIR node".into()))?
            .clone();
        let outcome = self.lower_op(&node.op, &node.results)?;
        if outcome.values.len() != node.results.len() {
            return Err(CodegenError::UnsupportedOp(
                "lowering produced the wrong result arity".into(),
            ));
        }
        for (result, value) in node.results.iter().zip(&outcome.values) {
            self.values.insert(*result, *value);
        }
        Ok(outcome)
    }

    fn operand_type(&self, value: KirValId) -> Result<(Value, KirType, Type), CodegenError> {
        let runtime = self.eval_operand(value)?;
        let type_id = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("operand has no KIR type".into()))?;
        let ty = self
            .omega
            .types
            .get(type_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("operand KIR type is missing".into()))?;
        let clif = self
            .clif_type_id(type_id)?
            .ok_or_else(|| CodegenError::UnsupportedOp("operand is not a runtime type".into()))?;
        Ok((runtime, ty.clone(), clif))
    }

    fn value_type_clif(&self, value: KirValId) -> Result<Option<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        self.clif_type_id(ty)
    }

    fn clif_type_id(&self, ty: KirTypeId) -> Result<Option<Type>, CodegenError> {
        if let Some(clif) = self.clif_types.get(&ty) {
            return Ok(Some(*clif));
        }
        signature::clif_type(self.omega, ty, self.pointer_type)
    }

    fn eval_operand(&self, value: KirValId) -> Result<Value, CodegenError> {
        match self.value(value)? {
            LoweredVal::Scalar(value) => Ok(value),
            LoweredVal::Void => Err(CodegenError::UnsupportedOp(
                "state value used as a runtime operand".into(),
            )),
            LoweredVal::Result { .. } => Err(CodegenError::UnsupportedOp(
                "result value used as a scalar operand".into(),
            )),
            LoweredVal::Option { .. } => Err(CodegenError::UnsupportedOp(
                "option value used as a scalar operand".into(),
            )),
            LoweredVal::OptionSlice { .. } => Err(CodegenError::UnsupportedOp(
                "option slice value used as a scalar operand".into(),
            )),
            LoweredVal::Slice { .. } => Err(CodegenError::UnsupportedOp(
                "slice value used as a scalar operand".into(),
            )),
        }
    }

    fn value(&self, value: KirValId) -> Result<LoweredVal, CodegenError> {
        if let Some(value) = self.values.get(&value).copied() {
            return Ok(value);
        }
        let Some(type_id) = self.omega.value_type(value) else {
            return Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} has no type"
            )));
        };
        if matches!(
            self.omega.types.get(type_id),
            Some(KirType::Void | KirType::State(_))
        ) {
            Ok(LoweredVal::Void)
        } else {
            Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} used before its definition"
            )))
        }
    }

    fn scalar_or_void(
        &self,
        result: KirValId,
        value: Option<Value>,
    ) -> Result<LoweredVal, CodegenError> {
        let ty = self
            .omega
            .value_type(result)
            .ok_or_else(|| CodegenError::UnsupportedOp("result has no KIR type".into()))?;
        if self.clif_type_id(ty)?.is_none() {
            Ok(LoweredVal::Void)
        } else {
            value.map(LoweredVal::Scalar).ok_or_else(|| {
                CodegenError::UnsupportedOp("missing runtime payload for result".into())
            })
        }
    }

    fn single_result(&self, results: &[KirValId]) -> Result<KirValId, CodegenError> {
        if results.len() != 1 {
            return Err(CodegenError::UnsupportedOp(
                "operation expected exactly one result".into(),
            ));
        }
        Ok(results[0])
    }

    fn bits_for_type(&self, ty: &KirType) -> u16 {
        match ty {
            KirType::I8 | KirType::U8 => 8,
            KirType::I16 | KirType::U16 => 16,
            KirType::I32 | KirType::U32 => 32,
            KirType::I64 | KirType::U64 => 64,
            KirType::I128 | KirType::U128 => 128,
            KirType::Isize | KirType::Usize => self.pointer_bits,
            _ => 0,
        }
    }
}
