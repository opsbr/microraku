// The browser playground's wasm module (ports/wasm, ADR 0017) under node:
// loading, the ABI (D2) and a scheduler that steps the board as the page's
// Worker does, for the test tools `tools/microraku-wasm` and
// `tools/wasm-console.mjs`. Node is a test runtime only (no npm, no
// packages); this file needs node >= 20 and nothing but its built-ins.
//
// The wasm is `$MICRORAKU_WASM`, else `target/wasm/microraku.wasm` (what
// `xtask test-wasm` builds).

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/** The ABI version this file speaks (`mr_abi`). */
export const ABI = 3;

/** The board's input queue (`platform::INPUT_CAP`): input goes in pieces this size. */
export const INPUT_PIECE = 64 * 1024;

/** `mr_step`'s answers. */
export const MORE = 0;
export const IDLE = 1;
export const RESET = 2;

/** The flash's size (`port_common::layout::SIM`). */
export const FLASH_SIZE = 1024 * 1024;

export function wasmPath() {
  return process.env.MICRORAKU_WASM || path.join(ROOT, 'target', 'wasm', 'microraku.wasm');
}

/** Compiles the module once (a power cycle instantiates it again, D5). */
export async function compileModule(file = wasmPath()) {
  let bytes;
  try {
    bytes = fs.readFileSync(file);
  } catch (e) {
    throw new Error(`cannot read ${file} (build it with \`cargo run -p xtask -- test-wasm\`): ${e.message}`);
  }
  return WebAssembly.compile(bytes);
}

const enc = new TextEncoder();

/** One board: an instance of the module and its exports. */
export class Board {
  /**
   * @param {WebAssembly.Module} module
   * @param {(fd: number, bytes: Uint8Array) => void} onWrite console bytes (fd 1) and the panic message (fd 2)
   */
  static async create(module, onWrite) {
    const b = new Board();
    b.onWrite = onWrite;
    // fd 3: the Rust heap refused an allocation; kept (as the page keeps
    // it) to explain a trap that follows, not printed.
    b.refusal = null;
    const imports = {
      env: {
        js_now_us: () => performance.now() * 1000,
        js_write: (fd, ptr, len) => {
          // Copied: the memory may grow (and move) before the callee looks.
          const bytes = new Uint8Array(b.x.memory.buffer, ptr, len).slice();
          if (fd === 3) b.refusal = new TextDecoder().decode(bytes);
          else b.onWrite(fd, bytes);
        },
      },
    };
    const inst = await WebAssembly.instantiate(module, imports);
    b.x = inst.exports;
    const abi = b.x.mr_abi();
    if (abi !== ABI) throw new Error(`the wasm speaks ABI ${abi}, this tool ${ABI}`);
    return b;
  }

  /** Copies `bytes` into a buffer from `mr_alloc`; returns [ptr, len]. */
  put(bytes) {
    const len = bytes.length;
    const ptr = this.x.mr_alloc(len);
    if (ptr === 0) throw new Error(`the board's Rust heap refused ${len} bytes`);
    new Uint8Array(this.x.memory.buffer, ptr, len).set(bytes);
    return [ptr, len];
  }

  /** Before `boot`: the event queue and the GC heap (test exports). */
  config(eventQueue = 32, gcHeap = 320 * 1024) {
    if (this.x.mr_config(eventQueue, gcHeap) !== 0) throw new Error('mr_config after boot');
  }

  /** Powers up: `flash` a 1 MiB image (a mirror) or null for a fresh flash. */
  boot(flash = null, autorun = true) {
    let r;
    if (flash) {
      const [p, n] = this.put(flash);
      r = this.x.mr_boot(p, n, autorun ? 1 : 0); // takes the buffer
    } else {
      r = this.x.mr_boot(0, 0, autorun ? 1 : 0);
    }
    if (r !== 0) throw new Error(`mr_boot: ${r}`);
  }

  /** Calls `f(ptr, len)` with `bytes` in a temporary buffer. */
  with(bytes, f) {
    const [p, n] = this.put(bytes);
    try {
      return f(p, n);
    } finally {
      this.x.mr_free(p, n);
    }
  }

  /** Console bytes, in pieces; returns how many the board took (the rest is dropped). */
  input(bytes) {
    let took = 0;
    for (let i = 0; i < bytes.length; i += INPUT_PIECE) {
      const piece = bytes.subarray(i, i + INPUT_PIECE);
      const n = this.with(piece, (p, len) => this.x.mr_input(p, len));
      took += Math.max(0, n);
      if (n < piece.length) break;
    }
    return took;
  }
  step(ms = 8) {
    return this.x.mr_step(ms);
  }
  wakeInUs() {
    return this.x.mr_wake_in_us();
  }
  busy() {
    return this.x.mr_busy() !== 0;
  }
  /** 0 started, 1 failed (the console says why), 2 busy, 3 not booted or a bad buffer. */
  run(name, src) {
    return this.with(enc.encode(`${name}\0${src}`), (p, n) => this.x.mr_run(p, n));
  }
  install(name, src) {
    return this.with(enc.encode(`${name}\0${src}`), (p, n) => this.x.mr_install(p, n));
  }
  /** `{exit, outcome}` of the last finished program, or null. */
  outcome() {
    const v = this.x.mr_outcome();
    return v < 0 ? null : { exit: v >> 8, outcome: v & 0xff };
  }
  /** 0 real time, 1 virtual (a deadlock ends the program), 2 fast-forward (the page's). */
  setClock(mode) {
    this.x.mr_set_clock(mode);
  }
  /** An event script for the next program; false when it is bad (fd 2 says why). */
  loadEvents(text) {
    return this.with(enc.encode(text), (p, n) => this.x.mr_load_events(p, n)) === 0;
  }
  heapPeak() {
    return this.x.mr_rust_heap_peak();
  }
  heapUsed() {
    return this.x.mr_rust_heap_used();
  }
}

/**
 * Steps a board as the page's Worker does (D3): one pending tick at most,
 * `mr_step(8)` per tick, back at the wake-up time or when input arrives;
 * input is delivered only between steps.
 */
export class Scheduler {
  constructor(board, { onReset = () => {}, onTick = () => {} } = {}) {
    this.board = board;
    this.pending = [];
    this.timer = null;
    this.queued = false;
    this.stopped = false;
    this.onReset = onReset;
    this.onTick = onTick;
  }
  input(bytes) {
    this.pending.push(bytes);
    this.kick();
  }
  kick() {
    if (this.stopped) return;
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    if (!this.queued) {
      this.queued = true;
      setImmediate(() => {
        this.queued = false;
        this.loop();
      });
    }
  }
  stop() {
    this.stopped = true;
    if (this.timer !== null) clearTimeout(this.timer);
  }
  loop() {
    if (this.stopped) return;
    for (const b of this.pending.splice(0)) this.board.input(b);
    const s = this.board.step(8);
    this.onTick(s);
    if (s === RESET) this.onReset();
    if (s === MORE || s === RESET || this.pending.length) return this.kick();
    const w = this.board.wakeInUs();
    if (w < 0) return; // input kicks
    if (w < 1000) return this.kick();
    this.timer = setTimeout(() => {
      this.timer = null;
      this.kick();
    }, w / 1000);
  }
}

/** Board output as the host prints it: `\r\n` as `\n`. */
export function hostText(bytes) {
  return Buffer.from(bytes).toString('utf8').replaceAll('\r\n', '\n');
}
