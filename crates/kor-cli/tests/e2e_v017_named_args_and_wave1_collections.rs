#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 62 (v0.1.7): named/default arguments (Checkpoint A) and the
//! Wave-1 collections (`Deque`, `FlatMap`, `FrozenMap`, `SlotMap`)
//! over native and wasm32, plus source/encapsulation/pure-deallocate
//! gates for the new standard modules.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use kor_kir::{KirOp, KirType, Omega, decode_kbc, verify_module};

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ensure_capi_staticlib() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let status = Command::new("cargo")
            .current_dir(kor1_root())
            .args(["build", "-p", "kor-kir-capi"])
            .status()
            .unwrap();
        assert!(status.success(), "failed to build kor_kir_capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed and current
/// `kor1/` sources.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v017-{}", std::process::id());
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

fn stage_root(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v017-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn positive_fixture(name: &str) -> PathBuf {
    let path = kor1_root()
        .join("tests/conformance/0.0.4/positive")
        .join(name)
        .join("main.kr");
    assert!(path.is_file(), "missing fixture {}", path.display());
    path
}

fn compile_fail_fixture(name: &str) -> PathBuf {
    let path = kor1_root()
        .join("tests/conformance/0.0.4/compile_fail")
        .join(name)
        .join("main.kr");
    assert!(path.is_file(), "missing fixture {}", path.display());
    path
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = Command::new(kor())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", build_kor1_stage1())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .env_remove("KOR1_JOBS")
        .env_remove("KOR_RELEASE")
        .output()
        .expect("spawn kor");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = Command::new(build_kor1_stage1())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .env_remove("KOR_RELEASE")
        .output()
        .expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn emit_to(src: &Path, kbc: &Path, cwd: &Path) -> Vec<u8> {
    let src_s = src.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["emit", &src_s, "-o", &kbc_s], cwd);
    assert_eq!(code, 0, "emit {} failed: {stdout} {stderr}", src.display());
    std::fs::read(kbc).expect("read emitted kbc")
}

fn decode_verified(bytes: &[u8]) -> Omega {
    let decoded = decode_kbc(bytes).expect("decode emitted KBC3");
    verify_module(&decoded.omega, decoded.allowed_cap_mask).expect("verify emitted KBC3");
    decoded.omega
}

fn build_kbc_exe(kbc: &Path, exe: &Path, cwd: &Path) {
    let kbc_s = kbc.to_string_lossy().into_owned();
    let exe_s = exe.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], cwd);
    assert_eq!(code, 0, "ir build failed: {stdout} {stderr}");
}

fn run_exe(exe: &Path, cwd: &Path) -> std::process::Output {
    Command::new(exe)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run built executable")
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

const MAIN_DRIVER_JS: &str = r#"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main() =', got); process.exit(1); }
  console.log('ok main() === 42');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"#;

fn run_native_fixture(name: &str, dir: &Path) -> Omega {
    let root = kor1_root();
    let src = positive_fixture(name);
    let kbc = dir.join(format!("{name}.kbc"));
    let bytes = emit_to(&src, &kbc, &root);
    let omega = decode_verified(&bytes);
    let exe = dir.join(format!("{name}.exe"));
    build_kbc_exe(&kbc, &exe, &root);
    let run = run_exe(&exe, &root);
    assert_eq!(
        run.status.code(),
        Some(42),
        "{name}: native run mismatch: {run:?}"
    );
    omega
}

fn run_wasm_fixture(name: &str, dir: &Path) {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let src = positive_fixture(name);
    let wasm = dir.join(format!("{name}.wasm"));
    let src_s = src.to_string_lossy().into_owned();
    let wasm_s = wasm.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(
        &["build", "--target", "wasm32", &src_s, "-o", &wasm_s],
        &root,
    );
    assert_eq!(code, 0, "{name}: wasm32 build failed: {stdout} {stderr}");
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .expect("spawn node");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{name}: node wasm32 failed: {text}"
    );
    assert!(
        text.contains("ok main() === 42"),
        "{name}: unexpected wasm32 output: {text}"
    );
}

fn struct_size(omega: &Omega, name_contains: &str) -> Option<u32> {
    omega.types.iter().find_map(|(_, ty)| match ty {
        KirType::Struct { name, size, .. } if name.contains(name_contains) => Some(*size),
        _ => None,
    })
}

