#!/usr/bin/env node
// Checks of the page's terminal (web/term.js, ADR 0017 D6) under node,
// against a DOM stub just large enough for it: a line without a newline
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

class El {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.attrs = {};
    this.text = '';
    this.listeners = {};
    this.classList = { add() {}, remove() {}, toggle() {} };
    this.scrollTop = 0;
    this.scrollHeight = 0;
    this.clientHeight = 0;
    this.value = '';
  }
  setAttribute(k, v) {
    this.attrs[k] = v;
  }
  append(...c) {
    for (const x of c) this.children.push(...(x && x.frag ? x.children : [x]));
  }
  replaceChildren(...c) {
    this.children = [];
    this.append(...c);
  }
  insertBefore(n, ref) {
    const kids = n && n.frag ? n.children : [n];
    const i = this.children.indexOf(ref);
    this.children.splice(i < 0 ? this.children.length : i, 0, ...kids);
  }
  get firstChild() {
    return this.children[0] && { remove: () => this.children.shift() };
  }
  get childNodes() {
    return this.children;
  }
  set textContent(t) {
    this.text = String(t);
    this.children = [];
  }
  get textContent() {
    return this.text;
  }
  addEventListener(k, f) {
    this.listeners[k] = f;
  }
  contains() {
    return false;
  }
  focus() {}
}

globalThis.document = {
  createElement: (t) => new El(t),
  createTextNode: (t) => ({ text: t }),
  createDocumentFragment: () => Object.assign(new El('#frag'), { frag: true }),
  getSelection: () => null,
};
let rafs = [];
globalThis.requestAnimationFrame = (f) => rafs.push(f);
const runFrames = () => {
  const fs = rafs;
  rafs = [];
  for (const f of fs) f();
  return fs.length;
};

const { Terminal } = await import(pathToFileURL(path.join(ROOT, 'web/term.js')).href);
const enc = new TextEncoder();

function make() {
  const sent = [];
  const root = new El('div');
  const t = new Terminal(root, { onInput: (b) => sent.push(new TextDecoder().decode(b)) });
  return { t, sent, ta: t.input };
}

const checks = [];
const check = (name, f) => checks.push({ name, f });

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
  while (rafs.length) {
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
    ta.listeners.keydown({ ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, code: '', ...o, preventDefault: () => (prevented = true) });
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
  ta.listeners.beforeinput({ inputType: 'deleteContentBackward', isComposing: false, preventDefault: () => (prevented = true) });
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
  rafs = [];
  for (const s of notes) console.log(`# ${s}`);
}
console.log(`# terminal checks: ${n - failed} of ${n} ok`);
process.exit(failed ? 1 : 0);
