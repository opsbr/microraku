// The board's loop (ADR 0017 D3): one instance of the wasm module (the
// board runtime with hal-fake, ports/wasm), stepped by one scheduler.
//
// The VM never blocks: `mr_step(8)` runs at most 8 ms of slices (and
// about 256 KiB of output) and returns; the scheduler comes back through
// a MessageChannel at once when there is more to do, at the board's
// wake-up time (a timer that only posts to the channel, so timers never
// nest and are not clamped), or when a message from the page arrives.
// Every path goes through kick(), so there is never more than one pending
// tick. Every few channel ticks in a row, one goes through a zero timer
// instead, so the page's messages always get their turn even where
// posted messages are not interleaved fairly (node hands a port a whole
// batch of them at once).
//
// Output has backpressure: the board's console bytes are posted in
// messages of at most 64 KiB, and the board is not stepped while more
// than 1 MiB of posted output is unacknowledged by the page (which acks
// what it has rendered), so a `say` flood runs at the terminal's speed.
//
// Messages (page -> Worker): boot, input, stop, run, install, reset, pin,
// clock, ack, frame, stats (tests), trap (tests: a deliberate panic).
// Messages (Worker -> page): ready, out, panic, crash, flash, outcome,
// stopped, started, reset, paused, pins, note, stats.
//
// Plain JavaScript, no imports: it also runs under node's worker_threads
// for `just test-wasm` (tools/wasm-worker-check.mjs and its shim).

const ABI = 3;
const STEP_MS = 8;
const MAX_UNACKED = 1 << 20;
const MAX_MESSAGE = 64 << 10;
// Input goes to the board in pieces of this size (its queue takes 64 KiB).
const INPUT_PIECE = 64 << 10;
const MORE = 0;
const RESET = 2;
const PINS = 30;
const RECORD = 8;
const SECTOR = 4096;
const FLASH_LOG_CAP = 16 * (8 + SECTOR);
// Channel ticks in a row before one goes through a zero timer.
const FAIR_TICKS = 8;
// setTimeout's longest delay (a signed 32-bit count of milliseconds).
const MAX_TIMEOUT_MS = 2 ** 31 - 1;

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
// The board's last "out of Rust heap" (fd 3) in the current call: it
// explains a trap that follows it (std's alloc-error abort skips the
// panic hook); a refusal that was handled is forgotten at the next call.
let refusal = null;
const stats = { steps: 0, maxUnacked: 0, maxHeld: 0, posted: 0, timerTicks: 0 };

let timer = null;
let tickQueued = false;
let ticksInARow = 0;
const channel = new MessageChannel();
channel.port1.onmessage = tick;

function tick() {
  tickQueued = false;
  loop();
}

function kick() {
  if (timer !== null) {
    clearTimeout(timer);
    timer = null;
  }
  if (tickQueued || dead) return;
  tickQueued = true;
  ticksInARow += 1;
  if (ticksInARow > FAIR_TICKS) {
    // A turn of the event loop for the page's messages.
    ticksInARow = 0;
    stats.timerTicks++;
    setTimeout(tick, 0);
  } else {
    channel.port2.postMessage(0);
  }
}

function post(msg, transfer) {
  self.postMessage(msg, transfer || []);
}

function note(text) {
  post({ type: 'note', text });
}

function die(message) {
  dead = true;
  if (timer !== null) clearTimeout(timer);
  // What the board wrote before the trap still goes out.
  flushHeld(true);
  post({ type: 'crash', message: refusal || String(message) });
}

/**
 * Copies `bytes` into a buffer from `mr_alloc` and returns f(ptr, len), or
 * `refused(len)` when the board's Rust heap has no room for the copy.
 */
function withBytes(bytes, f, refused) {
  const len = bytes.length;
  const ptr = x.mr_alloc(len);
  if (ptr === 0) return refused(len);
  new Uint8Array(x.memory.buffer, ptr, len).set(bytes);
  try {
    return f(ptr, len);
  } finally {
    x.mr_free(ptr, len);
  }
}

/** Console bytes, in pieces; what the board's input queue cannot take is dropped (and said). */
function input(bytes) {
  let dropped = 0;
  for (let i = 0; i < bytes.length; i += INPUT_PIECE) {
    const piece = bytes.subarray(i, i + INPUT_PIECE);
    const took = dropped
      ? 0
      : withBytes(piece, (p, n) => x.mr_input(p, n), () => 0);
    if (took < piece.length) dropped += piece.length - Math.max(0, took);
  }
  if (dropped) note(`the console dropped ${dropped} bytes of input (the board queues at most ${INPUT_PIECE})`);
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
        if (fd === 3) {
          refusal = new TextDecoder().decode(bytes);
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
  // Static buffers in the module: not on the board's Rust heap.
  pinsPtr = x.mr_buffer(0);
  flashPtr = x.mr_buffer(1);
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
  x.mr_set_clock(m.virtual ? 2 : 0);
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
  withBytes(
    bytes,
    (p, n) => f(p, n),
    (n) => {
      // The board could not even hold the text: say so, as a program
      // that did not start (the board stays as it was).
      note(`${q.name} is ${n} bytes: the board has no room for it (${refusal || 'out of Rust heap'})`);
      post({ type: 'outcome', exit: 1, outcome: 1 });
    },
  );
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
  refusal = null;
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
    // Idle: a run that afterStep started has made the board busy again
    // (mr_wake_in_us is then 0).
    ticksInARow = 0;
    const w = x.mr_wake_in_us();
    if (w < 0) return; // only input wakes it
    if (w < 1000) return kick(); // below timer resolution: poll
    // Too early is fine (the board sleeps again); setTimeout cannot wait
    // longer than 2^31 - 1 ms.
    timer = setTimeout(kick, Math.min(w / 1000, MAX_TIMEOUT_MS));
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
  refusal = null;
  ticksInARow = 0;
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
        // A Run or Install still queued is cancelled: Stop was the last word.
        newEpoch(m.seq);
        queued = null;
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
        x.mr_set_clock(m.virtual ? 2 : 0);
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
        // A deliberate panic (the crash path: the hook's message, then the
        // trap).
        x.mr_panic();
        return;
      default:
        return;
    }
    kick();
  } catch (err) {
    die(err && err.message ? err.message : err);
  }
};
