// The page's side of the board (ADR 0017 D5): it owns the Worker that runs
// the board (worker.js), the flash mirror, the Stop handshake, queued
// Run/Install/Reset and the power cycle. No DOM: main.js wires it to the
// terminal and the panel, and `just test-wasm` drives it under node
// (tools/wasm-worker-check.mjs).
//
// * Stop: the page discards unrendered output and posts {stop, seq}; the
//   Worker sends Ctrl-C (the board's own interrupt) and answers
//   {stopped, seq} once nothing runs. Without that answer within 1 s the
//   board is power-cycled: the Worker terminated, a new one given the
//   compiled module and the mirrored flash, autorun off (a safe boot).
//   Stop also cancels a Run or Install that has not started: nothing runs
//   after a Stop, not even after its power cycle.
// * Run, Install, Reset: one message each; the Worker stops what runs,
//   then starts it and answers {started, seq}. Not started within 1 s:
//   power cycle, then the same request again (once). The outcome of the
//   program a Run interrupted is not shown (it is not the one asked for).
// * A trap in the Worker (a Rust panic is `unreachable`): power cycle,
//   with the panic's message; the output the board wrote before it stays.
//   A power cycle that sends nothing again tells the page that what ran
//   ended with no outcome (`ended`), and `ready` after it carries the
//   notice, so the page can keep saying why the board restarted.
// * The watchdog compares performance.now() deltas; a main thread that was
//   blocked (a dialog) moves the deadlines on by the gap, so an answer
//   that waited behind the block is not taken for a missing one.
// * Flash: the Worker forwards the sectors the board wrote; the mirror
//   (an erased 1 MiB that the first boot fills with the prelude) is what
//   a power cycle boots from, so an installed program survives it.

export const FLASH_SIZE = 1024 * 1024;
export const TIMEOUT_MS = 1000;
/** A board that ran this long after `ready` is up: its crash counts anew. */
export const STABLE_MS = 5000;
/** A watchdog gap longer than this means the main thread was blocked. */
const JANK_MS = 300;

const NOTICE_STOP =
  'the board did not stop within 1 s (compile-time code cannot be interrupted here); it was restarted (safe boot)';
const NOTICE_CRASH = 'the board crashed and was restarted (safe boot)';

export class BoardLink {
  /**
   * @param {object} o
   * @param {WebAssembly.Module} o.module the compiled wasm (compiled once)
   * @param {() => object} o.makeWorker a new Worker (postMessage, terminate, onmessage, onerror)
   * @param {object} o.on callbacks: output(bytes, ack), discard(), note(text, kind),
   *   dropped(), pins(bytes), outcome({exit, outcome}), ended(why), paused(us),
   *   ready(notice), reset(), failed(text). `dropped`: output the board
   *   wrote before a Stop or a Run arrived and was thrown away. `ended`: a power cycle that
   *   sends nothing again ended what ran without an outcome ('crash' or
   *   'stop'). `ready`: `notice` is the power cycle's notice when the
   *   board came back from one, else null.
   * @param {boolean} [o.virtual] fast-forward (virtual time)
   * @param {(f: () => void, ms: number) => any} [o.setInterval]
   */
  constructor(o) {
    this.module = o.module;
    this.makeWorker = o.makeWorker;
    this.on = o.on || {};
    this.virtual = !!o.virtual;
    this.seq = 0;
    this.epoch = 0;
    this.worker = null;
    this.booted = false;
    this.mirror = null;
    this.pendingStop = null; // {seq, t}
    this.pendingOp = null; // {seq, t, kind, name, src, retried}
    this.resend = null; // a request to repeat once the new board is ready
    this.panicText = '';
    this.frameWanted = false;
    this.statsWaiters = [];
    this.watchdog = null;
    this.halted = false;
    this.cycles = 0;
    this.readyAt = null;
    this.lastCheck = null;
    this.cycleNotice = null; // the last power cycle's notice, until `ready`
  }

  emit(name, ...args) {
    const f = this.on[name];
    if (f) f(...args);
  }

