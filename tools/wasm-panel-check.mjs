#!/usr/bin/env node
// Checks of the page's virtual board (web/panel.js, ADR 0017 D6) under
// node, against the DOM stub (tools/wasm-dom-stub.mjs): the Hold button
// drives the pin (the browser run of D9 found it never did), presses and
// the latch combine, a pin without a pull is a switch, and the "No pins
// configured yet" line is hidden once pins exist, with the stylesheet's
// `[hidden]` rule winning over `.pins li { display: flex }` (which kept it
// on screen and in the accessibility tree). Layout and pointer capture are
// a browser's.
//
//   node tools/wasm-panel-check.mjs
//
// Prints `ok N - NAME` / `not ok N - NAME: why` and `#` notes; exits 1 when
// a check failed.

import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { ROOT } from './wasm-board.mjs';
import { El } from './wasm-dom-stub.mjs';

const { Panel } = await import(pathToFileURL(path.join(ROOT, 'web/panel.js')).href);

const PINS = 30;
const RECORD = 8;

/** A snapshot: `pins` maps a GPIO to {mode, pull, level}. */
function snapshot(pins) {
  const b = new Uint8Array(PINS * RECORD);
  for (const [pin, p] of Object.entries(pins)) {
    const o = Number(pin) * RECORD;
    b[o] = p.mode;
    b[o + 1] = p.pull ?? 0;
    b[o + 2] = p.level ? 1 : 0;
  }
  return b;
}

function make() {
  const sent = [];
  const list = new El('ul');
  const panel = new Panel(new El('div'), list, { onPin: (pin, level) => sent.push([pin, level]) });
  return { panel, list, sent };
}

const checks = [];
const check = (name, f) => checks.push({ name, f });

check('hold-drives-the-pin', (note) => {
  for (const [pull, name, pressed] of [
    [1, 'pull-up', false],
    [2, 'pull-down', true],
  ]) {
    const { panel, sent } = make();
    panel.update(snapshot({ 15: { mode: 1, pull, level: !pressed } }));
    const row = panel.rows.get(15);
    if (!row || !row.latch) throw new Error(`${name}: no Hold button`);
    row.latch.fire('click');
    if (JSON.stringify(sent) !== JSON.stringify([[15, pressed]])) throw new Error(`${name}: Hold sent ${JSON.stringify(sent)}`);
    if (row.latch.getAttribute('aria-pressed') !== 'true') throw new Error(`${name}: Hold not aria-pressed`);
    if (row.press.textContent !== 'Pressed') throw new Error(`${name}: the press button says ${row.press.textContent}`);
    row.latch.fire('click');
    if (JSON.stringify(sent) !== JSON.stringify([[15, pressed], [15, !pressed]])) throw new Error(`${name}: release sent ${JSON.stringify(sent)}`);
    if (row.latch.getAttribute('aria-pressed') !== 'false') throw new Error(`${name}: Hold still aria-pressed`);
  }
  note('Hold on drives GP15 to the pressed level (low with a pull-up, high with a pull-down), Hold off back');
});

check('presses-and-hold-combine', (note) => {
  const { panel, sent } = make();
  panel.update(snapshot({ 15: { mode: 1, pull: 1, level: true } }));
  const row = panel.rows.get(15);
  row.press.fire('pointerdown', { pointerId: 1 });
  row.latch.fire('click'); // held while pressed: no new edge
  row.press.fire('pointerup', { pointerId: 1 }); // still held
  if (JSON.stringify(sent) !== JSON.stringify([[15, false]])) throw new Error(`while held: ${JSON.stringify(sent)}`);
  row.latch.fire('click');
  if (JSON.stringify(sent) !== JSON.stringify([[15, false], [15, true]])) throw new Error(`after Hold off: ${JSON.stringify(sent)}`);
  note('press, Hold on, release, Hold off: one falling edge, then one rising edge');
});

check('no-pull-is-a-switch', (note) => {
  const { panel, sent } = make();
  panel.update(snapshot({ 14: { mode: 1, pull: 0, level: false } }));
  const row = panel.rows.get(14);
  if (row.latch) throw new Error('a switch has no Hold');
  row.press.fire('click');
  row.press.fire('click');
  if (JSON.stringify(sent) !== JSON.stringify([[14, true], [14, false]])) throw new Error(`switch sent ${JSON.stringify(sent)}`);
  note('a pin without a pull: each click flips it');
});

check('placeholder-hides', (note) => {
  const { panel, list } = make();
  const empty = list.children.find((c) => c.className === 'empty');
  if (!empty || empty.hidden) throw new Error('no placeholder before any pin');
  panel.update(snapshot({ 25: { mode: 2 } }));
  if (!empty.hidden) throw new Error('the placeholder stays with GP25 configured');
  panel.reset();
  if (empty.hidden) throw new Error('no placeholder after a reset');
  panel.update(snapshot({}));
  if (empty.hidden) throw new Error('the placeholder hid with no pins');
  // `hidden` must win over every display rule in the stylesheet.
  const css = fs.readFileSync(path.join(ROOT, 'web/style.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  if (!/(^|\})\s*\[hidden\]\s*\{[^}]*display\s*:\s*none\s*!important/.test(css)) {
    throw new Error('web/style.css has no `[hidden] { display: none !important }` rule');
  }
  note('the placeholder is hidden while pins exist and back after a reset; style.css: [hidden] { display: none !important }');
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
  for (const s of notes) console.log(`# ${s}`);
}
console.log(`# panel checks: ${n - failed} of ${n} ok`);
process.exit(failed ? 1 : 0);
