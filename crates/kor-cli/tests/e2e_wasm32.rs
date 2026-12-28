#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 48 (Faz 2): `kor build --target wasm32` end-to-end proofs —
//! the generated modules are instantiated live in Node.js (V8) and the
//! exports exercised through the JS host (BigInt i64 surface, DataView
//! over linear memory). The kor1 worker is built once from the
//! committed seed (the same way `cargo xtask bootstrap` materializes
//! it) and driven through `$KOR1_BIN`. Tests skip silently when `node`
//! is not on PATH.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kor_kir::{
    CallingConv, KirBuilder, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega, emit_kbc,
};

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let root = kor1_root();
        let tag = format!("kor-e2e-wasm32-{}", std::process::id());
        let exe = std::env::temp_dir().join(format!("{tag}.exe"));
        let seed_exe = std::env::temp_dir().join(format!("{tag}-seed.exe"));
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_file(&seed_exe);
        let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
        let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).unwrap();
        let seed_dir = std::env::temp_dir().join(format!("{tag}-seeddir"));
        let _ = std::fs::remove_dir_all(&seed_dir);
        std::fs::create_dir_all(&seed_dir).unwrap();
        let seed_kbc = seed_dir.join("seed.kbc");
        std::fs::write(&seed_kbc, &raw).unwrap();
        let build_seed = Command::new(kor())
            .arg("ir")
            .arg("build")
            .arg(&seed_kbc)
            .arg("-o")
            .arg(&seed_exe)
            .output()
            .unwrap();
        assert!(build_seed.status.success(), "{build_seed:?}");
        let build = Command::new(&seed_exe)
            .current_dir(&root)
            .arg("build")
            .arg(root.join("kor1/main.kr"))
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let _ = std::fs::remove_dir_all(&seed_dir);
        let _ = std::fs::remove_file(&seed_exe);
        exe
    })
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut command = Command::new(kor());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", &worker)
        .env("KOR1_NO_CACHE", "1");
    let out = command.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn project_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kor-e2e-wasm32-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    std::fs::write(path, content).unwrap();
}

