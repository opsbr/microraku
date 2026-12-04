#!/usr/bin/env node
// The Worker checks of ADR 0017 D9: the page's own web/worker.js (the
// scheduler, backpressure, the Stop handshake, queued Run) and
// web/control.js (the power cycle and the flash mirror) under node's
// worker_threads, through a small shim (tools/wasm-worker-shim.mjs). This
// script plays the page: it renders nothing, but acknowledges output as a
// terminal would, asks for panel frames and presses the buttons.
//
//   node tools/wasm-worker-check.mjs [NAME...]
//
// Prints TAP-like lines (`ok N - NAME`, `not ok N - NAME: why`) and `#`
// metrics; exits 1 when a check failed. The wasm is $MICRORAKU_WASM, else
// target/wasm/microraku.wasm (`xtask test-wasm` builds it). Real time:
// about 15 s.

import path from 'node:path';
import { Worker } from 'node:worker_threads';
import { pathToFileURL } from 'node:url';
import { performance } from 'node:perf_hooks';
import { compileModule, ROOT } from './wasm-board.mjs';

const { BoardLink } = await import(pathToFileURL(path.join(ROOT, 'web/control.js')).href);
const SHIM = new URL('./wasm-worker-shim.mjs', import.meta.url);
const SCRIPT = pathToFileURL(path.join(ROOT, 'web/worker.js')).href;
const MiB = 1 << 20;

let module;
try {
  module = await compileModule();
} catch (e) {
  console.log(`not ok 1 - load: ${e.message}`);
  process.exit(2);
}

