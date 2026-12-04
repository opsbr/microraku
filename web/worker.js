// The board's loop (ADR 0017 D3): one instance of the wasm module (the
// board runtime with hal-fake, ports/wasm), stepped by one scheduler.
//
// The VM never blocks: `mr_step(8)` runs at most 8 ms of slices and
// returns; the scheduler comes back through a MessageChannel at once when
// there is more to do, at the board's wake-up time (a timer that only
// posts to the channel, so timers never nest and are not clamped), or
// when a message from the page arrives. Every path goes through kick(),
// so there is never more than one pending tick.
//
// Output has backpressure: the board's console bytes are posted in
// messages of at most 64 KiB, and the board is not stepped while more
// than 1 MiB of posted output is unacknowledged by the page (which acks
// what it has rendered), so a `say` flood runs at the terminal's speed.
//
// Messages (page -> Worker): boot, input, stop, run, install, reset, pin,
// clock, ack, frame, stats (tests), trap (tests: a wasm trap).
// Messages (Worker -> page): ready, out, panic, crash, flash, outcome,
// stopped, started, reset, paused, pins, stats.
//
// Plain JavaScript, no imports: it also runs under node's worker_threads
// for `just test-wasm` (tools/wasm-worker-check.mjs and its shim).

const ABI = 2;
const STEP_MS = 8;
const MAX_UNACKED = 1 << 20;
const MAX_MESSAGE = 64 << 10;
const MORE = 0;
const RESET = 2;
const PINS = 30;
const RECORD = 8;
const SECTOR = 4096;
const FLASH_LOG_CAP = 16 * (8 + SECTOR);

const enc = new TextEncoder();

let x = null; // the module's exports
let dead = false;
// Output the board wrote and the page has not been sent yet (Uint8Array).
let held = [];
let heldBytes = 0;
// Posted output the page has not acknowledged, in the current epoch. An
// epoch starts at every stop/run/install/reset: the page discards what it
// has not rendered, and so does the Worker.
let unacked = 0;
let epoch = 0;
let stopSeq = null;
let queued = null; // {kind: 'run'|'install'|'reset', seq, name, src}
let lastSkipped = 0;
let pinsPtr = 0;
let flashPtr = 0;
const stats = { steps: 0, maxUnacked: 0, maxHeld: 0, posted: 0 };

let timer = null;
let tickQueued = false;
const channel = new MessageChannel();
channel.port1.onmessage = () => {
  tickQueued = false;
  loop();
};

function kick() {
  if (timer !== null) {
    clearTimeout(timer);
    timer = null;
  }
  if (!tickQueued && !dead) {
    tickQueued = true;
    channel.port2.postMessage(0);
  }
}

function post(msg, transfer) {
  self.postMessage(msg, transfer || []);
}

function die(message) {
  dead = true;
  if (timer !== null) clearTimeout(timer);
  // What the board wrote before the trap still goes out.
  flushHeld(true);
  post({ type: 'crash', message: String(message) });
}

/** Copies `bytes` into a buffer from `mr_alloc` and calls f(ptr, len). */
function withBytes(bytes, f) {
  const len = bytes.length;
  const ptr = x.mr_alloc(len);
  if (ptr === 0) throw new Error(`the board's Rust heap refused ${len} bytes`);
  new Uint8Array(x.memory.buffer, ptr, len).set(bytes);
  try {
    return f(ptr, len);
  } finally {
    x.mr_free(ptr, len);
  }
}

function input(bytes) {
  if (bytes.length) withBytes(bytes, (p, n) => x.mr_input(p, n));
}

/** Posts held output while the page has room for it (all of it with `force`). */
function flushHeld(force = false) {
  while (held.length && (force || unacked < MAX_UNACKED)) {
    const room = force ? MAX_MESSAGE : Math.min(MAX_MESSAGE, MAX_UNACKED - unacked);
    let n = 0;
    const parts = [];
    while (held.length && n < room) {
      const h = held[0];
      const take = Math.min(h.length, room - n);
      parts.push(take === h.length ? h : h.subarray(0, take));
      if (take === h.length) held.shift();
      else held[0] = h.subarray(take);
      n += take;
    }
    const msg = new Uint8Array(n);
    let o = 0;
    for (const p of parts) {
      msg.set(p, o);
      o += p.length;
    }
    heldBytes -= n;
    unacked += n;
    stats.posted += n;
    if (unacked > stats.maxUnacked) stats.maxUnacked = unacked;
    post({ type: 'out', epoch, bytes: msg }, [msg.buffer]);
  }
}

function newEpoch(seq) {
  epoch = seq;
  held = [];
  heldBytes = 0;
  unacked = 0;
}

