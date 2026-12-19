# KOR Flagship Simulation (`examples/flagship_sim/`)

A live, zero-copy browser particle field and deterministic native/wasm32
benchmark built from one KOR source file (`sim.kr`) with `Simd<f32, 4>`
SIMD128 acceleration.

## Build

Prerequisites: a built `kor` CLI (`cargo build -p kor-cli`) and the Stage-1
worker binary under `target/kor1-cache` (run `cargo xtask bootstrap` once, or
set `KOR1_BIN`).

Windows (PowerShell):

```powershell
pwsh -File examples/flagship_sim/build.ps1
```

Linux / macOS:

```sh
bash examples/flagship_sim/build.sh
```

Both scripts run:

```sh
kor build --target wasm32 --lib examples/flagship_sim/sim.kr -o examples/flagship_sim/web/sim.wasm
```

`KOR_BIN` can override the `kor` executable path; otherwise `kor` on `PATH` or
`target/{release,debug}/kor` is used. The generated `web/sim.wasm` is ignored
by git.

## Run the live field

Serve `web/` over HTTP (ES modules and `fetch` require http/https):

```sh
python -m http.server 8080 --directory examples/flagship_sim/web
```

Open <http://localhost:8080/>. Drag on the field to steer the attractor; use
the control bar to switch between 256 / 512 / 1024 particles, pause, single
step, or reset the deterministic seed. The telemetry strip shows FPS, smoothed
Wasm tick time, `SIMD128: ACTIVE`, the zero-copy render buffer address, and the
live FNV-1a checksum (hex) of the particle buffer.

## Deterministic native / wasm32 parity

```sh
KOR1_BIN=target/kor1-cache/<hash>/kor1.exe target/debug/kor.exe run examples/flagship_sim/sim_main.kr
```

Native prints `checksum=<16 hex>` and `result = 42` after
`sim_create(42, 256)`, 120 steps of `sim_step(handle, 0.015625, 0.75, 0.25, 1)`
and `sim_destroy(handle)`. The wasm32 module exports the same opaque-handle API
(`sim_create`, `sim_destroy`, `sim_step`, `sim_render_buf_ptr`, `sim_count`,
`sim_checksum`) and produces the bit-identical checksum `e19ce048578431aa` in
Node and in the browser.

```sh
node examples/flagship_sim/verify_wasm.mjs
```

## Architecture

- **Opaque handles + zero-copy render layout:** one aligned raw state block
  (`16 B` header + `1024 * 16 B` particles) is owned by the `usize` handle
  returned from `sim_create(seed, count) -> usize` and released by
  `sim_destroy(handle)`. The render buffer is flat AoS f32:
  `[x0, y0, vx0, vy0, ...]`. `sim_render_buf_ptr(handle)` returns its byte
  address; JS creates `new Float32Array(wasm.memory.buffer, ptr, count * 4)`
  once and reads it directly every frame with no copy. No KorContext channel
  or hidden global carries the state.
- **SIMD128 hot step:** `sim_step(handle, dt, ax, ay, attract)` loads four
  particles as four AoS 16-byte vectors, transposes to four SoA
  `Simd<f32, 4>` vectors via `shuffle4`, applies damping + attractor velocity
  update + position integration + wall reflection/clamp entirely in 4-lane
  SIMD arithmetic (`min`/`max`/`abs` and `shuffle4`), then transposes back and
  stores. The wasm32 module contains real `0xFD` SIMD128 instructions; native
  uses Cranelift SIMD lowering with the same IEEE f32 results.
- **Real-time effect proof:** `sim_step` is declared
  `forbids { Blocking, Unbounded, Foreign }`. No heap allocation, blocking
  call, or foreign capability is reachable in the hot loop; adding a
  `List<i32>` allocation/push inside it is rejected by the compiler with
  `E0274`. `sim_create` allocates the state block once (via `kor_rt_alloc`)
  and returns its opaque handle; `sim_step` reuses it with zero heap traffic,
  and `sim_destroy` frees it once.
- **Determinism:** SplitMix64 initializes positions/velocities from the seed
  through exact 16-bit mantissa construction (no integer-to-float rounding
  drift), particle updates use only deterministic f32 ops, and
  `sim_checksum(handle)` runs FNV-1a over the raw f32 bit patterns as u32 words.
- **Native entry:** `sim_main.kr` imports the same `sim` module and drives the
  same exported functions, printing the canonical checksum for comparison.
