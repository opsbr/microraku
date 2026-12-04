#!/usr/bin/env node
// Checks of the page's terminal (web/term.js, ADR 0017 D6) under node,
// against the DOM stub (tools/wasm-dom-stub.mjs): a `say` flood keeps its
// 5,000 lines in chunks of 64 (not an element per line), every line
// right, empty lines and notes across chunks; output thrown away by a
// Stop ends a half-drawn line; a line without a newline
// wraps instead of growing without bound, a frame renders at most
// 128 KiB and acknowledges only what it rendered (the Worker's
// backpressure), and the control keys the board's line editor knows reach
// it, by key or by the key's position (non-Latin layouts), with a soft
// keyboard's Backspace through `beforeinput`. Layout, focus and screen
// readers are a browser's (checked by hand, step 7).
//
//   node tools/wasm-term-check.mjs
//
// Prints `ok N - NAME` / `not ok N - NAME: why` and `#` notes; exits 1 when
// a check failed.

import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { performance } from 'node:perf_hooks';
import { ROOT } from './wasm-board.mjs';

import { El, runFrames, dropFrames, framesPending } from './wasm-dom-stub.mjs';

const { Terminal } = await import(pathToFileURL(path.join(ROOT, 'web/term.js')).href);
const enc = new TextEncoder();

function make() {
  const sent = [];
  const root = new El('div');
  const t = new Terminal(root, { onInput: (b) => sent.push(new TextDecoder().decode(b)) });
  return { t, sent, ta: t.input };
}

/** The screen as lines (completed ones, then the current line). */
function screenLines(t) {
  const out = [];
  for (const c of t.screen.children) {
    if (c === t.curEl) continue;
    const s = c.textContent;
    if (c.className === 'chunk') out.push(...s.slice(0, -1).split('\n'));
    else out.push(s);
  }
  out.push(t.cur.join(''));
  return out;
}

/** Writes `s` and renders every frame it takes. */
function show(t, s) {
  t.write(enc.encode(s), () => {});
  while (framesPending()) runFrames();
}

const checks = [];
const check = (name, f) => checks.push({ name, f });

check('say-flood-dom', (note) => {
  // The browser run of D9: a 1 M-line `say` flood made a <div> per line
  // (thousands a frame; Chromium's main thread ~100 % busy, 10 frames a
  // second). Now 64 lines share a chunk: the scrollback's 5,000 lines are
  // about 80 elements, the right lines, none lost between chunks.
  const { t } = make();
  let k = 0;
  let acked = 0;
  const times = [];
  for (let f = 0; f < 100; f++) {
    let s = '';
    while (s.length < 128 * 1024 - 20) s += `line ${k++}\r\n`;
    const b = enc.encode(s);
    t.write(b, () => (acked += b.length));
    const a = performance.now();
    runFrames();
    times.push(performance.now() - a);
  }
  while (framesPending()) runFrames();
  times.sort((a, b) => a - b);
  const kids = t.screen.children.length;
  const nodes = [...t.screen.all()].length + 1;
  const lines = screenLines(t);
  note(
    `${k} lines in 128 KiB writes: ${t.count} lines kept in ${kids - 1} chunks (${nodes} elements in the screen); a frame takes ${times[50].toFixed(1)} ms (median), ${times[99].toFixed(1)} ms (slowest) here`,
  );
  if (t.count !== 5000) throw new Error(`${t.count} lines kept`);
  if (kids > 5000 / 64 + 3) throw new Error(`${kids} children for 5,000 lines`);
  if (lines.length !== 5001) throw new Error(`${lines.length} lines on the screen`);
  for (let i = 0; i < 5000; i++) {
    const want = `line ${k - 5000 + i}`;
    if (lines[i] !== want) throw new Error(`line ${i} is ${JSON.stringify(lines[i])}, not ${JSON.stringify(want)}`);
  }
  if (acked === 0) throw new Error('nothing acknowledged');
});

check('chunks-keep-empty-lines-and-notes', (note) => {
  const { t } = make();
  show(t, 'a\r\n\r\nb\r\n');
  t.note('── run x ──', 'run');
  show(t, '\r\nc\r\n');
  for (let i = 0; i < 70; i++) show(t, i % 2 ? `n${i}\r\n` : '\r\n');
  const lines = screenLines(t);
  const want = ['a', '', 'b', '── run x ──', 'c'];
  for (let i = 0; i < 70; i++) want.push(i % 2 ? `n${i}` : '');
  want.push('');
  if (JSON.stringify(lines) !== JSON.stringify(want)) throw new Error(`screen ${JSON.stringify(lines.slice(0, 12))}`);
  note('empty lines, a note between chunks and a chunk boundary (64 lines) render as written');
});