#[test]
fn named_and_default_args_eval_order_bit_exact_native_and_wasm32() {
    let dir = stage_root("named-defaults");
    let name = "named_and_default_args_eval_order_and_generics";
    let root = kor1_root();
    let src = positive_fixture(name);
    let bytes_a = emit_to(&src, &dir.join("named_a.kbc"), &root);
    let bytes_b = emit_to(&src, &dir.join("named_b.kbc"), &root);
    assert_eq!(
        bytes_a, bytes_b,
        "named/default fixture emit is not deterministic"
    );
    let _omega = run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flat_map_swisstable_simd_and_frozen_map_bit_exact_native_and_wasm32() {
    let dir = stage_root("flat-frozen");
    let flat_name = "std_flat_map_swisstable_simd_tombstones_and_raii";
    let omega = run_native_fixture(flat_name, &dir);
    assert_eq!(
        struct_size(
            &omega,
            "FlatMap__u64__i32__std_flat_core__SeededHasher__std_alloc__HeapAlloc"
        ),
        Some(56),
        "FlatMap heap layout must be 56 bytes"
    );
    assert_eq!(
        struct_size(
            &omega,
            "FlatMap__u64__i32__std_flat_core__SeededHasher__std_alloc__ArenaAlloc"
        ),
        Some(64),
        "FlatMap arena layout must be 64 bytes"
    );
    let mut simd_load = 0usize;
    let mut simd_cmp = 0usize;
    let mut simd_bitmask = 0usize;
    let mut simd_select = 0usize;
    for (_, node) in omega.nodes.iter() {
        match node.op {
            KirOp::SimdLoad { .. } => simd_load += 1,
            KirOp::SimdCmp { .. } => simd_cmp += 1,
            KirOp::SimdBitmask { .. } => simd_bitmask += 1,
            KirOp::SimdSelect { .. } => simd_select += 1,
            _ => {}
        }
    }
    assert!(
        simd_load > 0 && simd_cmp > 0 && simd_bitmask > 0,
        "FlatMap group scan must lower to SIMD load/cmp/bitmask ops"
    );
    assert_eq!(simd_select, 0, "FlatMap must not use SimdSelect");
    run_wasm_fixture(flat_name, &dir);

    let frozen_name = "std_frozen_map_and_slot_map_aba_and_dense_iter";
    let fomega = run_native_fixture(frozen_name, &dir);
    assert_eq!(
        struct_size(
            &fomega,
            "FrozenMap__u64__i32__std_flat_core__SeededHasher__std_alloc__HeapAlloc"
        ),
        Some(48),
        "FrozenMap must stay a 48-byte single-block snapshot"
    );
    run_wasm_fixture(frozen_name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deque_and_slot_map_raii_aba_and_arena_forbids_native_and_wasm32() {
    let dir = stage_root("deque-slot");
    let deque_name = "std_deque_wrap_grow_raii_and_arena_forbids";
    let omega = run_native_fixture(deque_name, &dir);
    assert_eq!(
        struct_size(&omega, "Deque__i32__std_alloc__HeapAlloc"),
        Some(32),
        "Deque heap layout must be 32 bytes"
    );
    assert_eq!(
        struct_size(&omega, "Deque__i32__std_alloc__ArenaAlloc"),
        Some(40),
        "Deque arena layout must be 40 bytes"
    );
    let deque_src = std::fs::read_to_string(positive_fixture(deque_name)).unwrap();
    assert!(
        deque_src.contains("forbids { Blocking, Unbounded, Foreign }"),
        "Deque arena fixture must exercise the forbids entry point"
    );
    run_wasm_fixture(deque_name, &dir);

    let slot_name = "std_frozen_map_and_slot_map_aba_and_dense_iter";
    let somega = run_native_fixture(slot_name, &dir);
    assert_eq!(
        struct_size(&somega, "SlotMap__i32__void__std_alloc__HeapAlloc"),
        Some(80),
        "SlotMap heap layout must be 80 bytes"
    );
    assert_eq!(
        struct_size(&somega, "SlotMap__i32__void__std_alloc__ArenaAlloc"),
        Some(104),
        "SlotMap arena layout must be 104 bytes"
    );
    let slot_src = std::fs::read_to_string(positive_fixture(slot_name)).unwrap();
    assert!(
        slot_src.contains("forbids { Blocking, Unbounded, Foreign }"),
        "SlotMap arena fixture must exercise the forbids entry point"
    );
    run_wasm_fixture(slot_name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

fn legacy_v1_hit(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or(line);
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'!' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'=') {
            i += 1;
            continue;
        }
        let prefix = &code[..i];
        let Some(paren) = prefix.rfind(')') else {
            i += 1;
            continue;
        };
        let between = &prefix[paren + 1..];
        if between.contains('{') || between.contains('=') {
            i += 1;
            continue;
        }
        let rest = code[i + 1..].trim_start();
        let ident_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let ident = &rest[..ident_end];
        if ident.is_empty() {
            i += 1;
            continue;
        }
        let after = rest[ident_end..].trim_start();
        let legacy = matches!(ident, "Alloc" | "Fs" | "Io" | "Net" | "Env" | "Clock");
        if legacy || after.starts_with('+') {
            return true;
        }
        i += 1;
    }
    false
}

fn class_body(source: &str, header: &str) -> String {
    let mut body = String::new();
    let mut inside = false;
    for line in source.lines() {
        if !inside {
            if line.contains(header) {
                inside = true;
            }
            continue;
        }
        if line.trim_end() == "}" {
            return body;
        }
        body.push_str(line);
        body.push('\n');
    }
    panic!("class header not found: {header}");
}

#[test]
fn wave1_collections_hygiene_encapsulation_and_pure_deallocate() {
    let root = kor1_root();
    let new_modules = [
        (
            "kor1/std/deque.kr",
            "export class Deque<T, A: IAllocator = HeapAlloc> {",
        ),
        (
            "kor1/std/flat_map.kr",
            "export class FlatMap<K: MapKey, V, H: Hasher = SeededHasher, A: IAllocator = HeapAlloc> {",
        ),
        (
            "kor1/std/frozen_map.kr",
            "export class FrozenMap<K: MapKey, V, H: Hasher = SeededHasher, A: IAllocator = HeapAlloc> {",
        ),
        (
            "kor1/std/slot_map.kr",
            "export class SlotMap<T, Tag = void, A: IAllocator = HeapAlloc> {",
        ),
    ];
    let mut sources = Vec::new();
    for (relative, header) in new_modules {
        let source = std::fs::read_to_string(root.join(relative)).unwrap();
        let lines = source.lines().count();
        assert!(
            (100..=900).contains(&lines),
            "{relative} must stay within the Wave-1 line budget, got {lines}"
        );
        assert!(
            !source.contains("Simd.select"),
            "{relative} must not use Simd.select on wasm32"
        );
        let body = class_body(&source, header);
        assert!(
            body.contains("private ") && !body.contains("export ptr:"),
            "{relative} must keep internal storage private"
        );
        sources.push((relative, source, body));
    }

    let deque_src = &sources[0].1;
    let flat_src = &sources[1].1;
    let frozen_src = &sources[2].1;
    let slot_src = &sources[3].1;

    assert!(
        deque_src.contains("private ptr: T*")
            && deque_src.contains("private head: usize")
            && deque_src.contains("private count: usize")
            && deque_src.contains("private cap: usize")
            && deque_src.contains("private alloc: A"),
        "Deque fields must stay private"
    );
    assert!(
        flat_src.contains("private buckets: u8*")
            && flat_src.contains("private capMask: usize")
            && flat_src.contains("private keysOff: usize")
            && flat_src.contains("private valsOff: usize")
            && flat_src.contains("private count: usize")
            && flat_src.contains("private growthLeft: usize")
            && flat_src.contains("private hasher: H")
            && flat_src.contains("private alloc: A"),
        "FlatMap fields must stay private"
    );
    assert!(
        frozen_src.contains("private buckets: u8*")
            && frozen_src.contains("private capMask: usize")
            && frozen_src.contains("private keysOff: usize")
            && frozen_src.contains("private valsOff: usize")
            && frozen_src.contains("private count: usize")
            && frozen_src.contains("private hasher: H")
            && frozen_src.contains("private alloc: A"),
        "FrozenMap fields must stay private"
    );
    assert!(
        slot_src.contains("private slots: List<SlotMeta, A>")
            && slot_src.contains("private values: List<T, A>")
            && slot_src.contains("private eraseMap: List<u32, A>")
            && slot_src.contains("private freeHead: u32"),
        "SlotMap fields must stay private"
    );

    assert!(
        deque_src.contains("staticAssert(!isPinned<T>()")
            && deque_src.contains("staticAssert(!isLinear<T>()"),
        "Deque must reject pinned/linear elements statically"
    );
    let flat_core_src = std::fs::read_to_string(root.join("kor1/std/flat_core.kr")).unwrap();
    assert!(
        flat_src.contains("flatAssertKV<K, V>()")
            && flat_core_src.contains("isPinned<K>()")
            && flat_core_src.contains("isLinear<K>()")
            && flat_core_src.contains("isPinned<V>()")
            && flat_core_src.contains("isLinear<V>()"),
        "FlatMap must reject pinned/linear keys and values statically"
    );
    assert!(
        flat_core_src.contains("Simd<u8, 16>.loadUnaligned")
            && flat_core_src.contains(".cmpEq(")
            && flat_core_src.contains(".bitmask()"),
        "FlatMap must use the KOR1 SIMD load/cmpEq/bitmask API"
    );
    let frozen_text = frozen_src.replace("\r\n", "\n");
    assert!(
        frozen_text.contains("realm MapReadRealm\n    export pure func len(): usize")
            && frozen_text.contains("realm MapReadRealm\n    export pure func isEmpty(): bool")
            && frozen_text
                .contains("realm MapReadRealm\n    export pure func contains(in key: K): bool")
            && frozen_text.contains("realm MapReadRealm\n    export pure func get(in key: K): V?")
            && frozen_text.contains(
                "realm MapReadRealm\n    export pure func withGet<R>(in key: K, f: fn(V): R): R?"
            ),
        "FrozenMap read queries must be pure in MapReadRealm"
    );
    assert!(
        frozen_src.contains("this.alloc.deallocate") && frozen_src.contains("dropInPlace<V>"),
        "FrozenMap RAII destroy must use dropInPlace and pure deallocate"
    );
    assert!(
        flat_src.contains("this.alloc.deallocate")
            && deque_src.contains("this.alloc.deallocate")
            && slot_src.contains("List<SlotMeta, A>.newWithAlloc(alloc)")
            && slot_src.contains("List<T, A>.newWithAlloc(alloc)")
            && slot_src.contains("List<u32, A>.newWithAlloc(alloc)"),
        "Wave-1 collections must route storage through their allocator"
    );

    // Every allocator `deallocate` declaration/method is `pure` (locked law).
    let alloc_src = std::fs::read_to_string(root.join("kor1/std/alloc.kr")).unwrap();
    let mut dealloc_count = 0usize;
    for line in alloc_src.lines() {
        let code = line.trim_end();
        if let Some(pos) = code.find("func deallocate(") {
            dealloc_count += 1;
            let prefix = &code[..pos];
            assert!(
                prefix.split_whitespace().any(|word| word == "pure"),
                "deallocate must be pure: {line}"
            );
        }
    }
    assert!(
        dealloc_count >= 5,
        "expected at least five pure deallocate declarations, found {dealloc_count}"
    );

    // Manifest registration and fixture contract headers.
    let ws = std::fs::read_to_string(root.join("kor1/kor.ws")).unwrap();
    for module in [
        "\"std.deque\"",
        "\"std.flat_map\"",
        "\"std.frozen_map\"",
        "\"std.slot_map\"",
    ] {
        assert!(ws.contains(module), "kor.ws missing Wave-1 module {module}");
    }
    let positives = [
        "named_and_default_args_eval_order_and_generics",
        "std_deque_wrap_grow_raii_and_arena_forbids",
        "std_flat_map_swisstable_simd_tombstones_and_raii",
        "std_frozen_map_and_slot_map_aba_and_dense_iter",
    ];
    for name in positives {
        let src = std::fs::read_to_string(positive_fixture(name)).unwrap();
        assert!(
            src.lines().next() == Some("// #expect_result(42)"),
            "{name} missing #expect_result header"
        );
    }
    let negatives = [
        (
            "named_arg_positional_after_named_rejected",
            "#compile_fail(E0201)",
        ),
        (
            "named_arg_unknown_or_duplicate_rejected",
            "#compile_fail(E0201, E0203)",
        ),
        ("default_arg_non_trailing_rejected", "#compile_fail(E0201)"),
        ("flat_map_pinned_or_linear_rejected", "#compile_fail(E0201)"),
    ];
    for (name, header) in negatives {
        let src = std::fs::read_to_string(compile_fail_fixture(name)).unwrap();
        assert!(
            src.lines().next() == Some(header),
            "{name} missing bare {header} header"
        );
    }

    // Every hand-written kor1 source stays free of legacy v1 effect syntax.
    let mut kor1_files = Vec::new();
    collect_kr_files(&root.join("kor1"), &mut kor1_files);
    for path in &kor1_files {
        let source = std::fs::read_to_string(path).unwrap();
        assert!(
            !source.lines().any(legacy_v1_hit),
            "{} contains legacy v1 effect syntax",
            path.display()
        );
    }
    for (relative, source, _) in &sources {
        assert!(
            !source.contains("\"sys.rt\""),
            "{relative} must not use the sys.rt backdoor"
        );
    }
    let sema_dir = root.join("kor1/sema");
    let mut entries = Vec::new();
    collect_kr_files(&sema_dir, &mut entries);
    for path in entries {
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(
            !source.contains("\"sys.rt\""),
            "{} contains the sys.rt effect backdoor",
            path.display()
        );
    }

    // Runtime extern trust table remains complete and bare-extern free.
    let rt = std::fs::read_to_string(root.join("kor1/sys/rt.kr")).unwrap();
    let mut externs = 0usize;
    let mut trusts = 0usize;
    for (index, line) in rt.lines().enumerate() {
        if line.contains("@trust_effects") {
            trusts += 1;
        }
        if line.contains("extern \"C\"") {
            externs += 1;
            assert!(
                !line.contains("export raw extern \"C\"") && line.contains("@trust_effects("),
                "bare extern in kor1/sys/rt.kr:{}: {}",
                index + 1,
                line.trim()
            );
        }
    }
    assert_eq!(
        externs, trusts,
        "every runtime extern must carry one trust annotation"
    );
}

fn collect_kr_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "kr") {
            out.push(path);
        }
    }
}
