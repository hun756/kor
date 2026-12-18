#!/usr/bin/env bash
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
OUT_DIR="$HERE/web"
ENTRY="$HERE/sim.kr"
OUTPUT="$OUT_DIR/sim.wasm"

if [[ -n "${KOR_BIN:-}" ]]; then
  KOR="$KOR_BIN"
elif command -v kor >/dev/null 2>&1; then
  KOR="$(command -v kor)"
else
  KOR=""
  for candidate in \
    "$REPO/target/release/kor" \
    "$REPO/target/debug/kor" \
    "$REPO/target/release/kor.exe" \
    "$REPO/target/debug/kor.exe"
  do
    if [[ -x "$candidate" ]]; then
      # Prefer the newest binary so a stale release build does not shadow a
      # fresh debug build.
      if [[ -z "$KOR" || "$candidate" -nt "$KOR" ]]; then
        KOR="$candidate"
      fi
    fi
  done
fi

if [[ -z "$KOR" ]]; then
  echo "kor binary not found: build kor-cli (cargo build -p kor-cli) or set KOR_BIN" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
"$KOR" build --target wasm32 --lib "$ENTRY" -o "$OUTPUT"
if [[ ! -f "$OUTPUT" ]]; then
  echo "expected wasm output was not produced: $OUTPUT" >&2
  exit 1
fi
SIZE="$(wc -c < "$OUTPUT" | tr -d '[:space:]')"
echo "Built $OUTPUT ($SIZE bytes)"
