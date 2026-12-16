# KOR v0.1.0 Release Notes

**Version:** `v0.1.0` (seed generation 62) — the first real release after the 0.0.x series.
**KBC3 wire format:** unchanged (`crates/kor-kir/` 0-diff). No new crates; `Cargo.lock` 0-diff.

## Highlights

- **`kor build --release`** — in release mode (`KOR_RELEASE=1`), every `dbg(...)` call is erased to **zero KIR nodes** during lowering, arguments included; Cranelift compiles at `opt_level = speed`. Applies to native `.exe`/`.dll` and `wasm32` `.wasm` alike.
- **`dbg(...)` safety (Law 7)** — free inside `pure func`; under `forbids { Observability }` (or `forbids { Diag }`) it is rejected with **E0274** even in debug builds.
- **Modern `kor new` templates** — `--bin` (default): `kor.pkg` (`edition = "2026"`), `std.io.println($"...")`, `pure func` + `forbids { Blocking, Unbounded, Foreign }`, `@test`; the generated project passes `kor check`, `kor test`, `kor run`, `kor doc --md`, `kor audit --deny-untrusted` and `kor build --release` with zero manual edits. `--lib`: `@kabi` export struct/functions; builds directly with `kor build --shared`, `kor build --target wasm32 --shared`, `kor bind --c` and `kor bind --ts`.
- **Unified `kor test` runner** — deterministic `(module, name)` discovery order, `--seed <u64>` (fixed deterministic default `0xC0FFEE_2026`, never random), `--filter`, and `--json` emitting the frozen **`kor.test.v1`** machine schema (`seed`, `passed`, `failed`, `tests: [{ module, name, status }]`). A failing test never stops the others; the command exits 1.
- **Six machine schemas frozen** — verified on a live project in a single e2e test: `kor.context.v1`, `kor.audit.v1`, `kor.audit.diff.v1`, `kor.doc.v1`, `kor.lsp.v1`, `kor.lock.v1` (plus `kor.test.v1`). `kor audit --deny-untrusted` now treats the platform layers (`sys.*` runtime, `std.*` library) as the trusted computing base and guards user code and user dependency packages.

## Verification numbers

| Measurement | Value |
| --- | --- |
| Seed gen 62 raw / compressed | 10,041,224 B / 4,663,193 B |
| SHA-256 (raw) | `77F6740487BA557D70A92890F1CC5D0F209622572E9B7C6C7785704C6356258C` |
| SHA-256 (compressed) | `DEFD23BBE18B014A1B15C385C014C71FFCD867044B6CD7E785E9621E3E0A73C0` |
| Statistics | lambdas 2643, regions 116199, nodes 634376, values 975177, types 2376 |
| Stage-0 conformance | 135/135 |
| Stage-1 conformance | 407/407 (positive 197/197) |
| Registered diagnostic codes | 72 (`spec/diagnostics/error-registry.toml`) |
| Bootstrap | `stage2 == stage3` fixed point (selftest 42) |
| Determinism | `JOBS=1 == auto == rel == abs == abs_foreign_cwd == seed` SHA-256 bit-identical |
| Cold self-emit | internal median 2541 ms (2591/2541/2508; limit 2580) / cold wall median 2557.8 ms (2627.8/2557.8/2523.7; limit 2750) |
| Native ↔ wasm32 parity | the same KBC3 runs live as a native `.exe` and as wasm32 under Node/V8 (e.g. the v0.1.0 release test) |

## Known 0.1.0 limitations

- `Option<slice>` (`str?`/`T[]?`) uses a hidden sret pointer at internal function boundaries; the public `@kabi` C ABI is unchanged. kor1's own sources do not use the new `str?` returns yet (single-step bootstrap rule).
- `kor doc` documents only the `export` surface; `private` items appear only in the LSP snapshot.
- The LSP snapshot is regenerated through the kor1 worker on every `didOpen`/`didChange`; without a snapshot the Rust server falls back to its existing semantic paths.
- `kor audit --diff` lists platform externs/raw blocks in its inventory; the `--deny-untrusted` gate itself is scoped to user modules and user dependency packages.
- The wasm32 allowlist deliberately excludes OS env/cwd/thread host symbols.
- `poly<I, inline: N>` capacity is checked at compile time (E0290); oversized concrete types are rejected.

## Next target: v0.2.0

- Tier-2 LLVM backend + hierarchical RVSDG E-graph middle end
- Full MetaVM macros (`@verify(maxStack, maxSteps)`)
- GPU profiles (SPIR-V / WGSL / MSL / PTX)
- `.kabi` import side (`import "bindings.h"`)