fn run_node(script: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new("node")
        .arg(script)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const SAMPLE_LIB: &str = r#"module samplelib

@kabi
export enum EngineErr: u8 {
    None,
    DivZero,
    Overflow
}

@kabi
export enum RayErr: u8 {
    Bad,
    Miss
}

@kabi
export struct RayHit {
    export t: f64
    export n: i32
}

@kabi
export class Counter {
    v: i64
    w: i64

    export init(v: i64, w: i64) {
        this.v = v
        this.w = w
    }

    export inout func add(by: i64): i64 {
        this.v += by
        return this.v
    }

    destroy {
    }
}

@kabi
export func hit_count(s: str): u64 => s.len.toU64()

@kabi
export func hit_make(id: i32, t: f64): RayHit => RayHit { t: t, n: id }

@kabi
export func hit_bump(inout h: RayHit, by: i32) {
    h.n += by
}

@kabi
export func counter_new(initV: i64, initW: i64): Counter => Counter(initV, initW)

@kabi
export func counter_add(inout c: Counter, by: i64): i64 => c.add(by)

@kabi
export func div_maybe(a: i64, b: i64, inout acc: i64): i32 ! RayErr {
    if b == 0 {
        throw RayErr.Miss
    }
    acc = a / b
    return 0
}

@kabi
export func checked_div(a: i64, b: i64): i64 ! EngineErr {
    if b == 0 {
        throw EngineErr.DivZero
    }
    return a / b
}

@kabi
export func bump_scalar(inout x: i32, by: i32): i32 {
    x += by
    return x
}
"#;

const LIB_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
const expectedHash = BigInt(process.argv[3]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  const mem = () => new DataView(e.memory.buffer);
  const fails = [];
  const check = (name, cond, extra) => {
    console.log((cond ? 'ok   ' : 'FAIL ') + name + (extra ? ' ' + extra : ''));
    if (!cond) fails.push(name);
  };
  check('kor_abi_hash', BigInt.asUintN(64, e.kor_abi_hash()) === expectedHash);
  const alloc = (n) => Number(e.kor_wasm_alloc(BigInt(n), 8n));
  // KorStr travels as a pointer to the 16-byte {ptr, len} struct.
  const sptr = alloc(16);
  const text = 'hello';
  for (let i = 0; i < text.length; i++) mem().setUint8(sptr + i, text.charCodeAt(i));
  const kptr = alloc(16);
  mem().setBigUint64(kptr, BigInt(sptr), true);
  mem().setBigUint64(kptr + 8, 5n, true);
  check('hit_count KorStr', e.hit_count(BigInt(kptr)) === 5n);
  // RayHit through an out_result pointer, read back with DataView.
  const rptr = alloc(16);
  e.hit_make(7, 2.5, BigInt(rptr));
  const t = mem().getFloat64(rptr, true);
  const n = mem().getInt32(rptr + 8, true);
  check('hit_make DataView', t === 2.5 && n === 7, `t=${t} n=${n}`);
  e.hit_bump(BigInt(rptr), 3);
  check('hit_bump', mem().getInt32(rptr + 8, true) === 10);
  // Scalar inout writeback.
  const xptr = alloc(8);
  mem().setInt32(xptr, 10, true);
  const bumped = e.bump_scalar(BigInt(xptr), 32);
  check('bump_scalar inout', bumped === 42 && mem().getInt32(xptr, true) === 42);
  // Fallible checked_div: status + out slots.
  const optr = alloc(8);
  const eptr = alloc(8);
  mem().setInt32(eptr, -7, true);
  const st = e.checked_div(84n, 2n, BigInt(optr), BigInt(eptr));
  check('checked_div ok', st === 0 && mem().getBigInt64(optr, true) === 42n);
  mem().setInt32(eptr, -7, true);
  const st2 = e.checked_div(10n, 0n, BigInt(optr), BigInt(eptr));
  check('checked_div err', st2 !== 0 && mem().getInt32(eptr, true) === 1);
  // Counter handle lifecycle incl. destroy.
  const cptr = e.counter_new(40n, 2n);
  check('counter_new nonnull', cptr !== 0n);
  check('counter_add', e.counter_add(cptr, 2n) === 42n);
  e.Counter_destroy(cptr);
  check('Counter_destroy ran', true);
  if (fails.length) { console.log('FAILURES:', fails.join(',')); process.exit(1); }
  console.log('ALL_OK');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"##;

const SIMD_KERNEL: &str = r#"module main

import sys.simd { Simd }

func main(): i32 uses { Alloc.Heap } {
    let a = Simd<i32, 4>.splat(10)
    let b = Simd<i32, 4>.splat(3)
    let c = (a + b) * (a - b)
    if c.extract(0) != 91 {
        return -1
    }
    let mask = a.cmpGt(b)
    let sel = mask.select(Simd<i32, 4>.splat(111), Simd<i32, 4>.splat(222))
    if sel.extract(2) != 111 {
        return -6
    }
    let rep = Simd<i32, 4>.splat(7).replace(2, 42)
    if rep.reduceMax() != 42 {
        return -10
    }
    let f = Simd<f32, 4>.splat(1.5) + Simd<f32, 4>.splat(2.5)
    if f.extract(1) != 4.0 {
        return -12
    }
    let sh = a.shuffle4(b, 1, 2, 0, 3)
    if sh.extract(0) != 10 {
        return -13
    }
    return 42
}
"#;

const MAIN42: &str = r#"module main

func sumTo(n: i32): i32 {
    let acc: i32 = 0
    let i: i32 = 1
    while i <= n {
        acc += i
        i += 1
    }
    return acc
}

func pick(x: i32): i32 {
    if x > 10 {
        return 100
    }
    return 7
}

func main(): i32 uses { Alloc.Heap } {
    let s = sumTo(8)
    if s != 36 {
        return -1
    }
    if pick(42) != 100 {
        return -2
    }
    if pick(3) != 7 {
        return -3
    }
    let a: i64 = 84
    let b: i64 = 2
    if a / b != 42 {
        return -4
    }
    return 42
}
"#;

const REJECT_SRC: &str = r#"module main

export raw @trust_effects(Fs.Read) extern "C" func kor_rt_fs_list_dir(
    pathPtr: u8 ro*,
    pathLen: usize,
    outPtr: u8 ro*,
    outCap: usize
): i64 uses { Fs.Read }

func main(): i32 uses { Alloc.Heap, Fs.Read } {
    let n: i64 = raw {
        kor_rt_fs_list_dir(ptrNull<u8>(), 0, ptrNull<u8>(), 0)
    }
    if n < 0 {
        return 3
    }
    return 42
}
"#;

const MAIN_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main() =', got); process.exit(1); }
  console.log('ok main() === 42');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"##;

const SIMD_SHIFT_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  const expected = {
    u32_splat_shl: 16,
    u32_splat_shru: 0x08000000,
    u32_rotate12: 0x67812345,
    u32_lane_shl: 144,
    u32_lane_shru: 4,
    u8_splat_shl_mask: 6,
    u8_splat_shru_mask: 0x40,
    u8_lane_shl_mask: 6,
    u8_lane_shru_mask: 0x40,
    u16_splat_shl_mask: 6,
    u16_lane_shl_mask: 6,
    u16_lane_shru_mask: 0x4000,
    u64_splat_shl: 16,
    u64_splat_shru: 0x10000000,
    u64_lane_shru: 0x10000000,
  };
  const fails = [];
  for (const [name, want] of Object.entries(expected)) {
    if (typeof e[name] !== 'function') {
      console.log('FAIL missing export ' + name);
      fails.push(name);
      continue;
    }
    const got = e[name]();
    const ok = (got >>> 0) === (want >>> 0);
    console.log((ok ? 'ok   ' : 'FAIL ') + name + ' got=' + (got >>> 0) + ' want=' + (want >>> 0));
    if (!ok) fails.push(name);
  }
  if (fails.length) { console.log('FAILURES:', fails.join(',')); process.exit(1); }
  console.log('ALL_OK');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"##;

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn wasm32_kabi_library_runs_live_in_node_with_dataview() {
    if !node_available() {
        return;
    }
    let dir = project_dir("kabi-library");
    let entry = dir.join("samplelib.kr");
    write(&entry, SAMPLE_LIB);
    // Expected ABI hash from the bind model (single source of truth).
    let abi_json = dir.join("sample.kabi.json");
    let (code, out, err) = run_kor(
        &[
            "bind",
            entry.to_str().unwrap(),
            "--abi-out",
            abi_json.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(code, 0, "kor bind failed: {out} {err}");
    let abi_text = std::fs::read_to_string(&abi_json).unwrap();
    let abi: serde_json::Value = serde_json::from_str(&abi_text).unwrap();
    let hash = abi
        .get("abiHash")
        .and_then(serde_json::Value::as_str)
        .unwrap()
        .to_string();
    let wasm = dir.join("samplelib.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            "--lib",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(
        code, 0,
        "kor build --target wasm32 --lib failed: {out} {err}"
    );
    let driver = dir.join("driver.js");
    write(&driver, LIB_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[wasm.to_str().unwrap(), &hash]);
    assert_eq!(code, 0, "node driver failed: {out} {err}");
    assert!(
        out.contains("ALL_OK"),
        "driver output missing ALL_OK: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Clone, Copy)]
struct SimdShiftShape {
    elem_ty: KirTypeId,
    simd_ty: KirTypeId,
    op: u8,
}

fn push_simd_shift_result(
    builder: &mut KirBuilder,
    shape: SimdShiftShape,
    lhs: KirValId,
    rhs: KirValId,
    lane: u8,
) -> KirValId {
    let i32_ty = builder.ty_i32();
    let shifted = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs,
                rhs,
                op: shape.op,
            },
            vec![shape.simd_ty],
        )
        .unwrap()[0];
    let extracted = builder
        .emit_op(
            KirOp::SimdExtract { vec: shifted, lane },
            vec![shape.elem_ty],
        )
        .unwrap()[0];
    if shape.elem_ty == i32_ty {
        extracted
    } else {
        builder
            .emit_op(
                KirOp::IntCast {
                    val: extracted,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0]
    }
}

fn finish_shift_lambda(
    builder: &mut KirBuilder,
    name: &str,
    region: kor_kir::KirRegionId,
    result: KirValId,
) {
    let i32_ty = builder.ty_i32();
    builder.finish_region(region, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(Vec::new(), vec![i32_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, region);
}

fn simd_splat_shift_lambda(
    builder: &mut KirBuilder,
    name: &str,
    shape: SimdShiftShape,
    lhs_value: i128,
    rhs_value: i128,
) {
    let region = builder.begin_region(Vec::new()).unwrap();
    let lhs_scalar = builder.emit_const_int(shape.elem_ty, lhs_value).unwrap();
    let rhs_scalar = builder.emit_const_int(shape.elem_ty, rhs_value).unwrap();
    let lhs = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: shape.simd_ty,
                val: lhs_scalar,
            },
            vec![shape.simd_ty],
        )
        .unwrap()[0];
    let rhs = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: shape.simd_ty,
                val: rhs_scalar,
            },
            vec![shape.simd_ty],
        )
        .unwrap()[0];
    let result = push_simd_shift_result(builder, shape, lhs, rhs, 0);
    finish_shift_lambda(builder, name, region, result);
}

fn simd_lanes(
    builder: &mut KirBuilder,
    elem_ty: KirTypeId,
    simd_ty: KirTypeId,
    lanes: &[i128],
) -> KirValId {
    let first = builder.emit_const_int(elem_ty, lanes[0]).unwrap();
    let mut vec = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty,
                val: first,
            },
            vec![simd_ty],
        )
        .unwrap()[0];
    for (lane, value) in lanes.iter().enumerate().skip(1) {
        let scalar = builder.emit_const_int(elem_ty, *value).unwrap();
        vec = builder
            .emit_op(
                KirOp::SimdReplace {
                    vec,
                    val: scalar,
                    lane: u8::try_from(lane).unwrap(),
                },
                vec![simd_ty],
            )
            .unwrap()[0];
    }
    vec
}

fn simd_lane_shift_lambda(
    builder: &mut KirBuilder,
    name: &str,
    shape: SimdShiftShape,
    lhs_lanes: &[i128],
    rhs_lanes: &[i128],
    out_lane: u8,
) {
    let region = builder.begin_region(Vec::new()).unwrap();
    let lhs = simd_lanes(builder, shape.elem_ty, shape.simd_ty, lhs_lanes);
    let rhs = simd_lanes(builder, shape.elem_ty, shape.simd_ty, rhs_lanes);
    let result = push_simd_shift_result(builder, shape, lhs, rhs, out_lane);
    finish_shift_lambda(builder, name, region, result);
}

fn simd_rotate_lambda(
    builder: &mut KirBuilder,
    name: &str,
    u32_ty: KirTypeId,
    u32x4: KirTypeId,
    value: i128,
) {
    let i32_ty = builder.ty_i32();
    let region = builder.begin_region(Vec::new()).unwrap();
    let x_scalar = builder.emit_const_int(u32_ty, value).unwrap();
    let x = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: x_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shr_scalar = builder.emit_const_int(u32_ty, 12).unwrap();
    let shr_amt = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: shr_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shl_scalar = builder.emit_const_int(u32_ty, 20).unwrap();
    let shl_amt = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: shl_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shifted_right = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: x,
                rhs: shr_amt,
                op: 10,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shifted_left = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: x,
                rhs: shl_amt,
                op: 9,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let rotated = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: shifted_right,
                rhs: shifted_left,
                op: 7,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let extracted = builder
        .emit_op(
            KirOp::SimdExtract {
                vec: rotated,
                lane: 0,
            },
            vec![u32_ty],
        )
        .unwrap()[0];
    let result = builder
        .emit_op(
            KirOp::IntCast {
                val: extracted,
                dst_ty: i32_ty,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    finish_shift_lambda(builder, name, region, result);
}

fn simd_shift_module() -> Omega {
    let mut builder = KirBuilder::new("simd-shifts");
    let u8_ty = builder.ty(KirType::U8);
    let u8x16 = builder.ty(KirType::Simd {
        elem: u8_ty,
        lanes: 16,
    });
    let u16_ty = builder.ty(KirType::U16);
    let u16x8 = builder.ty(KirType::Simd {
        elem: u16_ty,
        lanes: 8,
    });
    let u32_ty = builder.ty(KirType::U32);
    let u32x4 = builder.ty(KirType::Simd {
        elem: u32_ty,
        lanes: 4,
    });
    let u64_ty = builder.ty(KirType::U64);
    let u64x2 = builder.ty(KirType::Simd {
        elem: u64_ty,
        lanes: 2,
    });

    let u32_shl = SimdShiftShape {
        elem_ty: u32_ty,
        simd_ty: u32x4,
        op: 9,
    };
    let u32_shru = SimdShiftShape {
        elem_ty: u32_ty,
        simd_ty: u32x4,
        op: 10,
    };
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u32_splat_shl",
        u32_shl,
        0x8000_0001,
        4,
    );
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u32_splat_shru",
        u32_shru,
        0x8000_0001,
        4,
    );
    simd_rotate_lambda(
        &mut builder,
        "__kabi_export__u32_rotate12",
        u32_ty,
        u32x4,
        0x1234_5678,
    );
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u32_lane_shl",
        u32_shl,
        &[3, 5, 7, 9],
        &[1, 2, 3, 4],
        3,
    );
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u32_lane_shru",
        u32_shru,
        &[0x10, 0x20, 0x30, 0x40],
        &[1, 2, 3, 4],
        3,
    );

    let u8_shl = SimdShiftShape {
        elem_ty: u8_ty,
        simd_ty: u8x16,
        op: 9,
    };
    let u8_shru = SimdShiftShape {
        elem_ty: u8_ty,
        simd_ty: u8x16,
        op: 10,
    };
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u8_splat_shl_mask",
        u8_shl,
        3,
        9,
    );
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u8_splat_shru_mask",
        u8_shru,
        0x81,
        9,
    );
    let mut u8_rhs_mask = [0i128; 16];
    u8_rhs_mask[3] = 9;
    let mut u8_lhs_shl = [0i128; 16];
    u8_lhs_shl[3] = 3;
    let mut u8_lhs_shru = [0i128; 16];
    u8_lhs_shru[3] = 0x81;
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u8_lane_shl_mask",
        u8_shl,
        &u8_lhs_shl,
        &u8_rhs_mask,
        3,
    );
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u8_lane_shru_mask",
        u8_shru,
        &u8_lhs_shru,
        &u8_rhs_mask,
        3,
    );

    let u16_shl = SimdShiftShape {
        elem_ty: u16_ty,
        simd_ty: u16x8,
        op: 9,
    };
    let u16_shru = SimdShiftShape {
        elem_ty: u16_ty,
        simd_ty: u16x8,
        op: 10,
    };
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u16_splat_shl_mask",
        u16_shl,
        3,
        17,
    );
    let mut u16_rhs_mask = [0i128; 8];
    u16_rhs_mask[3] = 17;
    let mut u16_lhs_shl = [0i128; 8];
    u16_lhs_shl[3] = 3;
    let mut u16_lhs_shru = [0i128; 8];
    u16_lhs_shru[3] = 0x8001;
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u16_lane_shl_mask",
        u16_shl,
        &u16_lhs_shl,
        &u16_rhs_mask,
        3,
    );
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u16_lane_shru_mask",
        u16_shru,
        &u16_lhs_shru,
        &u16_rhs_mask,
        3,
    );

    let u64_shl = SimdShiftShape {
        elem_ty: u64_ty,
        simd_ty: u64x2,
        op: 9,
    };
    let u64_shru = SimdShiftShape {
        elem_ty: u64_ty,
        simd_ty: u64x2,
        op: 10,
    };
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u64_splat_shl",
        u64_shl,
        0x1_0000_0001,
        4,
    );
    simd_splat_shift_lambda(
        &mut builder,
        "__kabi_export__u64_splat_shru",
        u64_shru,
        0x1_0000_0000,
        4,
    );
    simd_lane_shift_lambda(
        &mut builder,
        "__kabi_export__u64_lane_shru",
        u64_shru,
        &[0x10, 0x1_0000_0000],
        &[1, 4],
        1,
    );
    builder.finish()
}

