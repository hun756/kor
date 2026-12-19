#!/usr/bin/env node
// Verifies the built wasm32 flagship module in Node: SIMD128 opcodes,
// zero-copy render-buffer layout, determinism, finite in-bounds particles,
// and the canonical Native/Wasm checksum.
import { readFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const wasmPath = join(here, "web", "sim.wasm");
if (!existsSync(wasmPath)) {
  console.error(`KOR_FLAGSHIP_FAIL missing ${wasmPath}; run build.sh or build.ps1 first`);
  process.exit(1);
}
const bytes = readFileSync(wasmPath);
if (
  bytes.length < 8 ||
  bytes[0] !== 0x00 ||
  bytes[1] !== 0x61 ||
  bytes[2] !== 0x73 ||
  bytes[3] !== 0x6d
) {
  console.error("KOR_FLAGSHIP_FAIL invalid wasm magic");
  process.exit(1);
}
// Every SIMD128 instruction in the module is prefixed with the 0xFD escape.
if (!bytes.includes(0xfd)) {
  console.error("KOR_FLAGSHIP_FAIL wasm module has no 0xFD SIMD128 opcode");
  process.exit(1);
}
const EXPECTED_CHECKSUM = "e19ce048578431aa";
const SEED = 42n;
const COUNT = 256;
const STEPS = 120;
const DT = 0.015625;
const AX = 0.75;
const AY = 0.25;
const FNV_OFFSET = 0xcbf29ce484222325n;
const FNV_PRIME = 0x100000001b3n;
const U64_MASK = (1n << 64n) - 1n;

function fnv1a(words) {
  let h = FNV_OFFSET;
  for (const word of words) {
    let w = BigInt(word);
    for (let k = 0; k < 4; k++) {
      h = ((h ^ (w & 0xffn)) * FNV_PRIME) & U64_MASK;
      w >>= 8n;
    }
  }
  return h.toString(16).padStart(16, "0");
}

async function runOnce() {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  for (const name of [
    "sim_create",
    "sim_destroy",
    "sim_step",
    "sim_render_buf_ptr",
    "sim_count",
    "sim_checksum",
  ]) {
    if (typeof e[name] !== "function") {
      throw new Error(`missing wasm export ${name}`);
    }
  }
  const handle = e.sim_create(SEED, COUNT);
  if (handle === 0n || handle === 0) {
    throw new Error("sim_create returned a null handle");
  }
  if (e.sim_count(handle) !== COUNT) {
    throw new Error(`sim_count mismatch: ${e.sim_count(handle)}`);
  }
  const ptr = Number(e.sim_render_buf_ptr(handle));
  if (!Number.isSafeInteger(ptr) || ptr <= 0 || (ptr & 15) !== 0) {
    throw new Error(`render buffer pointer is not a valid 16-byte-aligned address: ${ptr}`);
  }
  if (ptr + COUNT * 16 > e.memory.buffer.byteLength) {
    throw new Error("render buffer lies outside wasm linear memory");
  }
  // Zero-copy: this typed array aliases wasm linear memory directly.
  const view = new Float32Array(e.memory.buffer, ptr, COUNT * 4);
  for (let i = 0; i < view.length; i++) {
    if (!Number.isFinite(view[i])) {
      throw new Error(`non-finite initial particle value at ${i}`);
    }
  }
  for (let s = 0; s < STEPS; s++) {
    e.sim_step(handle, DT, AX, AY, 1);
  }
  for (let p = 0; p < COUNT; p++) {
    const x = view[p * 4];
    const y = view[p * 4 + 1];
    const vx = view[p * 4 + 2];
    const vy = view[p * 4 + 3];
    if (![x, y, vx, vy].every(Number.isFinite)) {
      throw new Error(`non-finite particle state at ${p}`);
    }
    if (x < 0 || x > 1 || y < 0 || y > 1) {
      throw new Error(`particle ${p} escaped [0,1]: x=${x} y=${y}`);
    }
  }
  const checksum = BigInt.asUintN(64, e.sim_checksum(handle));
  const hex = checksum.toString(16).padStart(16, "0");
  const recomputed = fnv1a(new Uint32Array(e.memory.buffer, ptr, COUNT * 4));
  if (hex !== recomputed) {
    throw new Error(`wasm checksum ${hex} != FNV-1a over render buffer ${recomputed}`);
  }
  e.sim_destroy(handle);
  return { hex, ptr, view };
}

const first = await runOnce();
const second = await runOnce();
if (first.hex !== second.hex) {
  console.error(`KOR_FLAGSHIP_FAIL nondeterministic checksum: ${first.hex} vs ${second.hex}`);
  process.exit(1);
}
if (first.hex !== EXPECTED_CHECKSUM) {
  console.error(`KOR_FLAGSHIP_FAIL checksum ${first.hex} != native ${EXPECTED_CHECKSUM}`);
  process.exit(1);
}
console.log(
  `KOR_FLAGSHIP_WASM_OK bytes=${bytes.length} ptr=${first.ptr} ` +
    `count=${COUNT} checksum=${first.hex} simd128=0xFD`,
);
