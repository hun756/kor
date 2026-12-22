#!/usr/bin/env python3
"""Source hygiene gates mirrored from the mandatory Sprint 60/61 checks."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KOR1 = ROOT / "kor1"
RT_KR = KOR1 / "sys" / "rt.kr"
GENERATED_EXEMPT = {"kor1/syntax/ast_gen.kr"}
PAL_EXPORT_FILES = (
    "pal.kr",
    "pal_linux.kr",
    "pal_wasm.kr",
    "pal_windows.kr",
    "pal/sim.kr",
)
# Negative fixtures that intentionally spell the retired syntax to assert E0101.
RETIRED_SYNTAX_EXEMPT = {
    "tests/conformance/0.0.4/compile_fail/profile_attr_removed_e0101/main.kr",
    "tests/conformance/0.0.4/compile_fail/legacy_v1_effect_removed_e0101/main.kr",
    "tests/conformance/0.0.4/compile_fail/arith_attr_removed_e0101/main.kr",
}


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


def normalize_signature(text: str) -> str:
    text = re.sub(r"\s+", " ", text).strip()
    text = re.sub(r"\s*,\s*", ", ", text)
    text = re.sub(r"\(\s+", "(", text)
    text = re.sub(r"\s+\)", ")", text)
    return text


def extract_pal_exports(text: str) -> dict[str, tuple[str, frozenset[str]]]:
    """Map each PAL export func to (normalized signature, effect set).

    Comments are stripped, multi-line signatures are supported, and the
    `uses { ... }` block is split out so effect drift is reported separately
    from parameter/return/channel drift.
    """
    code = "\n".join(line.split("//", 1)[0] for line in text.splitlines())
    exports: dict[str, tuple[str, frozenset[str]]] = {}
    for match in re.finditer(r"\bexport\s+(?:pure\s+)?func\s+(\w+)\s*\(", code):
        name = match.group(1)
        open_paren = match.end() - 1
        depth = 0
        close_paren = open_paren
        while close_paren < len(code):
            char = code[close_paren]
            if char == "(":
                depth += 1
            elif char == ")":
                depth -= 1
                if depth == 0:
                    break
            close_paren += 1
        if close_paren >= len(code) or depth != 0:
            fail(f"unterminated parameter list for PAL export {name}")
        index = close_paren + 1
        tail: list[str] = []
        effects: list[str] = []
        while index < len(code):
            if code.startswith("=>", index):
                break
            if code.startswith("uses", index) and (
                index == 0 or not (code[index - 1].isalnum() or code[index - 1] == "_")
            ):
                after_uses = code[index + 4 :]
                stripped = after_uses.lstrip()
                if stripped.startswith("{"):
                    brace_start = index + 4 + (len(after_uses) - len(stripped))
                    brace_end = code.find("}", brace_start)
                    if brace_end < 0:
                        fail(f"unterminated uses block for PAL export {name}")
                    effects = [
                        item.strip()
                        for item in code[brace_start + 1 : brace_end].split(",")
                        if item.strip()
                    ]
                    index = brace_end + 1
                    continue
            if code[index] == "{":
                break
            tail.append(code[index])
            index += 1
        if name in exports:
            fail(f"duplicate PAL export {name}")
        signature = normalize_signature(
            code[match.start() : close_paren + 1] + "".join(tail)
        )
        exports[name] = (signature, frozenset(effects))
    return exports


def retired_syntax_hits(path: Path) -> list[str]:
    relative = path.relative_to(ROOT).as_posix()
    if relative in RETIRED_SYNTAX_EXEMPT:
        return []
    hits = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        code = line.split("//", 1)[0]
        if "@profile(" in code or "@arith(" in code or legacy_v1_hit(line):
            hits.append(f"{relative}:{number}: {line.strip()}")
    return hits


def new_conformance_files(base_ref: str | None) -> list[Path]:
    """Return newly added .kr fixtures (working tree, and vs base_ref if given)."""
    rels: set[str] = set()
    cmds = [
        ["git", "diff", "--name-only", "--diff-filter=A", "--cached", "--", "tests/conformance/"],
        ["git", "ls-files", "--others", "--exclude-standard", "--", "tests/conformance/"],
    ]
    if base_ref:
        cmds.append(
            [
                "git",
                "diff",
                "--name-only",
                "--diff-filter=A",
                f"{base_ref}...HEAD",
                "--",
                "tests/conformance/",
            ]
        )
    for cmd in cmds:
        proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            fail(f"failed to list new conformance fixtures ({' '.join(cmd)}): {proc.stderr.strip()}")
        for line in proc.stdout.splitlines():
            line = line.strip()
            if line.endswith(".kr"):
                rels.add(line)
    return sorted(ROOT / rel for rel in rels if (ROOT / rel).is_file())


def main() -> None:
    parser = argparse.ArgumentParser(description="KOR1 source hygiene gates.")
    parser.add_argument(
        "--base",
        help="Git ref to diff newly added tests/conformance/**/*.kr fixtures against.",
    )
    args = parser.parse_args()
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
    # externs are counted per PAL file (portable vs each target PAL), and the
    # sim PAL is pure KOR: its extern count must stay exactly zero.
    pal_files = [KOR1 / "sys" / name for name in PAL_EXPORT_FILES]
    missing_pal_files = [
        path.relative_to(ROOT).as_posix() for path in pal_files if not path.is_file()
    ]
    if missing_pal_files:
        fail("missing PAL implementation file(s): " + ", ".join(missing_pal_files))
    pal_extern_counts: dict[str, int] = {}
    pal_exports: dict[str, dict[str, tuple[str, frozenset[str]]]] = {}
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
        pal_name = pal.relative_to(KOR1 / "sys").as_posix()
        pal_text = pal.read_text(encoding="utf-8")
        pal_lines = pal_text.splitlines()
        pal_exports[pal_name] = extract_pal_exports(pal_text)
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
        if pal_name == "pal/sim.kr":
            sim_externs = [
                f"{number}: {line.strip()}"
                for number, line in enumerate(pal_lines, 1)
                if 'extern "C"' in line or line.lstrip().startswith("extern ")
            ]
            if sim_externs:
                fail(
                    "kor1/sys/pal/sim.kr must declare zero externs "
                    "(the sim PAL is pure KOR):\n" + "\n".join(sim_externs)
                )
        pal_extern_counts[pal_name] = externs

    # 2b-ii. All five PAL implementations export the same function surface:
    # identical names, signatures (params, return, error channel) and effects.
    baseline_pal = PAL_EXPORT_FILES[0]
    baseline_exports = pal_exports[baseline_pal]
    pal_drift: list[str] = []
    for pal_name in PAL_EXPORT_FILES[1:]:
        current_exports = pal_exports[pal_name]
        missing_exports = sorted(set(baseline_exports) - set(current_exports))
        extra_exports = sorted(set(current_exports) - set(baseline_exports))
        if missing_exports:
            pal_drift.append(
                f"{pal_name}: missing exports {', '.join(missing_exports)} "
                f"(present in {baseline_pal})"
            )
        if extra_exports:
            pal_drift.append(
                f"{pal_name}: extra exports {', '.join(extra_exports)} "
                f"(absent from {baseline_pal})"
            )
        for fname in sorted(set(baseline_exports) & set(current_exports)):
            base_sig, base_effects = baseline_exports[fname]
            cur_sig, cur_effects = current_exports[fname]
            if base_sig != cur_sig:
                pal_drift.append(
                    f"{pal_name}:{fname}: signature drift: `{cur_sig}` != `{base_sig}`"
                )
            if base_effects != cur_effects:
                base_fx = ", ".join(sorted(base_effects)) or "<none>"
                cur_fx = ", ".join(sorted(cur_effects)) or "<none>"
                pal_drift.append(
                    f"{pal_name}:{fname}: effect drift: {{{cur_fx}}} != {{{base_fx}}} "
                    f"({baseline_pal})"
                )
    if pal_drift:
        fail("PAL export surface mismatch:\n" + "\n".join(pal_drift))

    # 2b-iii. All files under kor1/sys (PAL, sys.fs, rt, ...) must not grow
    # stdio file APIs, Win32 ANSI *A APIs or the old state string sentinel.
    for path in sorted((KOR1 / "sys").rglob("*.kr")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.split("//", 1)[0]
            if re.search(r"\b(fopen|fclose|fread|fwrite|fseek|ftell)\b", code):
                fail(
                    "stdio file API banned under kor1/sys "
                    "(fd/handle based I/O only): "
                    f"{path.relative_to(ROOT)}:{number}: {line.strip()}"
                )
            if re.search(
                r"\b(GetEnvironmentVariableA|GetCurrentDirectoryA|GetFileAttributesA|"
                r"CreateDirectoryA|DeleteFileA|RemoveDirectoryA|MoveFileExA|"
                r"FindFirstFileA|FindNextFileA|CreateFileA)\b",
                code,
            ):
                fail(
                    "ANSI *A API banned under kor1/sys (UTF-16 *W only): "
                    f"{path.relative_to(ROOT)}:{number}: {line.strip()}"
                )
            if "__kor_pal_state_v1__" in code:
                fail(
                    "PAL state string sentinel banned: "
                    f"{path.relative_to(ROOT)}:{number}: {line.strip()}"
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

    # 3c. Ban retired @profile(...) across all kor1 sources.
    profile_hits = []
    for path in kr_files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.split("//", 1)[0]
            if "@profile(" in code or (
                "sema/effects/" in path.relative_to(ROOT).as_posix() and "@profile" in code
            ):
                profile_hits.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    if profile_hits:
        fail("forbidden @profile attribute in kor1:\n" + "\n".join(profile_hits))

    # 3d. Permanently ban retired `@profile(...)` / `@arith(...)` and legacy
    # v1 `! Eff + Eff` effect syntax across kor1, the CLI init templates and
    # the whole conformance corpus (only the three negative E0101 fixtures
    # are exempt by exact path).
    retired_targets = [*kr_files, ROOT / "crates" / "kor-cli" / "src" / "main.rs"]
    retired_targets.extend(
        sorted((ROOT / "tests" / "conformance").rglob("*.kr"))
    )
    retired_hits = []
    for path in retired_targets:
        if not path.is_file():
            continue
        retired_hits.extend(retired_syntax_hits(path))
    if retired_hits:
        fail(
            "retired @profile/@arith attribute or legacy v1 `! Eff + Eff` effect syntax:\n"
            + "\n".join(retired_hits)
        )
    if args.base:
        base_hits = []
        for path in new_conformance_files(args.base):
            base_hits.extend(retired_syntax_hits(path))
        if base_hits:
            fail(
                "retired @profile(...)/@arith(...) or legacy v1 syntax in new conformance fixture(s):\n"
                + "\n".join(base_hits)
            )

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
    pal_export_count = len(pal_exports[PAL_EXPORT_FILES[0]])
    pal_raw_names = sorted(
        name for name in pal_exports[PAL_EXPORT_FILES[0]] if name.endswith("Raw")
    )
    if len(pal_raw_names) > 5:
        fail(
            f"PAL *Raw fast-path export ceiling exceeded ({len(pal_raw_names)} > 5): "
            + ", ".join(pal_raw_names)
        )
    print(
        "KOR1_SOURCE_HYGIENE_OK "
        f"files={len(kr_files)} rt_externs={extern_count} "
        f"largest={largest[0]}:{largest[1]} pal_externs={pal_summary} "
        f"pal_exports={pal_export_count} pal_raw_exports={len(pal_raw_names)}"
    )


if __name__ == "__main__":
    main()