  /** Powers the board up: a new Worker, booted from the mirror (or a fresh flash). */
  start(autorun = true) {
    this.booted = false;
    this.panicText = '';
    this.frameWanted = false;
    const w = this.makeWorker();
    this.worker = w;
    w.onmessage = (e) => {
      if (this.worker === w) this.message(e.data);
    };
    w.onerror = (e) => {
      if (this.worker !== w) return;
      if (e && e.preventDefault) e.preventDefault();
      this.crashed(e && e.message ? e.message : String(e));
    };
    const flash = this.mirror ? this.mirror.slice().buffer : null;
    w.postMessage(
      { type: 'boot', module: this.module, flash, autorun, virtual: this.virtual },
      flash ? [flash] : [],
    );
    this.epoch = 0;
  }

  post(msg, transfer) {
    if (this.worker && !this.halted) this.worker.postMessage(msg, transfer || []);
  }

  /** Console bytes (keys, a paste). */
  input(bytes) {
    this.post({ type: 'input', bytes });
  }

  /** Stop: Ctrl-C on the board, a power cycle if it does not answer in 1 s. */
  stop() {
    const seq = this.newEpoch();
    this.post({ type: 'stop', seq });
    // A queued Run or Install is cancelled (the Worker drops it too), and
    // nothing is sent again after a power cycle.
    this.pendingOp = null;
    this.resend = null;
    this.pendingStop = { seq, t: now() };
    this.arm();
    return seq;
  }

  run(name, src) {
    return this.request('run', name, src);
  }

  install(name, src) {
    return this.request('install', name, src);
  }

  /** Reset: `:reset` (the runtime rebuilt, autorun on). */
  reset() {
    return this.request('reset');
  }

  request(kind, name = '', src = '', retried = false) {
    const seq = this.newEpoch();
    this.post({ type: kind, seq, name, src });
    this.pendingOp = { seq, t: now(), kind, name, src, retried };
    this.arm();
    return seq;
  }

  /** A panel input: the pin's level now. */
  pin(pin, level) {
    this.post({ type: 'pin', pin, level: !!level });
  }

  /** Fast-forward (virtual time) on or off. */
  setVirtual(v) {
    this.virtual = !!v;
    this.post({ type: 'clock', virtual: this.virtual });
  }

  /** Asks for a panel snapshot (one at a time). */
  requestFrame() {
    if (this.frameWanted || !this.booted) return;
    this.frameWanted = true;
    this.post({ type: 'frame' });
  }

  /** The Worker's counters (tests). */
  stats() {
    return new Promise((resolve) => {
      this.statsWaiters.push(resolve);
      this.post({ type: 'stats' });
    });
  }

  /** A deliberate wasm trap (tests and the by-hand check). */
  trap() {
    this.post({ type: 'trap' });
  }

  /** A new epoch: what is not rendered yet is thrown away. */
  newEpoch() {
    this.seq += 1;
    this.epoch = this.seq;
    this.emit('discard');
    return this.seq;
  }

  message(m) {
    switch (m.type) {
      case 'ready':
        this.booted = true;
        this.readyAt = now();
        this.emit('ready', this.cycleNotice);
        this.cycleNotice = null;
        if (this.resend) {
          const r = this.resend;
          this.resend = null;
          this.request(r.kind, r.name, r.src, true);
        }
        break;
      case 'out': {
        if (m.epoch !== this.epoch) {
          // Discarded by a stop: the page may need to end a half-drawn line.
          this.emit('dropped');
          return;
        }
        const n = m.bytes.length;
        const epoch = m.epoch;
        this.emit('output', m.bytes, () => this.post({ type: 'ack', epoch, n }));
        break;
      }
      case 'flash':
        this.applyFlash(m.bytes);
        break;
      case 'outcome':
        // While a Run, Install or Reset waits to start, an outcome is the
        // interrupted program's: not the one the page now shows as running.
        if (!this.pendingOp) this.emit('outcome', { exit: m.exit, outcome: m.outcome });
        break;
      case 'note':
        this.emit('note', m.text, 'note');
        break;
      case 'stopped':
        if (this.pendingStop && this.pendingStop.seq === m.seq) this.pendingStop = null;
        break;
      case 'started':
        if (this.pendingOp && this.pendingOp.seq === m.seq) {
          const op = this.pendingOp;
          this.pendingOp = null;
          this.emit('note', op.kind === 'reset' ? '── reset ──' : `── ${op.kind} ${op.name} ──`, op.kind);
        }
        break;
      case 'reset':
        this.emit('reset');
        break;
      case 'paused':
        this.emit('paused', m.us);
        break;
      case 'pins':
        this.frameWanted = false;
        this.emit('pins', m.bytes);
        break;
      case 'stats': {
        const w = this.statsWaiters.shift();
        if (w) w(m);
        break;
      }
      case 'panic':
        this.panicText += m.text;
        break;
      case 'crash':
        this.crashed(m.message);
        break;
      default:
        break;
    }
  }

