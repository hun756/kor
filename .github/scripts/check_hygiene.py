#!/usr/bin/env python3
"""Source hygiene gates mirrored from the mandatory Sprint 60/61 checks."""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KOR1 = ROOT / "kor1"
RT_KR = KOR1 / "sys" / "rt.kr"
GENERATED_EXEMPT = {"kor1/syntax/ast_gen.kr"}


def fail(message: str) -> None:
    print(f"KOR1_SOURCE_HYGIENE_FAIL {message}", file=sys.stderr)
    raise SystemExit(1)


def legacy_v1_hit(line: str) -> bool:
    """Port of the legacy v1 effect detector used by e2e_v014."""
    code = line.split("//", 1)[0]
    i = 0
    while i < len(code):
        if code[i] != "!":
            i += 1
            continue
        if i + 1 < len(code) and code[i + 1] == "=":
            i += 1
            continue
        prefix = code[:i]
        paren = prefix.rfind(")")
        if paren < 0:
            i += 1
            continue
        between = prefix[paren + 1 :]
        if "{" in between or "=" in between:
            i += 1
            continue
        rest = code[i + 1 :].lstrip()
        end = 0
        while end < len(rest) and (rest[end].isalnum() or rest[end] == "_"):
            end += 1
        ident = rest[:end]
        if not ident:
            i += 1
            continue
        after = rest[end:].lstrip()
        legacy = ident in {"Alloc", "Fs", "Io", "Net", "Env", "Clock"}
        if legacy or after.startswith("+"):
            return True
        i += 1
    return False


def main() -> None:
    kr_files = sorted(KOR1.rglob("*.kr"))
    if not kr_files:
        fail("no .kr files found under kor1/")

    # 1. No `"sys.rt"` special-case backdoor left in the effect analyzer.
    sema_hits = []
    for path in sorted((KOR1 / "sema").rglob("*.kr")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if '"sys.rt"' in line:
                sema_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if sema_hits:
        fail("sys.rt backdoor hits in kor1/sema:\n" + "\n".join(sema_hits))

    # 2. Every runtime extern has an explicit trust table; no bare extern.
    rt_lines = RT_KR.read_text(encoding="utf-8").splitlines()
    extern_count = 0
    trust_count = 0
    bare = []
    for number, line in enumerate(rt_lines, 1):
        if "@trust_effects" in line:
            trust_count += 1
        if 'extern "C"' in line:
            extern_count += 1
            if 'export raw extern "C"' in line or "@trust_effects(" not in line:
                bare.append(f"{RT_KR.relative_to(ROOT)}:{number}: {line.strip()}")
    if bare:
        fail("bare extern declarations in kor1/sys/rt.kr:\n" + "\n".join(bare))
    if extern_count != trust_count:
        fail(f"extern/trust mismatch in rt.kr: extern={extern_count} trust={trust_count}")

    # 3. Zero legacy v1 effect syntax across kor1.
    legacy_hits = []
    for path in kr_files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if legacy_v1_hit(line):
                legacy_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if legacy_hits:
        fail(f"legacy v1 effect syntax ({len(legacy_hits)} hits):\n" + "\n".join(legacy_hits[:20]))

    # 4. Hand-written kor1 files stay within 2000 lines (generated ast_gen exempt).
    too_long = []
    largest = ("", 0)
    for path in kr_files:
        relative = path.relative_to(ROOT).as_posix()
        lines = len(path.read_text(encoding="utf-8").splitlines())
        if relative not in GENERATED_EXEMPT and lines > largest[1]:
            largest = (relative, lines)
        if relative not in GENERATED_EXEMPT and lines > 2000:
            too_long.append(f"{relative}={lines}")
    if too_long:
        fail("hand-written kor1 files exceed 2000 lines: " + ", ".join(too_long))

    print(
        "KOR1_SOURCE_HYGIENE_OK "
        f"files={len(kr_files)} rt_externs={extern_count} "
        f"largest={largest[0]}:{largest[1]}"
    )


if __name__ == "__main__":
    main()
