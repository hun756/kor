const MAX_COUNT = 1024;
const DEFAULT_SEED = 42n;
const DEFAULT_COUNT = 256;
const MIN_DT = 1 / 240;
const MAX_DT = 1 / 30;

const canvas = document.getElementById("stage");
const ctx = canvas.getContext("2d", { alpha: false });
const fatal = document.getElementById("fatal");
const fpsEl = document.getElementById("stat-fps");
const tickEl = document.getElementById("stat-tick");
const ptrEl = document.getElementById("stat-ptr");
const checksumEl = document.getElementById("stat-checksum");
const countSelect = document.getElementById("count-select");
const pauseBtn = document.getElementById("pause-btn");
const stepBtn = document.getElementById("step-btn");
const resetBtn = document.getElementById("reset-btn");
const seedLabel = document.getElementById("seed-label");

let exportsRef = null;
let handle = null;
let count = 0;
let ptr = 0;
let view = null;
let paused = false;
let seed = DEFAULT_SEED;
let attractX = 0.5;
let attractY = 0.5;
let pointerDown = false;
let frames = 0;
let fpsTicks = 0;
let fpsWindowStart = performance.now();
let tickAvg = 0;
let checksumCounter = 0;
let lastFrame = performance.now();
let dpr = 1;

function showFatal(message) {
  fatal.hidden = false;
  fatal.textContent = message;
}

function resizeCanvas() {
  const rect = canvas.getBoundingClientRect();
  dpr = Math.max(1, Math.min(2, window.devicePixelRatio || 1));
  const width = Math.max(1, Math.round(rect.width * dpr));
  const height = Math.max(1, Math.round(rect.height * dpr));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
}

function updateChecksum() {
  if (!exportsRef || handle === null) {
    return;
  }
  const value = BigInt.asUintN(64, exportsRef.sim_checksum(handle));
  checksumEl.textContent = value.toString(16).padStart(16, "0");
}

function initialize(seedValue, countValue) {
  if (handle !== null) {
    exportsRef.sim_destroy(handle);
    handle = null;
  }
  const created = exportsRef.sim_create(seedValue, countValue);
  if (created === 0 || created === 0n) {
    throw new Error(`sim_create rejected count ${countValue}`);
  }
  handle = created;
  count = Number(exportsRef.sim_count(handle));
  if (count <= 0) {
    exportsRef.sim_destroy(handle);
    handle = null;
    throw new Error(`sim_count returned ${count}`);
  }
  ptr = Number(exportsRef.sim_render_buf_ptr(handle));
  if (!Number.isSafeInteger(ptr) || ptr <= 0) {
    throw new Error("sim_render_buf_ptr returned an invalid address");
  }
  const expectedBytes = count * 4 * 4;
  if (ptr + expectedBytes > exportsRef.memory.buffer.byteLength) {
    throw new Error("render buffer lies outside wasm linear memory");
  }
  // Zero-copy view: aliases wasm linear memory directly, refreshed only if
  // the buffer ever grows (sim_step never allocates).
  view = new Float32Array(exportsRef.memory.buffer, ptr, count * 4);
  ptrEl.textContent = `0x${ptr.toString(16).toUpperCase()}`;
  updateChecksum();
}

function draw() {
  if (!view) {
    return;
  }
  const cssWidth = canvas.width / dpr;
  const cssHeight = canvas.height / dpr;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = "#0b0d10";
  ctx.fillRect(0, 0, cssWidth, cssHeight);

  for (let i = 0; i < count; i++) {
    const base = i * 4;
    const x = view[base];
    const y = view[base + 1];
    const vx = view[base + 2];
    const vy = view[base + 3];
    const speed = Math.min(1, Math.hypot(vx, vy) / 0.35);
    const r = Math.round(94 + 157 * speed);
    const g = Math.round(234 - 88 * speed);
    const b = Math.round(212 - 152 * speed);
    ctx.fillStyle = `rgb(${r},${g},${b})`;
    ctx.fillRect(x * cssWidth - 0.9, y * cssHeight - 0.9, 1.8, 1.8);
  }

  if (pointerDown) {
    ctx.strokeStyle = "#fbbf24";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(attractX * cssWidth, attractY * cssHeight, 10, 0, Math.PI * 2);
    ctx.stroke();
  }
}