#[test]
fn wasm32_simd128_shift_ops_run_live_in_node() {
    if !node_available() {
        return;
    }
    let dir = project_dir("simd-shifts");
    let kbc = dir.join("simd_shifts.kbc");
    let wasm = dir.join("simd_shifts.wasm");
    let omega = simd_shift_module();
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    std::fs::write(&kbc, emit_kbc(&omega, u64::MAX).unwrap()).unwrap();
    let built = Command::new(kor())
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
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "kor ir build --target wasm32 --lib failed: stdout={} stderr={}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    let wasm_bytes = std::fs::read(&wasm).unwrap();
    assert!(
        wasm_bytes
            .windows(3)
            .any(|window| window == [0xfd, 0xab, 0x01].as_slice()),
        "module is missing i32x4.shl (0xFD 171)"
    );
    assert!(
        wasm_bytes
            .windows(3)
            .any(|window| window == [0xfd, 0xad, 0x01].as_slice()),
        "module is missing i32x4.shr_u (0xFD 173)"
    );
    let driver = dir.join("driver.js");
    write(&driver, SIMD_SHIFT_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[wasm.to_str().unwrap()]);
    assert_eq!(code, 0, "node SIMD shift driver failed: {out} {err}");
    assert!(
        out.contains("ALL_OK"),
        "driver output missing ALL_OK: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_simd128_v128_kernel_runs_live_in_node() {
    if !node_available() {
        return;
    }
    let dir = project_dir("simd-kernel");
    let entry = dir.join("simd.kr");
    write(&entry, SIMD_KERNEL);
    let wasm = dir.join("simd.wasm");
    // The kor1 worker resolves `sys.simd` against the kor1 workspace, so
    // the build runs from the repo root (entry/output stay absolute).
    let root = kor1_root();
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(
        code, 0,
        "kor build --target wasm32 (simd) failed: {out} {err}"
    );
    let bytes = std::fs::read(&wasm).unwrap();
    assert!(
        bytes.windows(2).any(|w| w[0] == 0xfd),
        "module contains no 0xFD-prefixed SIMD instruction"
    );
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[wasm.to_str().unwrap()]);
    assert_eq!(code, 0, "node SIMD kernel failed: {out} {err}");
    assert!(out.contains("ok main() === 42"), "unexpected output: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_binary_main_and_deterministic_sha256() {
    if !node_available() {
        return;
    }
    let dir = project_dir("binary-main");
    let entry = dir.join("main42.kr");
    write(&entry, MAIN42);
    let first = dir.join("main42-a.wasm");
    let second = dir.join("main42-b.wasm");
    for output in [&first, &second] {
        let (code, out, err) = run_kor(
            &[
                "build",
                "--target",
                "wasm32",
                entry.to_str().unwrap(),
                "-o",
                output.to_str().unwrap(),
            ],
            &dir,
        );
        assert_eq!(code, 0, "kor build --target wasm32 failed: {out} {err}");
    }
    let bytes_a = std::fs::read(&first).unwrap();
    let bytes_b = std::fs::read(&second).unwrap();
    assert_eq!(
        sha256_hex(&bytes_a),
        sha256_hex(&bytes_b),
        "wasm32 output is not deterministic"
    );
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[first.to_str().unwrap()]);
    assert_eq!(code, 0, "node binary main failed: {out} {err}");
    assert!(out.contains("ok main() === 42"), "unexpected output: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_rejects_unsupported_native_os_import_cleanly() {
    if !node_available() {
        return;
    }
    let dir = project_dir("reject-os");
    let entry = dir.join("reject.kr");
    write(&entry, REJECT_SRC);
    let wasm = dir.join("reject.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_ne!(code, 0, "build unexpectedly succeeded: {out} {err}");
    assert!(
        err.contains("unsupported") && err.contains("kor_rt_fs_list_dir"),
        "stderr must name the unsupported symbol: {out} {err}"
    );
    assert!(!wasm.exists(), "no wasm output may be written on rejection");
    let _ = std::fs::remove_dir_all(&dir);
}

fn finish_wide_lambda(
    builder: &mut KirBuilder,
    name: &str,
    params: Vec<KirTypeId>,
    results: Vec<KirTypeId>,
    region: KirRegionId,
) {
    let sig = builder.ty_fn_sig(params, results);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, region);
}

fn cast(builder: &mut KirBuilder, val: KirValId, dst_ty: KirTypeId) -> KirValId {
    builder
        .emit_op(KirOp::IntCast { val, dst_ty }, vec![dst_ty])
        .unwrap()[0]
}

fn construct_u128(
    builder: &mut KirBuilder,
    lo: KirValId,
    hi: KirValId,
    wide_ty: KirTypeId,
) -> KirValId {
    let lo128 = cast(builder, lo, wide_ty);
    let hi128 = cast(builder, hi, wide_ty);
    let shift = builder.emit_const_int(wide_ty, 64).unwrap();
    let shifted = builder
        .emit_op(KirOp::ShlExact(hi128, shift), vec![wide_ty])
        .unwrap()[0];
    builder
        .emit_op(KirOp::BitOr(lo128, shifted), vec![wide_ty])
        .unwrap()[0]
}

fn fold_u128(
    builder: &mut KirBuilder,
    value: KirValId,
    wide_ty: KirTypeId,
    u64_ty: KirTypeId,
) -> KirValId {
    let mask = builder.emit_const_int(wide_ty, u64::MAX as i128).unwrap();
    let lo = builder
        .emit_op(KirOp::BitAnd(value, mask), vec![wide_ty])
        .unwrap()[0];
    let shift = builder.emit_const_int(wide_ty, 64).unwrap();
    let hi = builder
        .emit_op(KirOp::ShrExact(value, shift), vec![wide_ty])
        .unwrap()[0];
    let lo64 = cast(builder, lo, u64_ty);
    let hi64 = cast(builder, hi, u64_ty);
    builder
        .emit_op(KirOp::BitXor(lo64, hi64), vec![u64_ty])
        .unwrap()[0]
}

fn add_bin_u128_export(builder: &mut KirBuilder, name: &str, kind: &str) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    let a = builder.alloc_value(u64_ty);
    let b = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let wa = cast(builder, a, wide_ty);
    let wb = cast(builder, b, wide_ty);
    let value = match kind {
        "add_exact" => builder
            .emit_op(KirOp::AddExact(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "add_wrap" => builder
            .emit_op(KirOp::AddWrap(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "sub_exact" => builder
            .emit_op(KirOp::SubExact(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "sub_wrap" => builder
            .emit_op(KirOp::SubWrap(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "mul_exact" => builder
            .emit_op(KirOp::MulExact(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "mul_wrap" => builder
            .emit_op(KirOp::MulWrap(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "div" => builder
            .emit_op(KirOp::DivExact(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "rem" => builder
            .emit_op(KirOp::RemExact(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "and" => builder
            .emit_op(KirOp::BitAnd(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "or" => builder
            .emit_op(KirOp::BitOr(wa, wb), vec![wide_ty])
            .unwrap()[0],
        "xor" => builder
            .emit_op(KirOp::BitXor(wa, wb), vec![wide_ty])
            .unwrap()[0],
        _ => panic!("unknown kind {kind}"),
    };
    let folded = fold_u128(builder, value, wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        &format!("__kabi_export__{name}"),
        vec![u64_ty, u64_ty],
        vec![u64_ty],
        region,
    );
}

fn add_shift_export(
    builder: &mut KirBuilder,
    name: &str,
    left: bool,
    signed: bool,
    narrow_rhs: bool,
) {
    let wide_ty = builder.ty(if signed { KirType::I128 } else { KirType::U128 });
    let u64_ty = builder.ty(KirType::U64);
    let u32_ty = builder.ty(KirType::U32);
    let a = builder.alloc_value(u64_ty);
    let b = builder.alloc_value(u64_ty);
    let s = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![a, b, s]).unwrap();
    let wide = construct_u128(builder, a, b, wide_ty);
    let s32 = cast(builder, s, u32_ty);
    let shift = if narrow_rhs {
        s32
    } else {
        cast(builder, s32, wide_ty)
    };
    let value = if left {
        builder
            .emit_op(KirOp::ShlExact(wide, shift), vec![wide_ty])
            .unwrap()[0]
    } else {
        builder
            .emit_op(KirOp::ShrExact(wide, shift), vec![wide_ty])
            .unwrap()[0]
    };
    let folded = if signed {
        let u128_ty = builder.ty(KirType::U128);
        let as_u128 = cast(builder, value, u128_ty);
        fold_u128(builder, as_u128, u128_ty, u64_ty)
    } else {
        fold_u128(builder, value, wide_ty, u64_ty)
    };
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        &format!("__kabi_export__{name}"),
        vec![u64_ty, u64_ty, u64_ty],
        vec![u64_ty],
        region,
    );
}

fn add_cmp_export(builder: &mut KirBuilder, name: &str, signed: bool, op: &str) {
    let wide_ty = builder.ty(if signed { KirType::I128 } else { KirType::U128 });
    let arg_ty = builder.ty(if signed { KirType::I64 } else { KirType::U64 });
    let bool_ty = builder.ty_bool();
    let a = builder.alloc_value(arg_ty);
    let b = builder.alloc_value(arg_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let wa = cast(builder, a, wide_ty);
    let wb = cast(builder, b, wide_ty);
    let op_node = match op {
        "eq" => KirOp::CmpEq(wa, wb),
        "ne" => KirOp::CmpNe(wa, wb),
        "lt" => KirOp::CmpSlt(wa, wb),
        "le" => KirOp::CmpSle(wa, wb),
        "gt" => KirOp::CmpSgt(wa, wb),
        "ge" => KirOp::CmpSge(wa, wb),
        _ => panic!("unknown cmp {op}"),
    };
    let cmp = builder.emit_op(op_node, vec![bool_ty]).unwrap()[0];
    builder.finish_region(region, vec![cmp]).unwrap();
    finish_wide_lambda(
        builder,
        &format!("__kabi_export__{name}"),
        vec![arg_ty, arg_ty],
        vec![bool_ty],
        region,
    );
}

fn add_signed_div_export(builder: &mut KirBuilder, name: &str, is_rem: bool) {
    let wide_ty = builder.ty(KirType::I128);
    let i64_ty = builder.ty(KirType::I64);
    let a = builder.alloc_value(i64_ty);
    let b = builder.alloc_value(i64_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let wa = cast(builder, a, wide_ty);
    let wb = cast(builder, b, wide_ty);
    let op = if is_rem {
        KirOp::RemExact(wa, wb)
    } else {
        KirOp::DivExact(wa, wb)
    };
    let value = builder.emit_op(op, vec![wide_ty]).unwrap()[0];
    let narrowed = cast(builder, value, i64_ty);
    builder.finish_region(region, vec![narrowed]).unwrap();
    finish_wide_lambda(
        builder,
        &format!("__kabi_export__{name}"),
        vec![i64_ty, i64_ty],
        vec![i64_ty],
        region,
    );
}

fn add_not_export(builder: &mut KirBuilder) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    let a = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![a]).unwrap();
    let wa = cast(builder, a, wide_ty);
    let value = builder.emit_op(KirOp::BitNot(wa), vec![wide_ty]).unwrap()[0];
    let folded = fold_u128(builder, value, wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        "__kabi_export__not",
        vec![u64_ty],
        vec![u64_ty],
        region,
    );
}

fn add_const_export(builder: &mut KirBuilder) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    let region = builder.begin_region(Vec::new()).unwrap();
    let value = builder
        .emit_const_int(
            wide_ty,
            0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128 as i128,
        )
        .unwrap();
    let folded = fold_u128(builder, value, wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        "__kabi_export__const_wide",
        Vec::new(),
        vec![u64_ty],
        region,
    );
}

fn add_mem_export(builder: &mut KirBuilder) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    let state_ty = builder.ty_state_mem();
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: wide_ty,
        mutable: true,
    });
    let st0 = builder.alloc_value(state_ty);
    let a = builder.alloc_value(u64_ty);
    let b = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![st0, a, b]).unwrap();
    let wide = construct_u128(builder, a, b, wide_ty);
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: wide_ty }, vec![ptr_ty])
        .unwrap()[0];
    let st1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: st0,
                ptr: slot,
                value: wide,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: st1,
                ptr: slot,
            },
            vec![wide_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    let folded = fold_u128(builder, loaded[0], wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        "__kabi_export__mem_roundtrip",
        vec![state_ty, u64_ty, u64_ty],
        vec![u64_ty],
        region,
    );
}

fn add_mul4_export(builder: &mut KirBuilder, name: &str, kind: &str) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    let a = builder.alloc_value(u64_ty);
    let b = builder.alloc_value(u64_ty);
    let c = builder.alloc_value(u64_ty);
    let d = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![a, b, c, d]).unwrap();
    let x = construct_u128(builder, a, b, wide_ty);
    let y = construct_u128(builder, c, d, wide_ty);
    let op = match kind {
        "add_exact" => KirOp::AddExact(x, y),
        "add_wrap" => KirOp::AddWrap(x, y),
        "sub_exact" => KirOp::SubExact(x, y),
        "sub_wrap" => KirOp::SubWrap(x, y),
        "mul_exact" => KirOp::MulExact(x, y),
        "mul_wrap" => KirOp::MulWrap(x, y),
        _ => panic!("unknown kind {kind}"),
    };
    let value = builder.emit_op(op, vec![wide_ty]).unwrap()[0];
    let folded = fold_u128(builder, value, wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        &format!("__kabi_export__{name}"),
        vec![u64_ty, u64_ty, u64_ty, u64_ty],
        vec![u64_ty],
        region,
    );
}

fn add_wide_call_export(builder: &mut KirBuilder) {
    let wide_ty = builder.ty(KirType::U128);
    let u64_ty = builder.ty(KirType::U64);
    // Private helper taking/returning u128 values through the ABI.
    let x = builder.alloc_value(wide_ty);
    let y = builder.alloc_value(wide_ty);
    let helper_region = builder.begin_region(vec![x, y]).unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(x, y), vec![wide_ty])
        .unwrap()[0];
    builder.finish_region(helper_region, vec![sum]).unwrap();
    let helper_sig = builder.ty_fn_sig(vec![wide_ty, wide_ty], vec![wide_ty]);
    let helper_draft = builder.begin_lambda("wide_helper", helper_sig, CallingConv::Kor);
    let helper = builder.finish_lambda(helper_draft, helper_region);

    let a = builder.alloc_value(u64_ty);
    let b = builder.alloc_value(u64_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let wa = construct_u128(builder, a, b, wide_ty);
    let wb = construct_u128(builder, b, a, wide_ty);
    let called = builder
        .emit_call(helper, vec![wa, wb], vec![wide_ty])
        .unwrap();
    let folded = fold_u128(builder, called[0], wide_ty, u64_ty);
    builder.finish_region(region, vec![folded]).unwrap();
    finish_wide_lambda(
        builder,
        "__kabi_export__wide_call",
        vec![u64_ty, u64_ty],
        vec![u64_ty],
        region,
    );
}

fn wide_module() -> Omega {
    let mut builder = KirBuilder::new("wasm-wide");
    for (name, kind) in [
        ("add_exact", "add_exact"),
        ("add_wrap", "add_wrap"),
        ("sub_exact", "sub_exact"),
        ("sub_wrap", "sub_wrap"),
        ("mul_exact", "mul_exact"),
        ("mul_wrap", "mul_wrap"),
        ("div", "div"),
        ("rem", "rem"),
        ("and", "and"),
        ("or", "or"),
        ("xor", "xor"),
    ] {
        add_bin_u128_export(&mut builder, name, kind);
    }
    add_shift_export(&mut builder, "shl", true, false, false);
    add_shift_export(&mut builder, "shr_u", false, false, false);
    add_shift_export(&mut builder, "shr_s", false, true, false);
    add_shift_export(&mut builder, "shl_u32", true, false, true);
    add_shift_export(&mut builder, "shr_s_u32", false, true, true);
    for (signed, prefix) in [(false, "u"), (true, "i")] {
        for op in ["eq", "ne", "lt", "le", "gt", "ge"] {
            add_cmp_export(&mut builder, &format!("cmp_{prefix}_{op}"), signed, op);
        }
    }
    add_signed_div_export(&mut builder, "sdiv", false);
    add_signed_div_export(&mut builder, "srem", true);
    add_not_export(&mut builder);
    add_const_export(&mut builder);
    add_mul4_export(&mut builder, "add4_exact", "add_exact");
    add_mul4_export(&mut builder, "add4_wrap", "add_wrap");
    add_mul4_export(&mut builder, "sub4_exact", "sub_exact");
    add_mul4_export(&mut builder, "sub4_wrap", "sub_wrap");
    add_mul4_export(&mut builder, "mul4_exact", "mul_exact");
    add_mul4_export(&mut builder, "mul4_wrap", "mul_wrap");
    add_mem_export(&mut builder);
    add_wide_call_export(&mut builder);
    builder.finish()
}

const DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  const U64 = (1n << 64n) - 1n;
  const U128 = (1n << 128n) - 1n;
  const u128 = (x) => BigInt.asUintN(128, x);
  const i128 = (x) => BigInt.asIntN(128, x);
  const fold = (x) => BigInt.asUintN(64, u128(x) ^ (u128(x) >> 64n));
  const fails = [];
  const norm = (v) => typeof v === 'bigint' ? BigInt.asUintN(64, v) : v;
  const check = (name, got, want) => {
    got = norm(got);
    want = norm(want);
    const ok = got === want;
    console.log((ok ? 'ok   ' : 'FAIL ') + name + ' got=' + got + ' want=' + want);
    if (!ok) fails.push(name);
  };
  const bins = [
    ['add_exact', (a, b) => a + b],
    ['add_wrap', (a, b) => u128(a + b)],
    ['sub_exact', (a, b) => a - b],
    ['sub_wrap', (a, b) => u128(a - b)],
    ['mul_exact', (a, b) => a * b],
    ['mul_wrap', (a, b) => u128(a * b)],
    ['div', (a, b) => a / b],
    ['rem', (a, b) => a % b],
    ['and', (a, b) => a & b],
    ['or', (a, b) => a | b],
    ['xor', (a, b) => a ^ b],
  ];
  const pairs = [
    [0n, 0n],
    [1n, 1n],
    [0xFFFFFFFFFFFFFFFFn, 0x123456789ABCDEF0n],
    [0x9E3779B97F4A7C15n, 0xBF58476D1CE4E5B9n],
  ];
  for (const [name, fn] of bins) {
    for (const [a, b] of pairs) {
      if ((name === 'div' || name === 'rem') && b === 0n) continue;
      if (name === 'sub_exact' && a < b) continue;
      check(name + '(' + a + ',' + b + ')', e[name](a, b), fold(fn(a, b)));
    }
  }
  for (const [a, b] of [[100n, 7n], [-100n, 7n], [100n, -7n], [-100n, -7n], [-1n, 2n]]) {
    check('sdiv ' + a + ' ' + b, e.sdiv(a, b), a / b);
    check('srem ' + a + ' ' + b, e.srem(a, b), a % b);
  }
  check('not(0)', e.not(0n), fold(~0n));
  check('not(1)', e.not(1n), fold(~1n));
  check('not(u64max)', e.not(U64), fold(~U64));
  check('const_wide', e.const_wide(), fold(0x0123456789abcdeffedcba9876543210n));

  const shift_pairs = [
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 0n],
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 1n],
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 63n],
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 64n],
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 65n],
    [0xFFFFFFFFFFFFFFFFn, 0x0123456789ABCDEFn, 127n],
    [0x8000000000000000n, 0x8000000000000000n, 7n],
    [0x7FFFFFFFFFFFFFFFn, 0x7FFFFFFFFFFFFFFFn, 9n],
  ];
  for (const [lo, hi, s] of shift_pairs) {
    const x = (hi << 64n) | lo;
    check('shl ' + x + ' << ' + s, e.shl(lo, hi, s), fold(u128(x << BigInt(s))));
    check('shl_u32 ' + x + ' << ' + s, e.shl_u32(lo, hi, s), fold(u128(x << BigInt(s))));
    check('shr_u ' + x + ' >> ' + s, e.shr_u(lo, hi, s), fold(u128(x) >> BigInt(s)));
    const sx = i128(x);
    check('shr_s ' + sx + ' >> ' + s, e.shr_s(lo, hi, s), fold(u128(sx >> BigInt(s))));
    check('shr_s_u32 ' + sx + ' >> ' + s, e.shr_s_u32(lo, hi, s), fold(u128(sx >> BigInt(s))));
  }

  const cmp_pairs_u = [
    [0n, 0n],
    [1n, 2n],
    [2n, 1n],
    [0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn],
    [0xFFFFFFFFFFFFFFFFn, 1n],
  ];
  for (const [a, b] of cmp_pairs_u) {
    check('cmp_u_eq', e.cmp_u_eq(a, b), (a === b ? 1 : 0));
    check('cmp_u_ne', e.cmp_u_ne(a, b), (a !== b ? 1 : 0));
    check('cmp_u_lt', e.cmp_u_lt(a, b), (a < b ? 1 : 0));
    check('cmp_u_le', e.cmp_u_le(a, b), (a <= b ? 1 : 0));
    check('cmp_u_gt', e.cmp_u_gt(a, b), (a > b ? 1 : 0));
    check('cmp_u_ge', e.cmp_u_ge(a, b), (a >= b ? 1 : 0));
  }
  const cmp_pairs_i = [
    [0n, 0n],
    [1n, -1n],
    [-1n, 1n],
    [BigInt.asIntN(64, 0x8000000000000000n), BigInt.asIntN(64, 0x7FFFFFFFFFFFFFFFn)],
    [BigInt.asIntN(64, 0xFFFFFFFFFFFFFFFFn), BigInt.asIntN(64, 0xFFFFFFFFFFFFFFFEn)],
  ];
  for (const [a, b] of cmp_pairs_i) {
    check('cmp_i_eq', e.cmp_i_eq(a, b), (a === b ? 1 : 0));
    check('cmp_i_ne', e.cmp_i_ne(a, b), (a !== b ? 1 : 0));
    check('cmp_i_lt', e.cmp_i_lt(a, b), (a < b ? 1 : 0));
    check('cmp_i_le', e.cmp_i_le(a, b), (a <= b ? 1 : 0));
    check('cmp_i_gt', e.cmp_i_gt(a, b), (a > b ? 1 : 0));
    check('cmp_i_ge', e.cmp_i_ge(a, b), (a >= b ? 1 : 0));
  }

  const mul4_cases = [
    [0n, 0x8000000000000000n, 1n, 0n],
    [0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn, 1n, 0n],
    [0n, 1n, 0x8000000000000000n, 0n],
    [0x123456789ABCDEF0n, 0x7EDCBA9876543210n, 2n, 0n],
  ];
  for (const [a, b, c, d] of mul4_cases) {
    const x = (b << 64n) | a;
    const y = (d << 64n) | c;
    check('mul4_exact', e.mul4_exact(a, b, c, d), fold(u128(x * y)));
    check('mul4_wrap', e.mul4_wrap(a, b, c, d), fold(u128(x * y)));
  }
  check('mul4_wrap overflow', e.mul4_wrap(0n, 1n, 0n, 1n), 0n);
  check('mul4_wrap max', e.mul4_wrap(0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn), 1n);
  const lo = 0x1122334455667788n;
  const hi = 0x99AABBCCDDEEFF00n;
  const x = (hi << 64n) | lo;
  const y = (hi << 64n) | lo;
  check('add4_wrap cross carry', e.add4_wrap(lo, hi, lo, hi), fold(u128(x + y)));
  check('add4_wrap max+1', e.add4_wrap(0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn, 1n, 0n), 0n);
  check('sub4_wrap cross borrow', e.sub4_wrap(lo, hi, lo, hi), 0n);
  check('sub4_wrap underflow', e.sub4_wrap(0n, 0n, 1n, 0n), 0n);
  check('sub4_wrap high borrow', e.sub4_wrap(0n, 1n, 1n, 0n), 0xFFFFFFFFFFFFFFFFn);
  const traps = (name, fn) => {
    let trapped = false;
    try { fn(); } catch (err) { trapped = true; }
    check(name + ' traps', trapped, true);
  };
  traps('add4_exact overflow', () => e.add4_exact(0xFFFFFFFFFFFFFFFFn, 0xFFFFFFFFFFFFFFFFn, 1n, 0n));
  traps('sub4_exact underflow', () => e.sub4_exact(0n, 0n, 1n, 0n));
  traps('mul4_exact overflow', () => e.mul4_exact(0n, 1n, 0n, 1n));
  check('mem_roundtrip', e.mem_roundtrip(0x1122334455667788n, 0x99AABBCCDDEEFF00n), fold(0x99AABBCCDDEEFF001122334455667788n));
  check('wide_call', e.wide_call(0x1122334455667788n, 0x99AABBCCDDEEFF00n), fold(0x99AABBCCDDEEFF001122334455667788n + 0x112233445566778899AABBCCDDEEFF00n));
  if (fails.length) { console.log('FAILURES:', fails.join(',')); process.exit(1); }
  console.log('ALL_OK');
})().catch((err) => { console.log('ERR', err.stack || err.message); process.exit(2); });
"##;

#[test]
fn wasm32_wide_integer_ops_run_live_in_node() {
    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("kor-e2e-wasm32-wide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let kbc = dir.join("wide.kbc");
    let wasm = dir.join("wide.wasm");
    let omega = wide_module();
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    std::fs::write(&kbc, emit_kbc(&omega, u64::MAX).unwrap()).unwrap();
    let built = Command::new(kor())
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
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "kor ir build --target wasm32 --lib failed: stdout={} stderr={}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    let driver = dir.join("driver.js");
    std::fs::write(&driver, DRIVER_JS).unwrap();
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(0), "node driver failed: {text}");
    assert!(
        text.contains("ALL_OK"),
        "driver output missing ALL_OK: {text}"
    );
}