  applyFlash(bytes) {
    if (!this.mirror) this.mirror = new Uint8Array(FLASH_SIZE).fill(0xff);
    const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let i = 0;
    while (i + 8 <= bytes.length) {
      const off = v.getUint32(i, true);
      const len = v.getUint32(i + 4, true);
      if (off + len > FLASH_SIZE || i + 8 + len > bytes.length) break;
      this.mirror.set(bytes.subarray(i + 8, i + 8 + len), off);
      i += 8 + len;
    }
  }

  crashed(message) {
    const panic = this.panicText.trim();
    if (!this.booted) {
      // It never came up (a broken build, an ABI mismatch): no restart loop.
      this.halt(`the board could not start: ${panic || message}`);
      return;
    }
    const detail = panic ? `${NOTICE_CRASH}: ${panic}` : `${NOTICE_CRASH} (${message})`;
    // Crashes count until a board has stayed up for STABLE_MS: one that
    // keeps crashing right after it came up is given up, not restarted
    // for ever.
    if (this.readyAt === null || now() - this.readyAt < STABLE_MS) this.cycles += 1;
    else this.cycles = 1;
    if (this.cycles > 3) {
      this.halt('the board keeps crashing at start-up; reload the page');
      return;
    }
    // The output the board wrote before the trap is kept (not discarded).
    this.powerCycle(detail, false, null, false, 'crash');
  }

  halt(text) {
    this.halted = true;
    if (this.worker) this.worker.terminate();
    this.worker = null;
    this.disarm();
    this.emit('failed', text);
  }

  /**
   * terminate(), a new Worker from the compiled module, boot from the
   * mirror. `discard`: throw away output not rendered yet (a Stop's cycle;
   * not a crash's, whose last output explains it). `why`: 'crash', 'stop'
   * (both emitted as `ended`, unless a request is sent again) or 'reset'.
   */
  powerCycle(notice, autorun, resend, discard = true, why = 'stop') {
    if (this.worker) this.worker.terminate();
    this.worker = null;
    this.pendingStop = null;
    this.pendingOp = null;
    this.resend = resend;
    if (discard) this.emit('discard');
    this.emit('note', notice, 'power');
    // What ran ended with no outcome (a request sent again runs anew).
    if (!resend && why !== 'reset') this.emit('ended', why);
    this.cycleNotice = notice;
    this.emit('reset');
    this.start(autorun);
  }

  /** The 1 s watchdog of D5 (by performance.now() deltas). */
  arm() {
    if (this.watchdog !== null) return;
    this.lastCheck = now();
    this.watchdog = setInterval(() => this.check(), 100);
    if (this.watchdog && this.watchdog.unref) this.watchdog.unref();
  }

  disarm() {
    if (this.watchdog !== null) clearInterval(this.watchdog);
    this.watchdog = null;
  }

  check() {
    const t = now();
    const gap = t - (this.lastCheck ?? t);
    this.lastCheck = t;
    if (gap > JANK_MS) {
      // The page itself was blocked: an answer may be waiting behind the
      // block, so the deadlines move on by the gap (D5: a janked main
      // thread cannot cause a power cycle).
      if (this.pendingStop) this.pendingStop.t += gap;
      if (this.pendingOp) this.pendingOp.t += gap;
      return;
    }
    if (this.pendingStop && t - this.pendingStop.t >= TIMEOUT_MS) {
      // Stop cancelled any pending Run: nothing is sent again.
      this.powerCycle(NOTICE_STOP, false, null);
    } else if (this.pendingOp && t - this.pendingOp.t >= TIMEOUT_MS) {
      const op = this.pendingOp;
      if (op.kind === 'reset') {
        // Asked for a reset: a power cycle with autorun is one.
        this.powerCycle('the board did not reset within 1 s and was power-cycled', true, null, true, 'reset');
      } else {
        this.powerCycle(NOTICE_STOP, false, op.retried ? null : op);
      }
    }
    if (!this.pendingStop && !this.pendingOp && !this.resend) this.disarm();
  }
}

function now() {
  return performance.now();
}
