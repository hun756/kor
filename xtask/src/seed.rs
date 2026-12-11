//! Portable KBC bootstrap seed: deterministic compression, manifest, and
//! integrity checking. The seed is the compiler's own bytecode, so any KBC
//! wire change must be followed by a deliberate seed promotion.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const SEED_DIR: &str = "seed";
pub(crate) const SEED_FILE: &str = "kor1.kbc.zlib";
pub(crate) const MANIFEST_FILE: &str = "MANIFEST.toml";
pub(crate) const FORMAT_VERSION: u32 = 1;
pub(crate) const COMPRESSION: &str = "zlib";
pub(crate) const COMPRESSION_LEVEL: u32 = 9;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeedStats {
    pub lambdas: u64,
    pub regions: u64,
    pub nodes: u64,
    pub values: u64,
    pub types: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeedManifest {
    pub format_version: u32,
    pub kbc_format: String,
    pub compression: String,
    pub compression_level: u32,
    pub origin: String,
    pub seed_generation: u32,
    pub raw_bytes: u64,
    pub raw_sha256: String,
    pub compressed_bytes: u64,
    pub compressed_sha256: String,
    pub stats: SeedStats,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

/// Deterministic zlib stream: fixed level, no file name, no timestamp.
pub(crate) fn compress(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(COMPRESSION_LEVEL));
    encoder
        .write_all(raw)
        .map_err(|error| format!("seed compression failed: {error}"))?;
    encoder
        .finish()
        .map_err(|error| format!("seed compression failed: {error}"))
}

pub(crate) fn decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut out)
        .map_err(|error| format!("seed decompression failed: {error}"))?;
    Ok(out)
}

pub(crate) fn seed_path(root: &Path) -> std::path::PathBuf {
    root.join(SEED_DIR).join(SEED_FILE)
}

pub(crate) fn manifest_path(root: &Path) -> std::path::PathBuf {
    root.join(SEED_DIR).join(MANIFEST_FILE)
}

/// Reads and fully verifies the seed: compressed hash and size, decompression,
/// raw hash and size. Returns the manifest and the raw KBC bytes.
pub(crate) fn load_and_verify_seed(root: &Path) -> Result<(SeedManifest, Vec<u8>), String> {
    let manifest_text = fs::read_to_string(manifest_path(root))
        .map_err(|error| format!("cannot read seed manifest: {error}"))?;
    let manifest: SeedManifest = toml::from_str(&manifest_text)
        .map_err(|error| format!("invalid seed manifest: {error}"))?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(format!(
            "seed format_version {} is not {FORMAT_VERSION}",
            manifest.format_version
        ));
    }
    if manifest.kbc_format != "KBC2" && manifest.kbc_format != "KBC3" {
        return Err(format!(
            "seed kbc_format {} is not supported (expected KBC2 or KBC3)",
            manifest.kbc_format
        ));
    }
    if manifest.compression != COMPRESSION {
        return Err(format!(
            "seed compression {} is not {COMPRESSION}",
            manifest.compression
        ));
    }
    let compressed =
        fs::read(seed_path(root)).map_err(|error| format!("cannot read seed payload: {error}"))?;
    if compressed.len() as u64 != manifest.compressed_bytes {
        return Err(format!(
            "seed compressed size {} does not match manifest {}",
            compressed.len(),
            manifest.compressed_bytes
        ));
    }
    if sha256_hex(&compressed) != manifest.compressed_sha256 {
        return Err("seed compressed sha256 does not match the manifest".into());
    }
    let raw = decompress(&compressed)?;
    if raw.len() as u64 != manifest.raw_bytes {
        return Err(format!(
            "seed raw size {} does not match manifest {}",
            raw.len(),
            manifest.raw_bytes
        ));
    }
    if sha256_hex(&raw) != manifest.raw_sha256 {
        return Err("seed raw sha256 does not match the manifest".into());
    }
    let raw_magic = std::str::from_utf8(raw.get(..4).unwrap_or(&[])).unwrap_or("");
    if raw_magic != manifest.kbc_format {
        return Err(format!(
            "seed raw magic {raw_magic:?} does not match manifest kbc_format {}",
            manifest.kbc_format
        ));
    }
    Ok((manifest, raw))
}

