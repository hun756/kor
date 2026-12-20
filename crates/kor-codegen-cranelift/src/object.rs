//! Host-target object emission. No `unsafe` code lives here.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kor_kir::{KirOp, Omega, encode_op_v3_bytes, encode_type_v3_bytes};

use crate::CodegenError;
use crate::host_isa_for_object;
use crate::lower::{
    compile_parallel, declare_lambdas, define_compiled, lower_module, verify_lowered,
};

/// Per-phase wall times (milliseconds) for one object emission, collected
/// for the `KOR_TIMING=1` ten-phase breakdown. All zero when timing is off
/// is impossible to distinguish cheaply, so phases are always measured
/// (Instant reads are negligible next to the phases themselves).
#[derive(Debug, Default, Clone, Copy)]
pub struct ObjectTimings {
    pub declare_ms: u64,
    pub lower_ms: u64,
    pub verify_ms: u64,
    pub compile_ms: u64,
    pub define_ms: u64,
    pub emit_ms: u64,
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

pub(crate) fn emit_verified(omega: &Omega) -> Result<Vec<u8>, CodegenError> {
    Ok(emit_verified_timed(omega)?.0)
}

pub(crate) fn emit_verified_timed(omega: &Omega) -> Result<(Vec<u8>, ObjectTimings), CodegenError> {
    let mut timings = ObjectTimings::default();
    let isa = host_isa_for_object(omega)?;
    let builder = ObjectBuilder::new(isa, omega.name.as_bytes().to_vec(), default_libcall_names())
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let started = Instant::now();
    let tail_set_pre = crate::lower::tail_cc_set(omega);
    let declared = declare_lambdas(&mut module, omega, None, None, &tail_set_pre)?;
    let (func_ids, signatures, tail_set) =
        (declared.func_ids, declared.signatures, declared.tail_set);
    timings.declare_ms = elapsed_ms(started);
    let started = Instant::now();
    let mut lowered = lower_module(
        &mut module,
        omega,
        &func_ids,
        &signatures,
        &tail_set,
        &crate::lower::LowerOptions::default(),
    )?;
    timings.lower_ms = elapsed_ms(started);
    let started = Instant::now();
    verify_lowered(omega, &mut lowered, module.isa())?;
    timings.verify_ms = elapsed_ms(started);
    let order: Vec<_> = lowered.iter().map(|function| function.lambda).collect();
    let started = Instant::now();
    let compiled = compile_parallel(module.isa(), lowered, &func_ids)?;
    timings.compile_ms = elapsed_ms(started);
    let started = Instant::now();
    define_compiled(&mut module, &order, &compiled, &func_ids)?;
    timings.define_ms = elapsed_ms(started);
    let started = Instant::now();
    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    timings.emit_ms = elapsed_ms(started);
    Ok((bytes, timings))
}

/// Sprint 39 Faz 2.1: per-CGU compile report for the `[kor-cgu]`
/// timing line. `verify_ms`/`compile_ms` count only modules that
/// were actually compiled (cache hits skip both entirely).
#[derive(Debug, Default, Clone)]
pub(crate) struct CguReport {
    pub(crate) total: usize,
    pub(crate) hits: usize,
    pub(crate) compiled: usize,
    pub(crate) hash_ms: u64,
    pub(crate) kir_verify_ms: u64,
    pub(crate) verify_ms: u64,
    pub(crate) compile_ms: u64,
    /// Sprint 43: C-ABI export symbols (`__kabi_export__` thunks),
    /// sorted and deduplicated; empty for ordinary programs.
    pub(crate) exports: Vec<String>,
}

/// Sprint 43: every `__kabi_export__<cSym>` lambda in the module,
/// mapped to its real C symbol, sorted + deduplicated.
pub(crate) fn kabi_export_symbols(omega: &Omega) -> Vec<String> {
    let mut out: Vec<String> = omega
        .lambdas
        .iter()
        .map(|(_, lambda)| lambda.name.as_str())
        .filter_map(crate::lower::kabi_export_symbol)
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Bump when backend lowering or CGU key material changes shape.
/// v2 (Sprint 40): trimmed CGU imports + locally-defined dummy slots.
const CGU_ABI_VERSION: u32 = 2;

fn cgu_name(lambda_name: &str) -> String {
    // Mangled names are `<module>__<item>` with single underscores
    // inside the module path (kir_lower, sema_body, std_list,
    // lsp_server); the CGU is the module part before the first
    // double underscore. Bare `main` lands in __entry.
    match lambda_name.split_once("__") {
        Some((module, _)) if !module.is_empty() => module.to_string(),
        _ => "__entry".to_string(),
    }
}

struct LambdaRefs {
    callees: BTreeSet<usize>,
    deltas: BTreeSet<usize>,
    externs: BTreeSet<usize>,
}

fn extern_lambda_map(omega: &Omega) -> std::collections::HashMap<usize, usize> {
    let mut names: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (lambda_id, lambda) in omega.lambdas.iter() {
        names
            .entry(lambda.name.as_str())
            .or_insert(lambda_id.into_usize());
    }
    let mut out = std::collections::HashMap::new();
    for (extern_id, ext) in omega.externs.iter() {
        if let Some(&lambda) = names.get(ext.name.as_str()) {
            out.insert(extern_id.into_usize(), lambda);
        }
    }
    out
}

fn lambda_refs(
    omega: &Omega,
    root_region: kor_kir::KirRegionId,
    extern_lambdas: &std::collections::HashMap<usize, usize>,
) -> (Vec<kor_kir::KirRegionId>, LambdaRefs) {
    let mut seen_regions: BTreeSet<u32> = BTreeSet::new();
    let mut ordered_regions: Vec<kor_kir::KirRegionId> = Vec::new();
    let mut refs = LambdaRefs {
        callees: BTreeSet::new(),
        deltas: BTreeSet::new(),
        externs: BTreeSet::new(),
    };
    let mut queue: VecDeque<kor_kir::KirRegionId> = VecDeque::new();
    queue.push_back(root_region);
    while let Some(rid) = queue.pop_front() {
        if !seen_regions.insert(rid.raw_u32()) {
            continue;
        }
        ordered_regions.push(rid);
        let Some(region) = omega.regions.get(rid) else {
            continue;
        };
        for &nid in &region.nodes {
            let Some(node) = omega.nodes.get(nid) else {
                continue;
            };
            match &node.op {
                KirOp::Gamma { branches, .. } => {
                    for b in branches {
                        queue.push_back(*b);
                    }
                }
                KirOp::Theta { body, .. } => {
                    queue.push_back(*body);
                }
                KirOp::Call { callee, .. } | KirOp::TailCall { callee, .. } => {
                    refs.callees.insert(callee.into_usize());
                }
                KirOp::FuncAddr { callee } => {
                    refs.callees.insert(callee.into_usize());
                }
                KirOp::GlobalDataAddr { delta } => {
                    refs.deltas.insert(delta.into_usize());
                }
                KirOp::ExternCall { callee, .. } => {
                    let idx = callee.into_usize();
                    if let Some(&lambda) = extern_lambdas.get(&idx) {
                        refs.callees.insert(lambda);
                    } else {
                        refs.externs.insert(idx);
                    }
                }
                _ => {}
            }
        }
    }
    ordered_regions.sort_by_key(|r| r.raw_u32());
    (ordered_regions, refs)
}

fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// (verify span ms, compile span ms) for one compiled CGU.
type CguSpans = (u64, u64);
/// Worker result: (pending index, compile outcome).
type CguJobOutcome = (usize, Result<CguSpans, CodegenError>);

/// One cache-miss CGU awaiting compilation (Sprint 40 Faz 0.1: the
/// compile phase runs these in parallel; each job is self-contained —
/// own ObjectModule, trimmed import sets — so workers never share
/// mutable state).
struct PendingCgu {
    slot: usize,
    cgu: String,
    members: Vec<usize>,
    own_set: HashSet<usize>,
    imports_lambdas: HashSet<usize>,
    extern_only: HashSet<usize>,
    data_imports: HashSet<usize>,
    owned_set: HashSet<usize>,
    key: String,
    obj_path: PathBuf,
}

/// Compiles one cache-miss CGU into its `.o` (tmp write + atomic
/// rename) and returns (declare+lower+verify span ms, compile+define+
/// emit span ms).
fn compile_cgu(
    omega: &Omega,
    isa: &cranelift_codegen::isa::OwnedTargetIsa,
    job: &PendingCgu,
    cache_dir: &Path,
    tail_set: &std::collections::HashSet<usize>,
    clif_types: &std::sync::Arc<
        std::collections::HashMap<kor_kir::KirTypeId, cranelift_codegen::ir::Type>,
    >,
) -> Result<CguSpans, CodegenError> {
    let builder = ObjectBuilder::new(
        isa.clone(),
        job.cgu.as_bytes().to_vec(),
        default_libcall_names(),
    )
    .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let started = Instant::now();
    let declared = declare_lambdas(
        &mut module,
        omega,
        Some(&job.own_set),
        Some(&job.imports_lambdas),
        tail_set,
    )?;
    let (func_ids, signatures, tail_set) =
        (declared.func_ids, declared.signatures, declared.tail_set);
    let mut lowered = lower_module(
        &mut module,
        omega,
        &func_ids,
        &signatures,
        &tail_set,
        &crate::lower::LowerOptions {
            only: Some(&job.members),
            data_owned: Some(&job.owned_set),
            extern_only: Some(&job.extern_only),
            data_imports: Some(&job.data_imports),
            clif_types: Some(clif_types.clone()),
        },
    )?;
    verify_lowered(omega, &mut lowered, module.isa())?;
    let verify_span = elapsed_ms(started);
    let started = Instant::now();
    let order: Vec<_> = lowered.iter().map(|function| function.lambda).collect();
    let compiled = compile_parallel(module.isa(), lowered, &func_ids)?;
    define_compiled(&mut module, &order, &compiled, &func_ids)?;
    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let compile_span = elapsed_ms(started);
    let tmp_path = cache_dir.join(format!("{}.o.tmp-{}", job.key, std::process::id()));
    std::fs::write(&tmp_path, &bytes).map_err(|error| {
        CodegenError::CraneliftError(format!("cannot write {}: {error}", tmp_path.display()))
    })?;
    match std::fs::rename(&tmp_path, &job.obj_path) {
        Ok(()) => {}
        Err(_) => {
            let _ = std::fs::remove_file(&tmp_path);
            if !job.obj_path.exists() {
                return Err(CodegenError::CraneliftError(format!(
                    "cannot publish CGU object {}",
                    job.obj_path.display()
                )));
            }
        }
    }
    Ok((verify_span, compile_span))
}

/// Emits one content-addressed `.o` per module CGU, reusing cached
/// objects whose key matches. Returns the object paths in
/// deterministic CGU order plus the compile report.
pub(crate) fn emit_object_cgus(
    omega: &Omega,
    cache_dir: &Path,
    preverified: bool,
) -> Result<(Vec<PathBuf>, CguReport), CodegenError> {
    let isa = host_isa_for_object(omega)?;
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (lambda_id, lambda) in omega.lambdas.iter() {
        groups
            .entry(cgu_name(&lambda.name))
            .or_default()
            .push(lambda_id.into_usize());
    }
    // Per-lambda reachable regions + references (computed once).
    let extern_lambdas = extern_lambda_map(omega);
    let trap_lambda_idx = omega
        .lambdas
        .iter()
        .find(|(_, lambda)| lambda.name == "rt_panic__trapAtR")
        .map(|(id, _)| id.into_usize());
    let mut per_lambda: Vec<(Vec<kor_kir::KirRegionId>, LambdaRefs)> =
        Vec::with_capacity(omega.lambdas.len());
    for (_, lambda) in omega.lambdas.iter() {
        per_lambda.push(lambda_refs(omega, lambda.root_region, &extern_lambdas));
    }
    // Delta ownership: first referencing CGU in lambda-index order.
    let mut delta_owner: BTreeMap<usize, String> = BTreeMap::new();
    for (idx, (_, refs)) in per_lambda.iter().enumerate() {
        let Some(lambda) =
            kor_kir::KirLambdaId::from_usize(idx).and_then(|id| omega.lambdas.get(id))
        else {
            continue;
        };
        let owner = cgu_name(&lambda.name);
        for &d in &refs.deltas {
            delta_owner.entry(d).or_insert_with(|| owner.clone());
        }
    }
    for (did, _) in omega.deltas.iter() {
        delta_owner
            .entry(did.into_usize())
            .or_insert_with(|| "__entry".to_string());
    }
    let mut owned_by_cgu: BTreeMap<String, HashSet<usize>> = BTreeMap::new();
    for (did, owner) in &delta_owner {
        owned_by_cgu.entry(owner.clone()).or_default().insert(*did);
    }
    // Global type-table fingerprint (part of every CGU key).
    let mut types_material: Vec<u8> = Vec::new();
    for (_, ty) in omega.types.iter() {
        types_material.extend_from_slice(&encode_type_v3_bytes(ty));
    }
    let types_hash = kor_base::ContentHash::of_bytes(&types_material);
    let flags_string = isa.flags().to_string();
    let triple_string = format!(
        "{}-{}-{}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        std::env::consts::FAMILY
    );

    std::fs::create_dir_all(cache_dir).map_err(|error| {
        CodegenError::CraneliftError(format!("cannot create {}: {error}", cache_dir.display()))
    })?;

    let mut report = CguReport {
        total: groups.len(),
        hits: 0,
        compiled: 0,
        hash_ms: 0,
        kir_verify_ms: 0,
        verify_ms: 0,
        compile_ms: 0,
        exports: kabi_export_symbols(omega),
    };
    // Sprint 40 Faz 0.1: keys/hits are resolved for every CGU first;
    // cache-miss compiles then run in parallel below.
    let mut ordered_paths: Vec<Option<PathBuf>> = Vec::with_capacity(groups.len());
    let mut pending: Vec<PendingCgu> = Vec::new();
    for (cgu, members) in &groups {
        let slot = ordered_paths.len();
        ordered_paths.push(None);
        let own_set: HashSet<usize> = members.iter().copied().collect();
        let mut foreign_callees: BTreeSet<usize> = BTreeSet::new();
        let mut foreign_deltas: BTreeSet<usize> = BTreeSet::new();
        let mut used_externs: BTreeSet<usize> = BTreeSet::new();
        for &idx in members {
            for &c in &per_lambda[idx].1.callees {
                if !own_set.contains(&c) {
                    foreign_callees.insert(c);
                }
            }
            for &d in &per_lambda[idx].1.deltas {
                if delta_owner.get(&d).map(|o| o.as_str()) != Some(cgu.as_str()) {
                    foreign_deltas.insert(d);
                }
            }
            for &e in &per_lambda[idx].1.externs {
                used_externs.insert(e);
            }
        }
        // Content key material.
        let hash_started = Instant::now();
        let mut material: Vec<u8> = Vec::new();
        material.extend_from_slice(&CGU_ABI_VERSION.to_le_bytes());
        material.extend_from_slice(triple_string.as_bytes());
        material.extend_from_slice(flags_string.as_bytes());
        material.extend_from_slice(types_hash.as_bytes());
        let lambda_name = |idx: usize| -> String {
            kor_kir::KirLambdaId::from_usize(idx)
                .and_then(|id| omega.lambdas.get(id))
                .map(|lambda| lambda.name.clone())
                .unwrap_or_default()
        };
        let mut sorted_members: Vec<usize> = members.clone();
        sorted_members.sort_by_key(|&a| lambda_name(a));
        for &idx in &sorted_members {
            let Some(lambda) =
                kor_kir::KirLambdaId::from_usize(idx).and_then(|id| omega.lambdas.get(id))
            else {
                continue;
            };
            material.extend_from_slice(lambda.name.as_bytes());
            material.push(0xFF);
            material.extend_from_slice(&lambda.sig.raw_u32().to_le_bytes());
            material.extend_from_slice(format!("{:?}", lambda.calling_conv).as_bytes());
            for &rid in &per_lambda[idx].0 {
                let Some(region) = omega.regions.get(rid) else {
                    continue;
                };
                for &p in &region.params {
                    material.extend_from_slice(&p.raw_u32().to_le_bytes());
                }
                material.push(0xFE);
                for &nid in &region.nodes {
                    let node = &omega.nodes[nid];
                    material.extend_from_slice(&encode_op_v3_bytes(&node.op));
                    for &r in &node.results {
                        material.extend_from_slice(&r.raw_u32().to_le_bytes());
                    }
                    material.push(0xFD);
                }
                for &r in &region.results {
                    material.extend_from_slice(&r.raw_u32().to_le_bytes());
                }
                material.push(0xFC);
            }
        }
        for &c in &foreign_callees {
            if let Some(lambda) =
                kor_kir::KirLambdaId::from_usize(c).and_then(|id| omega.lambdas.get(id))
            {
                material.extend_from_slice(b"F");
                material.extend_from_slice(lambda.name.as_bytes());
                material.extend_from_slice(&lambda.sig.raw_u32().to_le_bytes());
            }
        }
        for &d in &foreign_deltas {
            if let Some(delta) =
                kor_kir::KirDeltaId::from_usize(d).and_then(|id| omega.deltas.get(id))
            {
                material.extend_from_slice(b"D");
                material.extend_from_slice(delta.name.as_bytes());
                material.extend_from_slice(&delta.align.to_le_bytes());
                material.extend_from_slice(&[u8::from(delta.writable)]);
                material.extend_from_slice(&delta.bytes);
            }
        }
        for &e in &used_externs {
            if let Some(ext) =
                kor_kir::KirExternId::from_usize(e).and_then(|id| omega.externs.get(id))
            {
                material.extend_from_slice(b"E");
                material.extend_from_slice(ext.name.as_bytes());
                material.extend_from_slice(&ext.sig.raw_u32().to_le_bytes());
            }
        }
        if let Some(owned) = owned_by_cgu.get(cgu) {
            let mut owned_sorted: Vec<usize> = owned.iter().copied().collect();
            owned_sorted.sort_unstable();
            for d in owned_sorted {
                if let Some(delta) =
                    kor_kir::KirDeltaId::from_usize(d).and_then(|id| omega.deltas.get(id))
                {
                    material.extend_from_slice(b"O");
                    material.extend_from_slice(delta.name.as_bytes());
                    material.extend_from_slice(&delta.align.to_le_bytes());
                    material.extend_from_slice(&[u8::from(delta.writable)]);
                    material.extend_from_slice(&delta.bytes);
                    for (off, rel) in &delta.relocs {
                        material.extend_from_slice(&off.to_le_bytes());
                        if let Some(l) = omega.lambdas.get(*rel) {
                            material.extend_from_slice(l.name.as_bytes());
                        }
                    }
                }
            }
        }
        let key = hex32(kor_base::ContentHash::of_bytes(&material).as_bytes());
        report.hash_ms += elapsed_ms(hash_started);
        let obj_path = cache_dir.join(format!("{key}.o"));
        if obj_path.exists() {
            report.hits += 1;
            ordered_paths[slot] = Some(obj_path);
            continue;
        }
        // Cache miss: queue for the parallel compile phase below.
        // Referenced foreign lambdas = called callees plus reloc
        // targets of this CGU's owned deltas (lower_module resolves
        // relocs through the func-id table).
        let owned_set = owned_by_cgu.get(cgu).cloned().unwrap_or_default();
        let mut imports_lambdas: HashSet<usize> = foreign_callees.iter().copied().collect();
        if let Some(trap_idx) = trap_lambda_idx {
            imports_lambdas.insert(trap_idx);
        }
        for &d in &owned_set {
            if let Some(delta) =
                kor_kir::KirDeltaId::from_usize(d).and_then(|id| omega.deltas.get(id))
            {
                for (_, rel) in &delta.relocs {
                    imports_lambdas.insert(rel.into_usize());
                }
            }
        }
        pending.push(PendingCgu {
            slot,
            cgu: cgu.clone(),
            members: members.clone(),
            own_set,
            imports_lambdas,
            extern_only: used_externs.iter().copied().collect(),
            data_imports: foreign_deltas.iter().copied().collect(),
            owned_set,
            key,
            obj_path,
        });
    }
    // Sprint 40 Faz 0.1: compile cache-miss CGUs in parallel. Results
    // land in deterministic CGU order; the first error in that order
    // is reported, matching the serial loop's contract.
    if !pending.is_empty() {
        // Sprint 40 Faz 0.1: KIR verification runs once per program,
        // and only when something actually compiles — a full cache
        // hit skips it entirely (the cached objects were built from
        // this exact IR, which was verified then).
        if !preverified {
            let verify_started = Instant::now();
            kor_kir::verify_module(omega, u64::MAX).map_err(CodegenError::VerificationFailed)?;
            report.kir_verify_ms = elapsed_ms(verify_started);
        }
        // Sprint 40 Faz 0.1: hoisted once-per-program tables (were
        // rebuilt per CGU: tail-call set fixpoint + CLIF type map).
        let tail_set_shared = crate::lower::tail_cc_set(omega);
        let pointer_type = cranelift_codegen::ir::Type::triple_pointer_type(isa.triple());
        let clif_types_shared = crate::lower::build_clif_types(omega, pointer_type);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut slots: Vec<Option<Result<CguSpans, CodegenError>>> =
            pending.iter().map(|_| None).collect();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers.min(pending.len()) {
                let next = &next;
                let pending = &pending;
                let isa = &isa;
                let omega_ref = omega;
                let cache_dir_ref = cache_dir;
                let tail_set_ref = &tail_set_shared;
                let clif_types_ref = &clif_types_shared;
                handles.push(scope.spawn(move || {
                    let mut done: Vec<CguJobOutcome> = Vec::new();
                    loop {
                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= pending.len() {
                            break;
                        }
                        done.push((
                            idx,
                            compile_cgu(
                                omega_ref,
                                isa,
                                &pending[idx],
                                cache_dir_ref,
                                tail_set_ref,
                                clif_types_ref,
                            ),
                        ));
                    }
                    done
                }));
            }
            for handle in handles {
                if let Ok(done) = handle.join() {
                    for (idx, result) in done {
                        slots[idx] = Some(result);
                    }
                }
            }
        });
        for (job, slot_result) in pending.iter().zip(slots) {
            let (verify_span, compile_span) = match slot_result {
                Some(Ok(spans)) => spans,
                Some(Err(error)) => return Err(error),
                None => {
                    return Err(CodegenError::CraneliftError(
                        "CGU compile worker produced no result".into(),
                    ));
                }
            };
            report.verify_ms += verify_span;
            report.compile_ms += compile_span;
            report.compiled += 1;
            ordered_paths[job.slot] = Some(job.obj_path.clone());
        }
    }
    let mut paths: Vec<PathBuf> = Vec::with_capacity(ordered_paths.len());
    for slot in ordered_paths {
        match slot {
            Some(path) => paths.push(path),
            None => {
                return Err(CodegenError::CraneliftError(
                    "CGU object missing after compile phase".into(),
                ));
            }
        }
    }
    Ok((paths, report))
}
