# kor

KOR is a layered compiler project. The workspace ships a complete L0–L4 pipeline
in Rust: a lossless `.kr` front end, HIR and semantic analysis over an
incremental `QueryDb`, a KIR/RVSDG middle end with a Cranelift JIT and native
object backend, and L4 tooling (`kor-fmt`, `kor-lsp`, the `kor` CLI). A
KOR-written Stage-1 self-hosting workspace (`kor1/`) is under active development
alongside it.

## Architecture

| Layer | Crates | Responsibility |
| --- | --- | --- |
| L0 | `kor-base`, `kor-diag` | Arenas, spans, interning, hashes, diagnostics |
| L1 | `kor-syntax`, `kor-lexer`, `kor-parser` | CST, UTF-8 lexing, Pratt parsing |
| L2 | `kor-hir`, `kor-sema`, `kor-db` | Item tree, semantic analysis, incremental queries |
| L3 | `kor-kir`, `kor-kir-capi`, `kor-codegen-cranelift` | Universal IR, C99 ABI, native backend |
| L4 | `kor-lsp`, `kor-fmt`, `kor-cli` | Editor and command-line tooling |

`cargo xtask check-layers` enforces the graph: dependency edges may never point
upward, L3 crates may depend only on L0 or another L3 crate, and the graph must
stay acyclic.

`#![forbid(unsafe_code)]` is written on every crate root except two, and both
exceptions are asserted by the same xtask check: `kor-kir-capi` lifts the deny
crate-wide for its C ABI boundary, and `kor-codegen-cranelift` keeps its root
unattributed while scoping `#![allow(unsafe_code)]` to
`crates/kor-codegen-cranelift/src/jit.rs`.

## Status

Implemented:

- `.kr` lexing, a lossless CST, and a Pratt parser with deterministic ASI —
  both valid and malformed input preserve `root.to_string() == source`
- HIR item trees, semantic analysis (types, generics, ownership, effect rows),
  and incremental `QueryDb` queries
- KIR with its verifier, the KBC2 codec, and the `libkir` C ABI
- Cranelift backend: in-process JIT execution and native object emission with
  runtime shims linked into an executable
- `kor` CLI: `check`, `ir emit`, `ir verify`, `run`, `build`, `fmt`, `lsp`
- `kor-fmt` (idempotence asserted over the conformance corpus and the `kor1/`
  workspace by `crates/kor-fmt/tests/corpus.rs`) and a single-threaded, sans-IO
  `kor-lsp` serving hover, go-to-definition, document symbols, completion, and
  formatting
- 126 conformance fixtures (33 positive, 93 compile-fail) across 168 `.kr`
  files, driven by `cargo xtask conformance`
- `kor1/`: 22 KOR modules in 7 layers (`sys`, `std`, `syntax`, `hir`, `ws`,
  `sema`, `app`) declared in `kor1/kor.ws`, with a `selftest()` entry point

Specification:

- `spec/grammar/kor.ungrammar` — the binding CST schema
- `spec/diagnostics/error-registry.toml` — single source of truth for
  diagnostic codes and the semantic `DiagCode` variants
- `spec/rfcs/` — intentionally empty in git; local RFC drafts live under
  gitignored `docs/`

## Commands

```text
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

cargo xtask codegen
cargo xtask codegen --check
cargo xtask check-layers
cargo xtask conformance

cargo run -p kor-cli -- check tests/conformance/positive/module_and_func.kr
cargo run -p kor-cli -- check --message-format=json tests/conformance/positive/module_and_func.kr
cargo run -p kor-cli -- ir emit <file.kr> --out <file.kbc>
cargo run -p kor-cli -- ir verify <file.kbc>
cargo run -p kor-cli -- run <file.kr>
cargo run -p kor-cli -- build <file.kr> -o <exe>
cargo run -p kor-cli -- fmt <path...> --check
cargo run -p kor-cli -- lsp
```

`cargo xtask codegen` writes:

- `crates/kor-syntax/src/ast/generated.rs` (from `spec/grammar/kor.ungrammar`)
- `crates/kor-diag/src/codes_generated.rs` (from
  `spec/diagnostics/error-registry.toml`)

Generated files are not hand-edited. `cargo xtask codegen --check` is the drift
gate. JSON diagnostics use JSON-Lines: one serialized `Diagnostic` object per
line.

## Toolchain

Rust is pinned to `1.97.1`; the workspace uses edition 2024 and resolver 3.
`.cargo/config.toml` maps `cargo xtask` to the `xtask` package and selects
`-fuse-ld=lld` for `x86_64-unknown-linux-gnu`; other targets use their default
linker.
