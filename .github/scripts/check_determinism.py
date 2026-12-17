#!/usr/bin/env python3
"""Cross-OS KBC3 determinism gate for the CI build/bootstrapped kor1 compiler.

Finds the Stage-1 worker materialised by `cargo xtask conformance --stage1`
(under target/kor1-cache) and emits kor1/main.kr with KOR1_NO_CACHE=1 under
KOR1_JOBS=1 and KOR1_JOBS=auto. Both raw KBC3 payloads must hash to the
canonical raw_sha256 recorded in seed/MANIFEST.toml.
"""

from __future__ import annotations

import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "seed" / "MANIFEST.toml"
CACHE_DIR = ROOT / "target" / "kor1-cache"
OUT_DIR = ROOT / "target" / "xtask-determinism"


def fail(message: str) -> None:
    print(f"KOR1_DETERMINISM_FAIL {message}", file=sys.stderr)
    raise SystemExit(1)


def manifest_raw_sha256() -> str:
    text = MANIFEST.read_text(encoding="utf-8")
    match = re.search(r'^\s*raw_sha256\s*=\s*"([0-9A-Fa-f]{64})"\s*$', text, re.M)
    if not match:
        fail(f"cannot read raw_sha256 from {MANIFEST}")
    return match.group(1).upper()


def find_worker() -> Path:
    suffix = ".exe" if os.name == "nt" else ""
    candidates = sorted(
        CACHE_DIR.glob(f"*/kor1{suffix}"),
        key=lambda path: path.stat().st_mtime,
        reverse=True,
    )
    if not candidates:
        # Fall back to both spellings so a cross-checkout cache or a test
        # harness that names the binary explicitly still works.
        candidates = sorted(
            CACHE_DIR.glob("*/kor1*"),
            key=lambda path: path.stat().st_mtime,
            reverse=True,
        )
        candidates = [path for path in candidates if path.is_file()]
    if not candidates:
        fail(f"no Stage-1 kor1 worker under {CACHE_DIR}; run `cargo xtask conformance --stage1` first")
    return candidates[0]


def emit(worker: Path, jobs: str, label: str) -> tuple[bytes, str]:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    output = OUT_DIR / f"kor1-{label}.kbc"
    if output.exists():
        output.unlink()
    env = os.environ.copy()
    env["KOR1_NO_CACHE"] = "1"
    env["KOR_NO_OBJ_CACHE"] = "1"
    env["KOR1_JOBS"] = jobs
    env.pop("KOR1_TIMING", None)
    proc = subprocess.run(
        [str(worker), "emit", "kor1/main.kr", "-o", str(output)],
        cwd=str(ROOT),
        env=env,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        fail(
            f"emit with KOR1_JOBS={jobs} failed rc={proc.returncode}: "
            f"{proc.stdout.strip()} {proc.stderr.strip()}"
        )
    if not output.is_file():
        fail(f"emit with KOR1_JOBS={jobs} produced no output")
    raw = output.read_bytes()
    digest = hashlib.sha256(raw).hexdigest().upper()
    output.unlink()
    return raw, digest


def main() -> None:
    expected = manifest_raw_sha256()
    worker = find_worker()
    raw_one, sha_one = emit(worker, "1", "jobs1")
    raw_auto, sha_auto = emit(worker, "auto", "auto")
    if sha_one != sha_auto:
        fail(f"JOBS=1 SHA {sha_one} != auto SHA {sha_auto}")
    if sha_one != expected:
        fail(f"JOBS=1 SHA {sha_one} != seed raw_sha256 {expected}")
    if len(raw_one) != len(raw_auto):
        fail(f"JOBS=1 byte length {len(raw_one)} != auto byte length {len(raw_auto)}")
    print(
        "KOR1_DETERMINISM_OK "
        f"worker={worker} bytes={len(raw_one)} "
        f"sha256={sha_one} jobs1==auto==seed"
    )


if __name__ == "__main__":
    main()