function makeWorker() {
  const w = new Worker(SHIM, { workerData: { script: SCRIPT } });
  const a = {
    onmessage: null,
    onerror: null,
    postMessage: (m, t) => w.postMessage(m, t),
    terminate: () => w.terminate(),
  };
  w.on('message', (data) => a.onmessage && a.onmessage({ data }));
  w.on('error', (e) => a.onerror && a.onerror(e));
  return a;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The page, minus the DOM. */
class Page {
  /** @param {{perFrame?: number}} o perFrame: bytes the "terminal" renders per 16 ms frame */
  constructor(o = {}) {
    this.perFrame = o.perFrame ?? Infinity;
    this.text = '';
    this.keep = o.keep ?? 1 << 20;
    this.bytes = 0;
    this.newlines = 0;
    this.received = 0;
    this.acked = 0;
    this.maxUnacked = 0;
    this.queue = [];
    this.notes = [];
    this.outcomes = [];
    this.frames = [];
    this.readies = 0;
    this.decoder = new TextDecoder();
    this.link = new BoardLink({
      module,
      makeWorker,
      on: {
        output: (bytes, ack) => {
          this.received += bytes.length;
          this.maxUnacked = Math.max(this.maxUnacked, this.received - this.acked);
          this.queue.push({ bytes, ack });
        },
        discard: () => {
          // What was not rendered is thrown away (and never acked).
          for (const q of this.queue) this.received -= q.bytes.length;
          this.queue = [];
        },
        note: (text, kind) => {
          this.notes.push({ text, kind, t: performance.now() });
          this.text += `\n[${kind}] ${text}\n`;
        },
        outcome: (o) => this.outcomes.push(o),
        pins: (bytes) => this.frames.push(bytes),
        ready: () => {
          this.readies += 1;
        },
      },
    });
    this.render = setInterval(() => this.frame(), 16);
    this.link.start(true);
  }

  /** A terminal frame: renders (and acks) up to perFrame bytes. */
  frame() {
    let budget = this.perFrame;
    while (this.queue.length && budget >= this.queue[0].bytes.length) {
      const { bytes, ack } = this.queue.shift();
      budget -= bytes.length;
      const t = this.decoder.decode(bytes, { stream: true });
      this.bytes += bytes.length;
      for (let i = t.indexOf('\n'); i >= 0; i = t.indexOf('\n', i + 1)) this.newlines += 1;
      this.text += t;
      if (this.text.length > this.keep) this.text = this.text.slice(this.text.length - this.keep);
      this.acked += bytes.length;
      ack();
    }
  }

  powerNotes() {
    return this.notes.filter((n) => n.kind === 'power');
  }

  async waitFor(what, pred, ms = 5000) {
    const end = performance.now() + ms;
    while (!pred()) {
      if (performance.now() > end) throw new Error(`timed out waiting for ${what}; console tail: ${JSON.stringify(this.text.slice(-300))}`);
      await sleep(5);
    }
  }

  async prompt() {
    await this.waitFor('the prompt', () => this.text.endsWith('> '));
  }

  close() {
    clearInterval(this.render);
    this.link.disarm();
    if (this.link.worker) this.link.worker.terminate();
  }
}

/** GP25's duty (0..1) in a snapshot, or null when it is not an output. */
function ledDuty(bytes) {
  const o = 25 * 8;
  if (bytes.length < o + 8 || bytes[o] !== 2) return null;
  return (bytes[o + 4] | (bytes[o + 5] << 8)) / 10000;
}

const checks = [];
const check = (name, f) => checks.push({ name, f });

check('keys-during-sleep', async (p, note) => {
  // mr_step calls while a program sleeps 1 s and 100 keys arrive: one per
  // key (the input is a message, then one tick) plus the wake-up.
  await p.prompt();
  p.link.run('sleep.raku', 'sleep 1; say "woke"');
  await p.waitFor('the run', () => p.notes.length > 0);
  await sleep(100);
  const base = (await p.link.stats()).steps;
  const t0 = performance.now();
  for (let i = 0; i < 100; i++) {
    p.link.input(Uint8Array.of(0x78));
    await sleep(4);
  }
  await p.waitFor('woke', () => p.text.includes('woke\r\n'), 3000);
  const steps = (await p.link.stats()).steps - base;
  note(`mr_step calls during the sleep with 100 keys: ${steps} (bound 205), keys over ${Math.round(performance.now() - t0)} ms`);
  if (steps > 2 * 100 + 5) throw new Error(`${steps} mr_step calls`);
});

check('toggle-heap-and-duty', async (p, note) => {
  await p.prompt();
  await p.link.stats(); // a new Rust-heap peak window
  p.link.run('toggle.raku', 'use Board; my $p = Pin.new(25, :out); loop { $p.toggle }');
  await p.waitFor('the run', () => p.notes.length > 0);
  const t0 = performance.now();
  while (performance.now() - t0 < 5000) {
    p.link.requestFrame();
    await sleep(50);
  }
  const s = await p.link.stats();
  const duties = p.frames.map(ledDuty).filter((d) => d !== null).slice(1);
  duties.sort((a, b) => a - b);
  const med = duties[Math.floor(duties.length / 2)];
  note(
    `toggle loop for 5 s: Rust heap peak ${s.heapPeak} B (bound 262144); GP25 duty over ${duties.length} frames: ` +
      `median ${(med * 100).toFixed(1)} %, ${(duties[0] * 100).toFixed(1)}-${(duties[duties.length - 1] * 100).toFixed(1)} %; ${s.steps} steps`,
  );
  if (!(s.heapPeak < 256 * 1024)) throw new Error(`Rust heap peak ${s.heapPeak} B`);
  if (duties.length < 20) throw new Error(`only ${duties.length} frames showed GP25 as an output`);
  if (!(med >= 0.4 && med <= 0.6)) throw new Error(`median duty ${med}`);
  const t1 = performance.now();
  p.link.stop();
  await p.waitFor('Interrupted', () => p.text.includes('Interrupted'), 2000);
  await p.waitFor('the outcome', () => p.outcomes.length > 0, 2000);
  await p.waitFor('stopped', () => p.link.pendingStop === null, 2000);
  note(`Stop of the toggle loop answered in ${Math.round(performance.now() - t1)} ms`);
  const o = p.outcomes.at(-1);
  if (o.exit !== 130 || o.outcome !== 3) throw new Error(`outcome ${JSON.stringify(o)}`);
  if (p.powerNotes().length) throw new Error('power-cycled');
});

check('flood-backpressure', async (p, note) => {
  // A terminal that renders 128 KiB per 16 ms frame (8 MB/s): the board
  // waits for it, and never more than 1 MiB is unacknowledged.
  p.perFrame = 128 * 1024;
  await p.prompt();
  const t0 = performance.now();
  p.link.run('flood.raku', 'for ^1_000_000 { say "line $_" }');
  await p.waitFor('the end of the flood', () => p.outcomes.length > 0 && p.queue.length === 0, 60000);
  await p.waitFor('the prompt', () => p.text.endsWith('> '), 2000);
  const s = await p.link.stats();
  const secs = (performance.now() - t0) / 1000;
  note(
    `say flood: ${p.bytes} B, ${p.newlines} lines in ${secs.toFixed(1)} s; unacknowledged at most ${p.maxUnacked} B ` +
      `(the Worker's count ${s.maxUnacked} B, held in the Worker at most ${s.maxHeld} B); Rust heap peak ${s.heapPeak} B`,
  );
  if (p.maxUnacked > MiB || s.maxUnacked > MiB) throw new Error(`${Math.max(p.maxUnacked, s.maxUnacked)} B unacknowledged`);
  if (p.newlines < 1_000_000 || !p.text.includes('line 999999\r\n')) throw new Error(`${p.newlines} lines arrived`);
  if (p.outcomes.at(-1).exit !== 0) throw new Error(`exit ${p.outcomes.at(-1).exit}`);
});

check('stop-when-idle', async (p, note) => {
  await p.prompt();
  const t0 = performance.now();
  p.link.stop();
  await p.waitFor('stopped', () => p.link.pendingStop === null, 500);
  note(`Stop at the prompt answered in ${(performance.now() - t0).toFixed(1)} ms`);
  if (p.powerNotes().length) throw new Error('power-cycled');
});

check('run-while-running', async (p, note) => {
  await p.prompt();
  p.link.run('busy.raku', 'loop { }');
  await p.waitFor('the first run', () => p.notes.length === 1);
  await sleep(300);
  const t0 = performance.now();
  p.link.run('second.raku', 'say "second"');
  await p.waitFor('second', () => p.text.includes('second\r\n'), 2000);
  await p.waitFor('the outcome', () => p.outcomes.length >= 2, 2000);
  note(`Run during a running job: the second program printed after ${Math.round(performance.now() - t0)} ms`);
  if (!p.text.includes('Interrupted')) throw new Error('no Interrupted');
  if (!p.notes.some((n) => n.text === '── run second.raku ──')) throw new Error('no separator');
  if (p.outcomes[0].exit !== 130 || p.outcomes[1].exit !== 0) throw new Error(`outcomes ${JSON.stringify(p.outcomes)}`);
  if (p.powerNotes().length) throw new Error('power-cycled');
});

check('compile-time-loop-power-cycle', async (p, note) => {
  // Compile-time code runs inside one mr_run: the Worker cannot hear the
  // Stop, so the page power-cycles after 1 s (D3, D5).
  await p.prompt();
  p.link.run('begin.raku', 'BEGIN { loop { } }');
  await p.waitFor('the run', () => p.notes.length === 1);
  await sleep(200);
  const t0 = performance.now();
  p.link.stop();
  await p.waitFor('the power cycle', () => p.powerNotes().length > 0, 4000);
  const dt = p.powerNotes()[0].t - t0;
  await p.waitFor('the new board', () => p.readies >= 2, 3000);
  await p.waitFor('the prompt', () => p.text.endsWith('> '), 3000);
  note(`Stop of BEGIN { loop { } }: power cycle after ${Math.round(dt)} ms: ${JSON.stringify(p.powerNotes()[0].text)}`);
  if (dt < 950 || dt > 2500) throw new Error(`power cycle after ${dt} ms`);
});

check('install-survives-a-crash', async (p, note) => {
  await p.prompt();
  p.link.install('hello.raku', 'say "hello from flash"');
  await p.waitFor('the install', () => p.text.includes('installed hello.raku'), 3000);
  await sleep(200);
  if (!p.link.mirror) throw new Error('no flash mirror');
  p.link.trap();
  await p.waitFor('the crash notice', () => p.powerNotes().length > 0, 3000);
  await p.waitFor('the new board', () => p.readies >= 2, 3000);
  await p.waitFor('the prompt', () => p.text.endsWith('> '), 3000);
  const crash = p.powerNotes()[0].text;
  await sleep(300);
  const after = p.text.slice(p.text.lastIndexOf('[power]'));
  if (after.includes('hello from flash')) throw new Error('autorun after a crash (safe boot expected)');
  p.link.input(new TextEncoder().encode(':run\r'));
  await p.waitFor(':run', () => p.text.slice(p.text.lastIndexOf('[power]')).includes('hello from flash'), 3000);
  const mark = p.text.length;
  p.link.reset();
  await p.waitFor('autorun after Reset', () => p.text.slice(mark).includes('hello from flash'), 4000);
  note(`crash: ${JSON.stringify(crash)}; the installed program ran by :run after the safe boot and by autorun after Reset`);
  if (!crash.startsWith('the board crashed and was restarted (safe boot)')) throw new Error(`notice ${crash}`);
  if (p.powerNotes().length !== 1) throw new Error('Reset power-cycled');
});

const only = process.argv.slice(2);
let n = 0;
let failed = 0;
const tAll = performance.now();
for (const c of checks) {
  if (only.length && !only.includes(c.name)) continue;
  n += 1;
  const p = new Page();
  const notes = [];
  try {
    await c.f(p, (s) => notes.push(s));
    console.log(`ok ${n} - ${c.name}`);
  } catch (e) {
    failed += 1;
    console.log(`not ok ${n} - ${c.name}: ${e.message}`);
  } finally {
    p.close();
  }
  for (const s of notes) console.log(`# ${s}`);
}
console.log(`# worker checks: ${n - failed} of ${n} ok in ${((performance.now() - tAll) / 1000).toFixed(1)} s`);
process.exit(failed ? 1 : 0);