function boot(m) {
  const imports = {
    env: {
      js_now_us: () => performance.now() * 1000,
      js_write: (fd, ptr, len) => {
        // Copied: the memory may grow (and move) before anyone looks.
        const bytes = new Uint8Array(x.memory.buffer, ptr, len).slice();
        if (fd === 2) {
          post({ type: 'panic', text: new TextDecoder().decode(bytes) });
          return;
        }
        held.push(bytes);
        heldBytes += len;
        if (heldBytes > stats.maxHeld) stats.maxHeld = heldBytes;
      },
    },
  };
  // Synchronous: messages that arrive meanwhile wait for the board.
  const inst = new WebAssembly.Instance(m.module, imports);
  x = inst.exports;
  const abi = x.mr_abi();
  if (abi !== ABI) throw new Error(`the wasm speaks ABI ${abi}, worker.js ${ABI}`);
  pinsPtr = x.mr_alloc(PINS * RECORD);
  flashPtr = x.mr_alloc(FLASH_LOG_CAP);
  let r;
  if (m.flash) {
    const bytes = new Uint8Array(m.flash);
    const ptr = x.mr_alloc(bytes.length);
    if (ptr === 0) throw new Error('no room for the flash image');
    new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
    r = x.mr_boot(ptr, bytes.length, m.autorun ? 1 : 0); // takes the buffer
  } else {
    r = x.mr_boot(0, 0, m.autorun ? 1 : 0);
  }
  if (r !== 0) throw new Error(`mr_boot: ${r}`);
  x.mr_set_clock(m.virtual ? 1 : 0);
  lastSkipped = x.mr_skipped_us();
  post({ type: 'ready' });
  afterStep();
  flushHeld();
  kick();
}

/** Starts a queued run, install or reset once the board is free. */
function startQueued() {
  const q = queued;
  queued = null;
  if (q.kind === 'reset') {
    // `:reset` at a clean prompt (the Ctrl-C before it ended any job and
    // threw away half-typed input).
    input(enc.encode(':reset\r'));
    post({ type: 'started', seq: q.seq, kind: q.kind, result: 0 });
    return;
  }
  // Answered before the compile: compile-time code that never ends
  // (`BEGIN { loop { } }`) is then the program's, which Stop ends with a
  // power cycle, not a run the page would repeat.
  post({ type: 'started', seq: q.seq, kind: q.kind });
  const bytes = enc.encode(`${q.name}\0${q.src}`);
  const f = q.kind === 'run' ? x.mr_run : x.mr_install;
  // 0 started, 1 failed (the console says why); not busy (checked).
  withBytes(bytes, (p, n) => f(p, n));
}

/** What follows every step: the flash mirror, the outcome, the stop and the queue. */
function afterStep() {
  for (;;) {
    const n = x.mr_flash_log(flashPtr, FLASH_LOG_CAP);
    if (n <= 0) break;
    const bytes = new Uint8Array(x.memory.buffer, flashPtr, n).slice();
    post({ type: 'flash', bytes }, [bytes.buffer]);
  }
  const o = x.mr_outcome();
  if (o >= 0) post({ type: 'outcome', exit: o >> 8, outcome: o & 0xff });
  const skipped = x.mr_skipped_us();
  if (skipped > lastSkipped) {
    post({ type: 'paused', us: skipped - lastSkipped });
    lastSkipped = skipped;
  }
  const busy = x.mr_busy() !== 0;
  if (stopSeq !== null && !busy) {
    post({ type: 'stopped', seq: stopSeq });
    stopSeq = null;
  }
  if (queued !== null && !busy) startQueued();
}

function loop() {
  if (!x || dead) return;
  try {
    flushHeld();
    // Backpressure: the page's ack kicks again.
    if (held.length) return;
    const s = x.mr_step(STEP_MS);
    stats.steps++;
    flushHeld();
    if (s === RESET) post({ type: 'reset' });
    afterStep();
    flushHeld();
    if (held.length) return;
    if (s === MORE || s === RESET) return kick();
    const w = x.mr_wake_in_us();
    if (w < 0) return; // only input wakes it
    if (w < 1000) return kick(); // below timer resolution: poll
    timer = setTimeout(kick, w / 1000);
  } catch (e) {
    die(e && e.message ? e.message : e);
  }
}

/** Ctrl-C to the board when it is busy. */
function interruptIfBusy() {
  if (x.mr_busy() !== 0) input(Uint8Array.of(3));
}

self.onmessage = (e) => {
  const m = e.data;
  if (dead) return;
  try {
    switch (m.type) {
      case 'boot':
        boot(m);
        return;
      case 'input':
        input(m.bytes);
        break;
      case 'stop':
        // The board's own interrupt; `stopped` answers once nothing runs.
        newEpoch(m.seq);
        input(Uint8Array.of(3));
        if (x.mr_busy() === 0) post({ type: 'stopped', seq: m.seq });
        else stopSeq = m.seq;
        break;
      case 'run':
      case 'install':
      case 'reset':
        newEpoch(m.seq);
        queued = { kind: m.type, seq: m.seq, name: m.name, src: m.src };
        if (m.type === 'reset') input(Uint8Array.of(3));
        else interruptIfBusy();
        if (x.mr_busy() === 0) startQueued();
        break;
      case 'pin':
        x.mr_pin_input(m.pin, m.level ? 1 : 0);
        break;
      case 'clock':
        x.mr_set_clock(m.virtual ? 1 : 0);
        break;
      case 'ack':
        if (m.epoch === epoch) unacked = Math.max(0, unacked - m.n);
        break;
      case 'frame': {
        const n = x.mr_pins(pinsPtr);
        const bytes = new Uint8Array(x.memory.buffer, pinsPtr, n * RECORD).slice();
        post({ type: 'pins', bytes }, [bytes.buffer]);
        return;
      }
      case 'stats':
        post({
          type: 'stats',
          ...stats,
          unacked,
          held: heldBytes,
          heapPeak: x.mr_rust_heap_peak(),
          heapUsed: x.mr_rust_heap_used(),
        });
        return;
      case 'trap':
        // A deliberate wasm trap (a store past the end of the memory),
        // for the crash path.
        x.mr_pins(x.memory.buffer.byteLength);
        return;
      default:
        return;
    }
    kick();
  } catch (err) {
    die(err && err.message ? err.message : err);
  }
};
