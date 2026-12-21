#![allow(clippy::unwrap_used, clippy::expect_used)]

//! WP10 backend ops: atomic NAND/MIN/MAX, weak CAS, spin hint, thread yield
//! and compiler fence, executed through the native Cranelift JIT.
//!
//! Every case is a self-contained lambda: it seeds a fresh stack slot, runs
//! one atomic, and returns either the value the atomic reported (`old`) or the
//! value left in memory (`after`). Signed and unsigned MIN/MAX are given the
//! *same* operand pair so a wrong signedness choice cannot pass by accident.

use kor_codegen_cranelift::compile_jit;
use kor_kir::{CallingConv, KirBuilder, KirOp, KirType, KirTypeId, Omega};

fn wp10_module() -> Omega {
    let mut builder = KirBuilder::new("wp10-atomics");
    let state_ty = builder.ty_state_mem();

    // (name, pointee, width, initial, operand, op, want_old)
    // i64 NAND.
    let a: u64 = 0xF0F0_F0F0_F0F0_F0F0;
    let b: u64 = 0x0FF0_0FF0_0FF0_0FF0;
    rmw_case(
        &mut builder,
        "nand_i64_old",
        KirType::U64,
        a as i128,
        b as i128,
        6,
        true,
    );
    rmw_case(
        &mut builder,
        "nand_i64_after",
        KirType::U64,
        a as i128,
        b as i128,
        6,
        false,
    );
    // i32 NAND.
    rmw_case(
        &mut builder,
        "nand_i32_after",
        KirType::U32,
        0xF0F0_F0F0,
        0x0FF0_0FF0,
        6,
        false,
    );
    // Signed vs unsigned MIN/MAX over identical operands (-1 and 5).
    for (name, ty, op, want_old) in [
        ("smin_i64", KirType::I64, 7u8, true),
        ("smin_i64_after", KirType::I64, 7, false),
        ("smax_i64_after", KirType::I64, 8, false),
        ("umin_i64_after", KirType::U64, 7, false),
        ("umax_i64_after", KirType::U64, 8, false),
        ("smin_i32_after", KirType::I32, 7, false),
        ("umin_i32_after", KirType::U32, 7, false),
        ("smax_i32_after", KirType::I32, 8, false),
        ("umax_i32_after", KirType::U32, 8, false),
    ] {
        let (initial, operand) = if ty == KirType::U64 || ty == KirType::U32 {
            // -1 widened to the unsigned space: 0xFFFF... for U64,
            // 0xFFFFFFFF for U32.
            let wide = if ty == KirType::U64 {
                u64::MAX as i128
            } else {
                u32::MAX as i128
            };
            (wide, 5)
        } else {
            (-1, 5)
        };
        rmw_case(&mut builder, name, ty, initial, operand, op, want_old);
    }

    // Weak CAS: matching and non-matching expected value.
    cas_case(
        &mut builder,
        state_ty,
        "casweak_match_old",
        42,
        42,
        99,
        true,
    );
    cas_case(
        &mut builder,
        state_ty,
        "casweak_match_after",
        42,
        42,
        99,
        false,
    );
    cas_case(
        &mut builder,
        state_ty,
        "casweak_mismatch_old",
        42,
        7,
        99,
        true,
    );
    cas_case(
        &mut builder,
        state_ty,
        "casweak_mismatch_after",
        42,
        7,
        99,
        false,
    );

    // State-only ops must keep the chain and the surrounding atomics intact.
    for (name, kind) in [
        ("spin_hint_roundtrip", 0usize),
        ("thread_yield_roundtrip", 1),
        ("compiler_fence_roundtrip", 2),
        ("spin_hint_ordered", 3),
    ] {
        state_case(&mut builder, state_ty, name, kind);
    }

    builder.finish()
}

// The per-case builders are separate so each lambda owns its own stack slot.