check('discarded-output-breaks-the-line', (note) => {
  // The browser run of D9: Stop during a flood drew `^Cne 536808`: the
  // page threw away the `\n` after `line 536808\r`, so the board's echo
  // `^C\r\n` started at column 0 of the half-drawn line.
  const { t } = make();
  show(t, 'line 536807\r\nline 536808\r');
  t.write(enc.encode('\nline 536809\r\n'), () => {});
  t.discard(); // a Stop: the queued rest is thrown away
  show(t, '^C\r\nInterrupted\r\n');
  let lines = screenLines(t);
  const want = ['line 536807', 'line 536808', '^C', 'Interrupted', ''];
  if (JSON.stringify(lines) !== JSON.stringify(want)) throw new Error(`after a discard: ${JSON.stringify(lines)}`);
  // Output dropped before it reached the terminal (an old epoch's) too.
  show(t, 'line 9\r');
  t.lost();
  show(t, '^C\r\n');
  lines = screenLines(t);
  if (lines.at(-3) !== 'line 9' || lines.at(-2) !== '^C') throw new Error(`after lost(): ${JSON.stringify(lines.slice(-3))}`);
  // Nothing thrown away (a Stop at the prompt): the echo stays on the
  // prompt's line, as on a board.
  show(t, '> ');
  t.discard();
  show(t, '^C\r\n> ');
  lines = screenLines(t);
  if (lines.at(-2) !== '> ^C' || lines.at(-1) !== '> ') throw new Error(`at the prompt: ${JSON.stringify(lines.slice(-2))}`);
  note('a discard that threw output away, or lost(), ends a half-drawn line; a Stop at the prompt keeps `> ^C`');
});

check('long-line-wraps', (note) => {
  const { t } = make();
  const chunk = enc.encode('x'.repeat(64 * 1024));
  let worst = 0;
  for (let f = 0; f < 80; f++) {
    t.write(chunk, () => {});
    t.write(chunk, () => {});
    const a = performance.now();
    runFrames();
    worst = Math.max(worst, performance.now() - a);
  }
  while (framesPending()) runFrames(); // what the time budget left
  note(`10 MiB of one line: the current line holds ${t.cur.length} columns, ${t.count} lines on the screen, the slowest frame ${worst.toFixed(1)} ms`);
  if (t.cur.length > 4096) throw new Error(`the line grew to ${t.cur.length}`);
  // 10 MiB / 4,096 columns: about 2,560 wrapped lines (the scrollback keeps 5,000).
  if (t.count < 2500 || t.count > 5000) throw new Error(`${t.count} lines kept`);
});

check('frame-renders-at-most-128-KiB', (note) => {
  const { t } = make();
  let acked = 0;
  const piece = enc.encode('y\n'.repeat(32 * 1024)); // 64 KiB
  for (let i = 0; i < 16; i++) t.write(piece, () => (acked += piece.length));
  const per = [];
  while (framesPending()) {
    runFrames();
    per.push(acked - per.reduce((a, b) => a + b, 0));
  }
  note(`1 MiB queued: acknowledged per frame ${per.join(', ')} B`);
  if (per.some((n) => n > 128 * 1024)) throw new Error('a frame rendered more than 128 KiB');
  if (acked !== 16 * piece.length) throw new Error(`${acked} B acknowledged`);
});

check('control-keys', (note) => {
  const { sent, ta } = make();
  const key = (o) => {
    let prevented = false;
    ta.fire('keydown', { ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, code: '', ...o, preventDefault: () => (prevented = true) });
    return prevented;
  };
  const cases = [
    [{ key: 'c', code: 'KeyC', ctrlKey: true }, '\x03'],
    [{ key: 'd', code: 'KeyD', ctrlKey: true }, '\x04'],
    [{ key: 'u', code: 'KeyU', ctrlKey: true }, '\x15'],
    [{ key: 'с', code: 'KeyC', ctrlKey: true }, '\x03'], // Cyrillic es
    [{ key: 'г', code: 'KeyU', ctrlKey: true }, '\x15'],
    [{ key: 'Enter' }, '\r'],
    [{ key: 'Backspace' }, '\x7f'],
    [{ key: 'ArrowUp' }, '\x1b[A'],
  ];
  for (const [o, want] of cases) {
    sent.length = 0;
    const prevented = key(o);
    if (sent.join('') !== want || !prevented) throw new Error(`${JSON.stringify(o)} sent ${JSON.stringify(sent)}`);
  }
  // A soft keyboard's Backspace on the empty textarea.
  sent.length = 0;
  let prevented = false;
  ta.fire('beforeinput', { inputType: 'deleteContentBackward', isComposing: false, preventDefault: () => (prevented = true) });
  if (sent.join('') !== '\x7f' || !prevented) throw new Error(`beforeinput sent ${JSON.stringify(sent)}`);
  note(`Ctrl-C/D/U by key and by position (Cyrillic), Enter, Backspace, arrows, and beforeinput's Backspace`);
});

let n = 0;
let failed = 0;
for (const c of checks) {
  n += 1;
  const notes = [];
  try {
    c.f((s) => notes.push(s));
    console.log(`ok ${n} - ${c.name}`);
  } catch (e) {
    failed += 1;
    console.log(`not ok ${n} - ${c.name}: ${e.message}`);
  }
  dropFrames();
  for (const s of notes) console.log(`# ${s}`);
}
console.log(`# terminal checks: ${n - failed} of ${n} ok`);
process.exit(failed ? 1 : 0);
