# KOR v0.1.1 Benchmarks and Verification Report

Sprint 56 (`v0.1.1`) — security hardening and the `<=1900 ms` internal /
`<=2000 ms` cold wall speed wall. Seed promoted to generation **63**
(raw `10494552` bytes, SHA-256 `4274D098E4364F965C491ED21FFCBC10EB84EB364A5E2B97350D4945D5D4DCFE`).

## Gate Summary (14 lines)

| # | Gate | Result |
| --- | --- | --- |
| 1 | `cargo xtask codegen --check` | PASS — generated syntax + 72-code registry in sync |
| 2 | Protected paths + `Cargo.lock` 0-diff | PASS — spec, kor-syntax/hir/sema/diag/kir, existing positive/compile_fail corpora, Cargo.lock untouched |
| 3 | Mandatory deliverables | PASS — 4 fixtures (2 release-opt positive, reserved-namespace positive/compile_fail) + 4 `e2e_v011_security_and_opt` tests + benchmarks |
| 4 | `cargo xtask fmt-kor1` + `--check` | PASS — 76 modules formatted, check clean |
| 5 | `cargo xtask check-layers` | PASS — DAG verified for 14 crates, unsafe policy intact |
| 6 | `cargo fmt --all -- --check` | PASS |
| 7 | `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| 8 | Stage-0 conformance (`cargo xtask conformance`) | PASS — 135/135 fixtures |
| 9 | Seed promotion + bootstrap | PASS — gen 63, `stage2 == stage3`, selftest 42, workspace check/ws counts |
| 10 | Stage-1 conformance (`--stage1`) | PASS — 411/411 (0.0.1 pos 40, neg 95; 0.0.2 pos 160, neg 116) |
| 11 | Stage-1 positive-only | PASS — 200/200 |
| 12 | `cargo test --workspace` + explicit `e2e_v011` | PASS — workspace green, 4/4 Sprint 56 E2E |
| 13 | Determinism SHA lock | PASS — `JOBS=1 == auto == rel == abs == abs_foreign_cwd == seed SHA` |
| 14 | Speed wall (`KOR1_NO_CACHE=1`, `KOR_NO_OBJ_CACHE=1`) | PASS — 3-run cold wall median `1828.7 ms <= 2000 ms`, internal median `1811 ms <= 1900 ms` |

## `KOR1_TIMING` gen 62 vs gen 63

Worker built from the gen 63 seed and run on the current `kor1/main.kr`
(`KOR1_NO_CACHE=1`, `KOR_NO_OBJ_CACHE=1`, medians of three cold runs; ms):

| Phase | gen 62 | gen 63 | Delta |
| --- | ---: | ---: | ---: |
| `load_lex_parse` | 206 | 216 | +10 (+4.9%) |
| `hir_ingest` | 106 | 106 | 0 (0.0%) |
| `sema` | 779 | 494 | -285 (-36.6%) |
| `kir_emit` | 981 | 633 | -348 (-35.5%) |
| `opt` | 512 | 252 | -260 (-50.8%) |
| `encode` | 127 | 97 | -30 (-23.6%) |
| **internal `total`** | **2721** | **1811** | **-910 (-33.4%)** |
| **cold wall** | **2741.4** | **1828.7** | **-912.7 (-33.3%)** |

The gen 62 baseline was measured with the committed gen 62 seed worker on the
same machine; gen 63 reflects the Sprint 56 RVSDG release passes plus memoization,
hash-indexed tables, direct emit/list fast paths, and cached lowering.

## C / Rust / KOR Benchmark Results

Native AOT executables built from the `benchmarks/v011/` kernels. KOR debug and
release binaries are built from the worker's debug/release KBC (`KOR_RELEASE=1`
selects the release-only RVSDG passes). Medians in ms after one warmup run;
all four implementations print the same bit-exact checksum.

| Benchmark | C (`clang -O2`) | Rust (`rustc -O`) | KOR debug | KOR release | Checksum |
| --- | ---: | ---: | ---: | ---: | ---: |
| `particle_simd_1m` | 31.05 | 31.07 | 113.92 | 69.70 | `2282336993205765632` |
| `slice_dsp_and_poly_inline` | 12.07 | 11.78 | 58.19 | 31.52 | `-441572691` |

KOR release improves over KOR debug by **1.63x** on `particle_simd_1m`
(113.92 -> 69.70 ms) and **1.85x** on `slice_dsp_and_poly_inline`
(58.19 -> 31.52 ms), while preserving identical checksums.

## KBC3 Node Reduction Ratios (release vs debug)

| Program | Debug nodes | Release nodes | Removed | Ratio | Debug bytes | Release bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `release_opt_const_branch_and_leaf_inline` | 102 | 98 | 4 | 3.92% | 1272 | 1152 |
| `release_opt_bce_for_range_and_for_in_slice` | 235 | 230 | 5 | 2.13% | 2600 | 2448 |
| `particle_simd_1m` | 2463 | 2426 | 37 | 1.50% | 27104 | 26536 |
| `slice_dsp_and_poly_inline` | 3448 | 3400 | 48 | 1.39% | 37208 | 36416 |
| Release/determinism generated program | 2964 | 2846 | 118 | 3.98% | 32336 | 30424 |

Release KBC keeps deterministic trap behavior: unprovable out-of-bounds indices
still trap (`exit 101`, `kor panic[T3]: index out of bounds`) while statically
proven `0 <= i < len` checks are removed only under `KOR_RELEASE=1`.
