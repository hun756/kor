#!/usr/bin/env python3
"""Source hygiene gates mirrored from the mandatory Sprint 60/61 checks."""

from __future__ import annotations

import re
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

    # 1. No `"sys.rt"` / `"sys.pal"` special-case backdoor left in sema.
    sema_hits = []
    for path in sorted((KOR1 / "sema").rglob("*.kr")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if '"sys.rt"' in line or '"sys.pal"' in line:
                sema_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if sema_hits:
        fail("sys.rt/sys.pal backdoor hits in kor1/sema:\n" + "\n".join(sema_hits))

    # 2. sys.rt is a pure compatibility facade: zero extern declarations.
    rt_lines = RT_KR.read_text(encoding="utf-8").splitlines()
    extern_count = 0
    bare = []
    for number, line in enumerate(rt_lines, 1):
        if 'extern "C"' in line or line.lstrip().startswith("extern "):
            extern_count += 1
            bare.append(f"{RT_KR.relative_to(ROOT)}:{number}: {line.strip()}")
    if extern_count != 0:
        fail("kor1/sys/rt.kr must declare zero runtime externs:\n" + "\n".join(bare))

    # 2b. Every OS ABI extern in a PAL file carries an explicit trust table;
    # externs are counted per PAL file (portable vs each target PAL).
    pal_files = sorted((KOR1 / "sys").glob("pal*.kr"))
    pal_extern_counts: dict[str, int] = {}
    read_only_funcs = {"cwd", "fileSize", "fileRead", "isDir", "listDir"}
    write_only_funcs = {"fileWrite", "mkdirAll", "rename", "remove"}
    legacy_pal_exports = {
        "listKrFiles",
        "palFree",
        "mutexNew",
        "mutexFree",
        "fs_list_dir",
        "fs_rename",
        "fs_remove",
        "fileReadInto",
        "hwThreads",
        "envGet",
    }
    for pal in pal_files:
        pal_text = pal.read_text(encoding="utf-8")
        pal_lines = pal_text.splitlines()
        externs = 0
        for number, line in enumerate(pal_lines, 1):
            code = line.split("//", 1)[0]
            if 'extern "C"' in line:
                externs += 1
                if 'export raw extern "C"' in line or "@trust_effects(" not in line:
                    fail(
                        "bare extern declaration in PAL: "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
            export_match = re.search(r"export\s+(?:pure\s+)?func\s+(\w+)\s*\(", code)
            if export_match:
                fname = export_match.group(1)
                if fname in legacy_pal_exports:
                    fail(
                        "legacy PAL export (contract supersedes it): "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
                uses_match = re.search(r"uses\s*\{([^}]*)\}", code)
                effects = uses_match.group(1) if uses_match else ""
                if fname in read_only_funcs and "Fs.Write" in effects:
                    fail(
                        "read-only PAL entry point must not carry Fs.Write: "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
                if fname in write_only_funcs and "Fs.Read" in effects:
                    fail(
                        "write-only PAL entry point must not carry Fs.Read: "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
                if fname == "hostName" and uses_match:
                    fail(
                        "hostName must stay pure (no effect ceiling): "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
        pal_extern_counts[pal.name] = externs
        # Direct target PALs must not grow stdio/ANSI file paths back.
        if pal.name in ("pal_linux.kr", "pal_windows.kr"):
            for number, line in enumerate(pal_lines, 1):
                code = line.split("//", 1)[0]
                if re.search(r"\b(fopen|fclose|fread|fwrite|fseek|ftell)\b", code):
                    fail(
                        "stdio file API banned in direct target PAL "
                        "(fd/handle based I/O only): "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
                if re.search(
                    r"\b(GetEnvironmentVariableA|GetCurrentDirectoryA|GetFileAttributesA|"
                    r"CreateDirectoryA|DeleteFileA|RemoveDirectoryA|MoveFileExA|"
                    r"FindFirstFileA|FindNextFileA|CreateFileA)\b",
                    code,
                ):
                    fail(
                        "ANSI *A API banned in Windows PAL (UTF-16 *W only): "
                        f"{pal.relative_to(ROOT)}:{number}: {line.strip()}"
                    )
    # The writable-state string sentinel is banned tree-wide: PAL state
    # lives in real `private static mut` storage now.
    for path in kr_files:
        if "__kor_pal_state_v1__" in path.read_text(encoding="utf-8"):
            fail(f"PAL state string sentinel banned: {path.relative_to(ROOT)}")

    # 2c. Core modules must not import runtime/platform/std layers.
    core_import = re.compile(
        r"\bimport\s+(?:sys\.(?:rt|pal\b|pal_)|rt\b|rt\.|std\b|std\.)"
    )
    for path in sorted((KOR1 / "core").rglob("*.kr")):
        text = path.read_text(encoding="utf-8")
        if core_import.search(text):
            fail(f"core module imports a forbidden platform layer: {path.relative_to(ROOT)}")

    # 3. Zero legacy v1 effect syntax across kor1.
    legacy_hits = []
    for path in kr_files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if legacy_v1_hit(line):
                legacy_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if legacy_hits:
        fail(f"legacy v1 effect syntax ({len(legacy_hits)} hits):\n" + "\n".join(legacy_hits[:20]))

    # 3b. Sprint 68: no @target source pragmas; PAL selection is manifest driven.
    target_hits = []
    for path in kr_files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.split("//", 1)[0]
            if re.search(r"@target\b", code):
                target_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if target_hits:
        fail("forbidden @target pragma in kor1:\\n" + "\\n".join(target_hits))

    # 3c. Pure effect modules stay free of decorative @profile attributes.
    for path in sorted((KOR1 / "sema" / "effects").rglob("*.kr")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if "@profile" in line.split("//", 1)[0]:
                fail(f"decorative @profile in pure effect module: {path.relative_to(ROOT)}:{number}")

    # 4. Hand-written kor1 files stay within 2000 lines (generated ast_gen exempt).
    # parser_decl.kr and its split sibling parser_decl_items.kr stay <= 1400.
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
    for split_name in ("parser_decl.kr", "parser_decl_items.kr"):
        split_path = KOR1 / "syntax" / split_name
        if not split_path.is_file():
            fail(f"missing parser split file: kor1/syntax/{split_name}")
        split_lines = len(split_path.read_text(encoding="utf-8").splitlines())
        if split_lines > 1400:
            fail(f"kor1/syntax/{split_name} exceeds 1400 lines: {split_lines}")

    pal_summary = ",".join(
        f"{name}:{pal_extern_counts[name]}" for name in sorted(pal_extern_counts)
    )
    print(
        "KOR1_SOURCE_HYGIENE_OK "
        f"files={len(kr_files)} rt_externs={extern_count} "
        f"largest={largest[0]}:{largest[1]} pal_externs={pal_summary}"
    )


if __name__ == "__main__":
    main()
