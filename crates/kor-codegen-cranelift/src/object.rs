//! Host-target object emission. No `unsafe` code lives here.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kor_kir::{KirOp, Omega, encode_op_v3_bytes, encode_type_v3_bytes};

use crate::CodegenError;
use crate::host_isa_for;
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
    let isa = host_isa_for(omega)?;
    let builder = ObjectBuilder::new(isa, omega.name.as_bytes().to_vec(), default_libcall_names())
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let started = Instant::now();
    let declared = declare_lambdas(&mut module, omega, None)?;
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
        None,
        None,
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
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CguReport {
    pub(crate) total: usize,
    pub(crate) hits: usize,
    pub(crate) compiled: usize,
    pub(crate) verify_ms: u64,
    pub(crate) compile_ms: u64,
}

/// Bump when backend lowering or CGU key material changes shape.
const CGU_ABI_VERSION: u32 = 1;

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

fn lambda_refs(
    omega: &Omega,
    root_region: kor_kir::KirRegionId,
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
                    refs.externs.insert(callee.into_usize());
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

/// Emits one content-addressed `.o` per module CGU, reusing cached
/// objects whose key matches. Returns the object paths in
/// deterministic CGU order plus the compile report.
pub(crate) fn emit_object_cgus(
    omega: &Omega,
    cache_dir: &Path,
) -> Result<(Vec<PathBuf>, CguReport), CodegenError> {
    let isa = host_isa_for(omega)?;
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (lambda_id, lambda) in omega.lambdas.iter() {
        groups
            .entry(cgu_name(&lambda.name))
            .or_default()
            .push(lambda_id.into_usize());
    }
    // Per-lambda reachable regions + references (computed once).
    let mut per_lambda: Vec<(Vec<kor_kir::KirRegionId>, LambdaRefs)> =
        Vec::with_capacity(omega.lambdas.len());
    for (_, lambda) in omega.lambdas.iter() {
        per_lambda.push(lambda_refs(omega, lambda.root_region));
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
        verify_ms: 0,
        compile_ms: 0,
    };
    let mut paths: Vec<PathBuf> = Vec::with_capacity(groups.len());
    for (cgu, members) in &groups {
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
        let obj_path = cache_dir.join(format!("{key}.o"));
        if obj_path.exists() {
            report.hits += 1;
            paths.push(obj_path);
            continue;
        }
        // Cache miss: compile this CGU only.
        let builder = ObjectBuilder::new(
            isa.clone(),
            cgu.as_bytes().to_vec(),
            default_libcall_names(),
        )
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        let mut module = ObjectModule::new(builder);
        let started = Instant::now();
        let declared = declare_lambdas(&mut module, omega, Some(&own_set))?;
        let (func_ids, signatures, tail_set) =
            (declared.func_ids, declared.signatures, declared.tail_set);
        let owned_set = owned_by_cgu.get(cgu).cloned().unwrap_or_default();
        let mut lowered = lower_module(
            &mut module,
            omega,
            &func_ids,
            &signatures,
            &tail_set,
            Some(members),
            Some(&owned_set),
        )?;
        verify_lowered(omega, &mut lowered, module.isa())?;
        report.verify_ms += elapsed_ms(started);
        let started = Instant::now();
        let order: Vec<_> = lowered.iter().map(|function| function.lambda).collect();
        let compiled = compile_parallel(module.isa(), lowered, &func_ids)?;
        define_compiled(&mut module, &order, &compiled, &func_ids)?;
        let product = module.finish();
        let bytes = product
            .emit()
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        report.compile_ms += elapsed_ms(started);
        report.compiled += 1;
        let tmp_path = cache_dir.join(format!("{key}.o.tmp-{}", std::process::id()));
        std::fs::write(&tmp_path, &bytes).map_err(|error| {
            CodegenError::CraneliftError(format!("cannot write {}: {error}", tmp_path.display()))
        })?;
        match std::fs::rename(&tmp_path, &obj_path) {
            Ok(()) => {}
            Err(_) => {
                let _ = std::fs::remove_file(&tmp_path);
                if !obj_path.exists() {
                    return Err(CodegenError::CraneliftError(format!(
                        "cannot publish CGU object {}",
                        obj_path.display()
                    )));
                }
            }
        }
        paths.push(obj_path);
    }
    Ok((paths, report))
}