function updateFps(now) {
  fpsTicks += 1;
  const elapsed = now - fpsWindowStart;
  if (elapsed >= 400) {
    fpsEl.textContent = Math.round((fpsTicks * 1000) / elapsed).toString();
    fpsTicks = 0;
    fpsWindowStart = now;
  }
}

function frame(now) {
  requestAnimationFrame(frame);
  const deltaMs = Math.max(0, now - lastFrame);
  lastFrame = now;
  if (!exportsRef || handle === null || !view) {
    return;
  }
  if (!paused) {
    const dt = Math.min(MAX_DT, Math.max(MIN_DT, deltaMs / 1000));
    const started = performance.now();
    exportsRef.sim_step(handle, dt, attractX, attractY, pointerDown ? 1 : 0);
    const tick = performance.now() - started;
    tickAvg = tickAvg === 0 ? tick : tickAvg * 0.9 + tick * 0.1;
    tickEl.textContent = tickAvg < 10 ? tickAvg.toFixed(2) : tickAvg.toFixed(1);
    frames += 1;
    checksumCounter += 1;
    if (checksumCounter >= 8) {
      checksumCounter = 0;
      updateChecksum();
    }
  }
  draw();
  updateFps(now);
}

function pointerPosition(event) {
  const rect = canvas.getBoundingClientRect();
  const x = (event.clientX - rect.left) / Math.max(1, rect.width);
  const y = (event.clientY - rect.top) / Math.max(1, rect.height);
  attractX = Math.min(1, Math.max(0, x));
  attractY = Math.min(1, Math.max(0, y));
}

canvas.addEventListener("pointerdown", (event) => {
  pointerDown = true;
  pointerPosition(event);
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener("pointermove", (event) => {
  if (pointerDown) {
    pointerPosition(event);
  }
});
canvas.addEventListener("pointerup", (event) => {
  pointerDown = false;
  if (canvas.hasPointerCapture(event.pointerId)) {
    canvas.releasePointerCapture(event.pointerId);
  }
});
canvas.addEventListener("pointercancel", () => {
  pointerDown = false;
});
window.addEventListener("blur", () => {
  pointerDown = false;
});
window.addEventListener("resize", resizeCanvas);

countSelect.addEventListener("change", () => {
  if (!exportsRef) {
    return;
  }
  const next = Math.min(MAX_COUNT, Number(countSelect.value));
  initialize(seed, next);
  updateChecksum();
});
pauseBtn.addEventListener("click", () => {
  paused = !paused;
  pauseBtn.textContent = paused ? "Resume" : "Pause";
});
stepBtn.addEventListener("click", () => {
  if (!exportsRef || handle === null || !view) {
    return;
  }
  exportsRef.sim_step(handle, 1 / 60, attractX, attractY, pointerDown ? 1 : 0);
  updateChecksum();
  draw();
});
resetBtn.addEventListener("click", () => {
  if (!exportsRef) {
    return;
  }
  seed = DEFAULT_SEED;
  const next = Math.min(MAX_COUNT, Number(countSelect.value));
  initialize(seed, next);
  updateChecksum();
  seedLabel.textContent = `SEED ${seed.toString()}`;
});

async function boot() {
  resizeCanvas();
  try {
    const response = await fetch("./sim.wasm", { cache: "no-store" });
    if (!response.ok) {
      throw new Error(`HTTP ${response.status} while loading ./sim.wasm`);
    }
    const bytes = await response.arrayBuffer();
    const { instance } = await WebAssembly.instantiate(bytes, {});
    exportsRef = instance.exports;
    seedLabel.textContent = `SEED ${seed.toString()}`;
    initialize(seed, DEFAULT_COUNT);
    countSelect.value = String(DEFAULT_COUNT);
    requestAnimationFrame(frame);
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    showFatal(
      `Unable to start the KOR wasm module.\nServe this folder over HTTP (for example: python -m http.server 8080) and build web/sim.wasm with build.ps1 or build.sh.\n\n${detail}`,
    );
  }
}

boot();