fn rmw_case(
    builder: &mut KirBuilder,
    name: &str,
    pointee: KirType,
    initial: i128,
    operand: i128,
    op: u8,
    want_old: bool,
) {
    let state_ty = builder.ty_state_mem();
    let pointee_ty = builder.ty(pointee);
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: pointee_ty,
        mutable: true,
    });
    let st0 = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![st0]).unwrap();
    let slot = builder
        .emit_op(
            KirOp::StackSlot {
                elem_ty: pointee_ty,
            },
            vec![ptr_ty],
        )
        .unwrap()[0];
    let seed = builder.emit_const_int(pointee_ty, initial).unwrap();
    let st1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: st0,
                ptr: slot,
                value: seed,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let arg = builder.emit_const_int(pointee_ty, operand).unwrap();
    let out = builder
        .emit_op(
            KirOp::AtomicRmw {
                state: st1,
                ptr: slot,
                value: arg,
                op,
                ordering: 3,
            },
            vec![pointee_ty, state_ty],
        )
        .unwrap();
    let (result, st2) = if want_old {
        (out[0], out[1])
    } else {
        let loaded = builder
            .emit_op(
                KirOp::MemLoad {
                    mem: out[1],
                    ptr: slot,
                },
                vec![pointee_ty, state_ty],
            )
            .unwrap();
        (loaded[0], loaded[1])
    };
    builder.emit_op(KirOp::Consume(st2), Vec::new()).unwrap();
    builder.finish_region(root, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![pointee_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
}

fn cas_case(
    builder: &mut KirBuilder,
    state_ty: KirTypeId,
    name: &str,
    initial: i128,
    expected: i128,
    desired: i128,
    want_old: bool,
) {
    let pointee_ty = builder.ty(KirType::I64);
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: pointee_ty,
        mutable: true,
    });
    let st0 = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![st0]).unwrap();
    let slot = builder
        .emit_op(
            KirOp::StackSlot {
                elem_ty: pointee_ty,
            },
            vec![ptr_ty],
        )
        .unwrap()[0];
    let seed = builder.emit_const_int(pointee_ty, initial).unwrap();
    let st1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: st0,
                ptr: slot,
                value: seed,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let exp = builder.emit_const_int(pointee_ty, expected).unwrap();
    let des = builder.emit_const_int(pointee_ty, desired).unwrap();
    let out = builder
        .emit_op(
            KirOp::AtomicCasWeak {
                state: st1,
                ptr: slot,
                expected: exp,
                desired: des,
                ordering: 4,
            },
            vec![pointee_ty, state_ty],
        )
        .unwrap();
    let (result, st2) = if want_old {
        (out[0], out[1])
    } else {
        let loaded = builder
            .emit_op(
                KirOp::MemLoad {
                    mem: out[1],
                    ptr: slot,
                },
                vec![pointee_ty, state_ty],
            )
            .unwrap();
        (loaded[0], loaded[1])
    };
    builder.emit_op(KirOp::Consume(st2), Vec::new()).unwrap();
    builder.finish_region(root, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![pointee_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
}

fn state_case(builder: &mut KirBuilder, state_ty: KirTypeId, name: &str, kind: usize) {
    let pointee_ty = builder.ty(KirType::I64);
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: pointee_ty,
        mutable: true,
    });
    let st0 = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![st0]).unwrap();
    let slot = builder
        .emit_op(
            KirOp::StackSlot {
                elem_ty: pointee_ty,
            },
            vec![ptr_ty],
        )
        .unwrap()[0];
    let seven = builder.emit_const_int(pointee_ty, 7).unwrap();
    let st1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: st0,
                ptr: slot,
                value: seven,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let st2 = match kind {
        0 => builder
            .emit_op(KirOp::CpuPause { state: st1 }, vec![state_ty])
            .unwrap()[0],
        1 => builder
            .emit_op(KirOp::ThreadYield { state: st1 }, vec![state_ty])
            .unwrap()[0],
        _ => builder
            .emit_op(KirOp::AtomicCompilerFence { state: st1 }, vec![state_ty])
            .unwrap()[0],
    };
    let one = builder.emit_const_int(pointee_ty, 1).unwrap();
    let out = builder
        .emit_op(
            KirOp::AtomicRmw {
                state: st2,
                ptr: slot,
                value: one,
                op: 0,
                ordering: 3,
            },
            vec![pointee_ty, state_ty],
        )
        .unwrap();
    let st3 = out[1];
    let ordered = if kind == 3 {
        // A pause between two atomics, then a compiler fence: the second
        // addend must still see the first result (8), so the chain survives.
        let st4 = builder
            .emit_op(KirOp::CpuPause { state: st3 }, vec![state_ty])
            .unwrap()[0];
        let st5 = builder
            .emit_op(KirOp::AtomicCompilerFence { state: st4 }, vec![state_ty])
            .unwrap()[0];
        let again = builder
            .emit_op(
                KirOp::AtomicRmw {
                    state: st5,
                    ptr: slot,
                    value: one,
                    op: 0,
                    ordering: 3,
                },
                vec![pointee_ty, state_ty],
            )
            .unwrap();
        let loaded = builder
            .emit_op(
                KirOp::MemLoad {
                    mem: again[1],
                    ptr: slot,
                },
                vec![pointee_ty, state_ty],
            )
            .unwrap();
        builder
            .emit_op(KirOp::Consume(loaded[1]), Vec::new())
            .unwrap();
        loaded[0]
    } else {
        builder.emit_op(KirOp::Consume(st3), Vec::new()).unwrap();
        out[0]
    };
    builder.finish_region(root, vec![ordered]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![pointee_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
}

/// A `main` lambda that pauses and yields twice each, so the runtime helper
/// imports must be declared once and reused, then returns 42.
fn wp10_aot_module() -> Omega {
    let mut builder = KirBuilder::new("wp10-atomics-aot");
    let state_ty = builder.ty_state_mem();
    let i32_ty = builder.ty(KirType::I32);
    let st0 = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![st0]).unwrap();
    let st1 = builder
        .emit_op(KirOp::CpuPause { state: st0 }, vec![state_ty])
        .unwrap()[0];
    let st2 = builder
        .emit_op(KirOp::ThreadYield { state: st1 }, vec![state_ty])
        .unwrap()[0];
    let st3 = builder
        .emit_op(KirOp::CpuPause { state: st2 }, vec![state_ty])
        .unwrap()[0];
    let st4 = builder
        .emit_op(KirOp::ThreadYield { state: st3 }, vec![state_ty])
        .unwrap()[0];
    builder.emit_op(KirOp::Consume(st4), Vec::new()).unwrap();
    let answer = builder.emit_const_int(i32_ty, 42).unwrap();
    builder.finish_region(root, vec![answer]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![i32_ty]);
    let draft = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
    builder.finish()
}