pub(crate) fn stats_of(omega: &kor_kir::Omega) -> SeedStats {
    SeedStats {
        lambdas: omega.lambdas.len() as u64,
        regions: omega.regions.len() as u64,
        nodes: omega.nodes.len() as u64,
        values: omega.values.len() as u64,
        types: omega.types.len() as u64,
    }
}

/// Builds the `kor_kir_capi` static library the backend links against.
pub(crate) fn build_capi(root: &Path) -> Result<(), String> {
    let status = std::process::Command::new("cargo")
        .current_dir(root)
        .args(["build", "-p", "kor-kir-capi"])
        .status()
        .map_err(|error| format!("failed to build kor-kir-capi: {error}"))?;
    if !status.success() {
        return Err("failed to build the kor_kir_capi static library".into());
    }
    Ok(())
}

/// Materialises the seed as a native executable through the backend (`kor ir
/// build`), caching it by the seed's raw hash prefix. No Stage-0 front end is
/// involved.
pub(crate) fn build_seed_exe(
    root: &Path,
    kor: &Path,
    stage_dir: &Path,
) -> Result<std::path::PathBuf, String> {
    let (manifest, raw) = load_and_verify_seed(root)?;
    let prefix = &manifest.raw_sha256[..12];
    let suffix = std::env::consts::EXE_SUFFIX;
    let seed_exe = stage_dir.join(format!("kor1_seed_{prefix}{suffix}"));
    if seed_exe.exists() {
        return Ok(seed_exe);
    }
    fs::create_dir_all(stage_dir)
        .map_err(|error| format!("cannot create {}: {error}", stage_dir.display()))?;
    build_capi(root)?;
    let seed_kbc = stage_dir.join("seed.kbc");
    fs::write(&seed_kbc, &raw).map_err(|error| format!("cannot write seed.kbc: {error}"))?;
    let output = std::process::Command::new(kor)
        .current_dir(root)
        .arg("ir")
        .arg("build")
        .arg(&seed_kbc)
        .arg("-o")
        .arg(&seed_exe)
        .output()
        .map_err(|error| format!("failed to run kor ir build: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "kor ir build failed for the seed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(seed_exe)
}

fn kor1_tree_hash(root: &Path) -> Result<String, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = fs::read_dir(dir)
            .map_err(|error| format!("failed to read {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("failed to read entry: {error}"))?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("kr") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(&root.join("kor1"), &mut files)?;
    files.sort();
    let mut buf: Vec<u8> = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(root).unwrap_or(file);
        buf.extend_from_slice(relative.to_string_lossy().as_bytes());
        buf.push(0);
        let bytes =
            fs::read(file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        buf.extend_from_slice(&bytes);
        buf.push(0);
    }
    Ok(sha256_hex(&buf))
}

/// Builds the current `kor1/` tree with `compiler`, caching the resulting
/// executable by (compiler bytes, tree hash). The build is a pure function
/// of those two inputs, so a cache hit is byte-identical to a fresh build;
/// the bootstrap chain still emits stage2/stage3 fresh on every run.
pub(crate) fn build_kor1_cached(
    root: &Path,
    compiler: &Path,
) -> Result<std::path::PathBuf, String> {
    let tree_hash = kor1_tree_hash(root)?;
    let compiler_bytes = fs::read(compiler)
        .map_err(|error| format!("cannot read compiler {}: {error}", compiler.display()))?;
    let mut key_src = compiler_bytes;
    key_src.extend_from_slice(tree_hash.as_bytes());
    let key = sha256_hex(&key_src);
    let dir = root.join("target/kor1-cache").join(&key);
    let suffix = std::env::consts::EXE_SUFFIX;
    let exe = dir.join(format!("kor1{suffix}"));
    if exe.exists() {
        return Ok(exe);
    }
    fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let tmp_exe = dir.join(format!("kor1.tmp{suffix}"));
    let output = std::process::Command::new(compiler)
        .current_dir(root)
        .arg("build")
        .arg(root.join("kor1/main.kr"))
        .arg("-o")
        .arg(&tmp_exe)
        .output()
        .map_err(|error| format!("failed to run cached kor1 build: {error}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_exe);
        return Err(format!(
            "cached kor1 build failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    fs::rename(&tmp_exe, &exe)
        .map_err(|error| format!("cannot install cached kor1 build: {error}"))?;
    Ok(exe)
}

/// Verifies `raw` as a KBC module, derives the stats from the decoded graph,
/// compresses deterministically, and atomically replaces the seed pair.
pub(crate) fn write_seed_atomic(
    root: &Path,
    raw: &[u8],
    origin: &str,
    generation: u32,
) -> Result<SeedManifest, String> {
    let decoded =
        kor_kir::decode_kbc(raw).map_err(|error| format!("seed is not valid KBC: {error:?}"))?;
    kor_kir::verify_module(&decoded.omega, u64::MAX)
        .map_err(|errors| format!("seed module failed verification: {} error(s)", errors.len()))?;
    let stats = stats_of(&decoded.omega);
    let compressed = compress(raw)?;
    let kbc_format = match raw.get(..4) {
        Some(b"KBC2") => "KBC2",
        Some(b"KBC3") => "KBC3",
        _ => return Err("seed raw bytes have an unknown KBC magic".into()),
    };
    let manifest = SeedManifest {
        format_version: FORMAT_VERSION,
        kbc_format: kbc_format.to_string(),
        compression: COMPRESSION.to_string(),
        compression_level: COMPRESSION_LEVEL,
        origin: origin.to_string(),
        seed_generation: generation,
        raw_bytes: raw.len() as u64,
        raw_sha256: sha256_hex(raw),
        compressed_bytes: compressed.len() as u64,
        compressed_sha256: sha256_hex(&compressed),
        stats,
    };
    let dir = root.join(SEED_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("cannot create seed dir: {error}"))?;
    let payload_tmp = dir.join(format!("{SEED_FILE}.tmp"));
    fs::write(&payload_tmp, &compressed).map_err(|error| format!("cannot write seed: {error}"))?;
    let payload = dir.join(SEED_FILE);
    if payload.exists() {
        fs::remove_file(&payload).map_err(|error| format!("cannot replace seed: {error}"))?;
    }
    fs::rename(&payload_tmp, &payload).map_err(|error| format!("cannot install seed: {error}"))?;
    let manifest_text = toml::to_string_pretty(&manifest)
        .map_err(|error| format!("cannot encode seed manifest: {error}"))?;
    let manifest_tmp = dir.join(format!("{MANIFEST_FILE}.tmp"));
    fs::write(&manifest_tmp, manifest_text)
        .map_err(|error| format!("cannot write seed manifest: {error}"))?;
    let manifest_path = dir.join(MANIFEST_FILE);
    if manifest_path.exists() {
        fs::remove_file(&manifest_path)
            .map_err(|error| format!("cannot replace seed manifest: {error}"))?;
    }
    fs::rename(&manifest_tmp, &manifest_path)
        .map_err(|error| format!("cannot install seed manifest: {error}"))?;
    // Round-trip proof: the freshly written pair must verify and decode.
    let (written, verified) = load_and_verify_seed(root)?;
    if verified != raw {
        return Err("seed round-trip produced different bytes".into());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    #[test]
    fn seed_decodes_verifies_and_matches_its_stats() {
        let root = workspace_root();
        let (manifest, raw) = load_and_verify_seed(&root).unwrap();
        assert_eq!(
            manifest.kbc_format.as_str(),
            std::str::from_utf8(&raw[..4]).unwrap()
        );
        let decoded = kor_kir::decode_kbc(&raw).unwrap();
        kor_kir::verify_module(&decoded.omega, u64::MAX).unwrap();
        assert_eq!(stats_of(&decoded.omega), manifest.stats);
        assert_eq!(sha256_hex(&raw), manifest.raw_sha256);
    }

    #[test]
    fn compression_is_deterministic() {
        let raw = b"deterministic seed payload".repeat(64);
        assert_eq!(compress(&raw), compress(&raw));
        assert_eq!(decompress(&compress(&raw).unwrap()).unwrap(), raw);
    }
}
