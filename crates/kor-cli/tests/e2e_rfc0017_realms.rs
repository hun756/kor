//! RFC-0017 Phase 1: fail-closed effect realms in the Stage-0 Rust pipeline.

use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kor_rfc0017_{name}_{}", std::process::id()));
    if let Err(err) = std::fs::create_dir_all(&dir) {
        panic!("create temp dir: {err}");
    }
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    path
}

fn run_kor(args: &[&str], path: &std::path::Path) -> (bool, String) {
    let mut cmd = Command::new(kor_bin());
    for arg in args {
        cmd.arg(arg);
    }
    let out = match cmd.arg(path).output() {
        Ok(output) => output,
        Err(err) => panic!("run kor: {err}"),
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn rfc0017_realms_hardpure_realtime_audiodsp_run_cleanly() {
    let src = r#"module main

export realm HardPure = allow {}
export realm Pure = allow { Reclaim }
export realm Realtime = allow { Alloc.Frame, Atomic }
export realm AudioDsp = Realtime & ~Atomic

realm HardPure
export func answer(): i32 => 42

realm Pure
export func reclaimStatus(): i32 uses { Reclaim } => 1

realm Realtime
export func frameTick(): i32 uses { Alloc.Frame } => 1

realm AudioDsp
export func mixAudio(): i32 uses { Alloc.Frame } => frameTick()

export func main(): i32 uses { Reclaim, Alloc.Frame } {
    let _ = reclaimStatus()
    return mixAudio() + answer() - 1
}
"#;
    let path = write_temp_kr("positive", src);
    let (ok, text) = run_kor(&["run", "--stage0"], &path);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_realm_realtime_rejects_fs_read() {
    let src = r#"module main

export realm Realtime = allow { Alloc.Frame, Atomic }

func fsRead(): i32 uses { Fs.Read } => 1

realm Realtime
export func mixAudio(): i32 {
    return fsRead()
}

export func main(): i32 => mixAudio()
"#;
    let path = write_temp_kr("fs_read", src);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected E0274 failure, got: {text}");
    assert!(text.contains("E0274"), "missing E0274: {text}");
    assert!(
        text.contains("Fs.Read"),
        "offending effect not named: {text}"
    );
    assert!(text.contains("Realtime"), "realm not named: {text}");
}

#[test]
fn rfc0017_realm_realtime_rejects_alloc_heap() {
    let src = r#"module main

export realm Realtime = allow { Alloc.Frame, Atomic }

func heapAlloc(): i32 uses { Alloc.Heap } => 1

realm Realtime
export func mixAudio(): i32 {
    return heapAlloc()
}

export func main(): i32 => mixAudio()
"#;
    let path = write_temp_kr("alloc_heap", src);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected E0274 failure, got: {text}");
    assert!(text.contains("E0274"), "missing E0274: {text}");
    assert!(
        text.contains("Alloc.Heap"),
        "offending effect not named: {text}"
    );
    assert!(text.contains("Realtime"), "realm not named: {text}");
}

#[test]
fn rfc0017_realm_audiodsp_rejects_atomic_removed_by_complement() {
    let src = r#"module main

export realm Realtime = allow { Alloc.Frame, Atomic }
export realm AudioDsp = Realtime & ~Atomic

func atomicTick() uses { Atomic } {}

realm AudioDsp
export func mixAudio(): i32 uses { Atomic } {
    atomicTick()
    return 1
}

export func main(): i32 uses { Atomic } => mixAudio()
"#;
    let path = write_temp_kr("audio_atomic", src);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected E0274 failure, got: {text}");
    assert!(text.contains("E0274"), "missing E0274: {text}");
    assert!(
        text.contains("Atomic"),
        "offending effect not named: {text}"
    );
    assert!(text.contains("AudioDsp"), "realm not named: {text}");
}

#[test]
fn rfc0017_realm_union_and_set_difference_algebra() {
    let src = r#"module main

export realm HardPure = allow {}
export realm Realtime = allow { Alloc.Frame, Atomic }
export realm AudioDsp = Realtime & ~{ Atomic }
export realm FullDsp = AudioDsp | allow { Fs.Read }

realm FullDsp
export func readConfig(): i32 uses { Fs.Read } => 1

realm HardPure
export func answer(): i32 => 42

export func main(): i32 uses { Fs.Read } => answer() + readConfig() - 1
"#;
    let path = write_temp_kr("union", src);
    let (ok, text) = run_kor(&["run", "--stage0"], &path);
    assert!(ok, "expected union realm program to run: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_realm_cycle_and_unknown_name_are_rejected() {
    let cycle = "module main\n\nexport realm A = B\nexport realm B = A\n";
    let path = write_temp_kr("cycle", cycle);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected cyclic realm failure: {text}");
    assert!(text.contains("E0180"), "missing E0180: {text}");

    let unknown = "module main\n\nexport realm A = Missing\n";
    let path = write_temp_kr("unknown", unknown);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected unknown realm failure: {text}");
    assert!(text.contains("E0203"), "missing E0203: {text}");
}