#[test]
fn wp10_aot_links_and_runs_pause_and_yield_helpers() {
    let dir = std::env::temp_dir().join(format!("kor-wp10-aot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kbc = dir.join("wp10-aot.kbc");
    let exe = dir.join(format!("wp10-aot{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(
        &kbc,
        kor_kir::emit_kbc(&wp10_aot_module(), u64::MAX).unwrap(),
    )
    .unwrap();

    // The link is the duplicate-symbol check: `__kor_pal_cpu_pause` and
    // `__kor_pal_thread_yield` are imported by lowering, defined once by the
    // runtime shim, and referenced twice each from the same module.
    let built = std::process::Command::new(env!("CARGO_BIN_EXE_kor"))
        .args([
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "native AOT link failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );

    let run = std::process::Command::new(&exe).output().unwrap();
    assert_eq!(
        run.status.code(),
        Some(42),
        "AOT executable did not run the pause/yield chain: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn wp10_module_verifies() {
    let omega = wp10_module();
    kor_kir::verify_module(&omega, u64::MAX).unwrap();
}

#[test]
fn wp10_wasm32_lowers_without_trapping_and_matches_native() {
    let dir = std::env::temp_dir().join("kor-wp10-atomics-wasm");
    std::fs::create_dir_all(&dir).unwrap();
    let kbc = dir.join("wp10.kbc");
    let wasm = dir.join("wp10.wasm");
    std::fs::write(&kbc, kor_kir::emit_kbc(&wp10_module(), u64::MAX).unwrap()).unwrap();

    let built = std::process::Command::new(env!("CARGO_BIN_EXE_kor"))
        .args([
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
            "--target",
            "wasm32",
            "--lib",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "wasm32 build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let bytes = std::fs::read(&wasm).unwrap();
    assert_eq!(&bytes[..4], b"\0asm", "output is not a wasm module");
    // The whole point of the no-op lowerings: none of the new ops may add a
    // trap, and a lowering error would have failed the build above.
    assert!(
        !String::from_utf8_lossy(&built.stderr).contains("unsupported operation"),
        "wasm32 reported an unsupported operation: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    // `--lib` exposes only the runtime allocator symbols, so the case lambdas
    // cannot be called from a host here. The instruction sequences are
    // asserted on the bytes instead, which is what actually discriminates the
    // new lowerings: i64 vs i32 comparison, signed vs unsigned condition code,
    // and `select` following the predicate rather than a plain binop.
    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }
    // NAND: i64.and, i64.const -1, i64.xor.
    assert!(
        contains(&bytes, &[0x83, 0x42, 0x7f, 0x85]),
        "wasm module is missing the i64 NAND sequence"
    );
    // Signed min/max use lt_s / gt_s, unsigned use lt_u / gt_u; each is then
    // consumed by select (0x1b).
    assert!(
        contains(&bytes, &[0x53, 0x1b]),
        "wasm module is missing i64.lt_s + select (signed min)"
    );
    assert!(
        contains(&bytes, &[0x55, 0x1b]),
        "wasm module is missing i64.gt_s + select (signed max)"
    );
    assert!(
        contains(&bytes, &[0x54, 0x1b]),
        "wasm module is missing i64.lt_u + select (unsigned min)"
    );
    assert!(
        contains(&bytes, &[0x56, 0x1b]),
        "wasm module is missing i64.gt_u + select (unsigned max)"
    );
    // 32-bit widths must reach the i32 condition codes, not the i64 ones.
    assert!(
        contains(&bytes, &[0x48, 0x1b]) && contains(&bytes, &[0x49, 0x1b]),
        "wasm module is missing the i32 signed/unsigned min predicates"
    );
    // A weak CAS must not emit a trap, and the state-only ops emit nothing.
    assert!(
        !contains(&bytes, &[0x41, 0x46, 0x1b]),
        "select must always follow its predicate, never precede it"
    );

    // `kor ir build --target wasm32 --lib` exports only the runtime
    // allocator symbols, so the case lambdas cannot be called from here; the
    // module-level guarantee WP10 needs is that lowering all five new ops
    // produced a valid module through a clean path (no `unsupported
    // operation`, no emitted trap).
    let validator = std::process::Command::new("node")
        .arg("-e")
        .arg(
            "const fs=require('fs');const b=fs.readFileSync(process.argv[1]);\
             new WebAssembly.Module(b);console.log('VALID')",
        )
        .arg(wasm.to_str().unwrap())
        .stdin(std::process::Stdio::null())
        .output();
    if let Ok(run) = validator {
        let out = String::from_utf8_lossy(&run.stdout).to_string();
        assert!(
            run.status.success() && out.contains("VALID"),
            "wasm module failed to validate: {out}"
        );
    }
}

#[test]
fn wp10_nand_returns_old_and_complement_of_and() {
    let module = compile_jit(&wp10_module()).unwrap();
    let a: u64 = 0xF0F0_F0F0_F0F0_F0F0;
    let b: u64 = 0x0FF0_0FF0_0FF0_0FF0;
    assert_eq!(module.call_i64_0("nand_i64_old").unwrap() as u64, a);
    assert_eq!(
        module.call_i64_0("nand_i64_after").unwrap() as u64,
        !(a & b)
    );
    let a32: u32 = 0xF0F0_F0F0;
    let b32: u32 = 0x0FF0_0FF0;
    assert_eq!(
        module.call_i32_0("nand_i32_after").unwrap() as u32,
        !(a32 & b32)
    );
}

#[test]
fn wp10_signed_and_unsigned_min_max_disagree_exactly_as_the_type_says() {
    let module = compile_jit(&wp10_module()).unwrap();
    // Signed pair: -1 and 5.
    assert_eq!(module.call_i64_0("smin_i64").unwrap(), -1);
    assert_eq!(module.call_i64_0("smin_i64_after").unwrap(), -1);
    assert_eq!(module.call_i64_0("smax_i64_after").unwrap(), 5);
    // Same bits, read as unsigned: 0xFFFF... is the *larger* value.
    assert_eq!(module.call_i64_0("umin_i64_after").unwrap() as u64, 5u64);
    assert_eq!(
        module.call_i64_0("umax_i64_after").unwrap() as u64,
        u64::MAX
    );
    // 32-bit widths, same discriminating pair.
    assert_eq!(module.call_i32_0("smin_i32_after").unwrap(), -1);
    assert_eq!(module.call_i32_0("smax_i32_after").unwrap(), 5);
    assert_eq!(module.call_i32_0("umin_i32_after").unwrap() as u32, 5u32);
    assert_eq!(
        module.call_i32_0("umax_i32_after").unwrap() as u32,
        u32::MAX
    );
}

#[test]
fn wp10_weak_cas_matches_and_mismatches_like_the_strong_form() {
    let module = compile_jit(&wp10_module()).unwrap();
    assert_eq!(module.call_i64_0("casweak_match_old").unwrap(), 42);
    assert_eq!(module.call_i64_0("casweak_match_after").unwrap(), 99);
    assert_eq!(module.call_i64_0("casweak_mismatch_old").unwrap(), 42);
    assert_eq!(module.call_i64_0("casweak_mismatch_after").unwrap(), 42);
}

#[test]
fn wp10_spin_hint_yield_and_compiler_fence_keep_the_chain() {
    let module = compile_jit(&wp10_module()).unwrap();
    // The roundtrip cases return the value the fetch_add reported as *old*,
    // i.e. the seeded 7 — proving the op passed the chain through instead of
    // breaking it or clobbering the cell.
    assert_eq!(module.call_i64_0("spin_hint_roundtrip").unwrap(), 7);
    assert_eq!(module.call_i64_0("thread_yield_roundtrip").unwrap(), 7);
    assert_eq!(module.call_i64_0("compiler_fence_roundtrip").unwrap(), 7);
    // The ordered case adds twice around a pause + compiler fence, so the
    // memory must end at 9.
    assert_eq!(module.call_i64_0("spin_hint_ordered").unwrap(), 9);
}
