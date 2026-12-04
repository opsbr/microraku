// The playground page (ADR 0017): compiles the wasm once, starts the board
// (control.js, which owns the Worker), and wires the editor, the console
// and the panel to it. Everything the page shows from the board or the
// user is set as text (textContent), never as HTML; nothing is fetched
// but the site's own files.

import { EXAMPLES } from './examples.js?v=@VERSION@';
import { BoardLink } from './control.js?v=@VERSION@';
import { Terminal } from './term.js?v=@VERSION@';
import { Panel } from './panel.js?v=@VERSION@';
import { Editor } from './editor.js?v=@VERSION@';

const WASM = new URL('./microraku.wasm?v=@VERSION@', import.meta.url);
const WORKER = new URL('./worker.js?v=@VERSION@', import.meta.url);
const DEFAULT_EXAMPLE = 'blink.raku';
const OUTCOMES = ['finished', 'died', 'exit', 'interrupted', 'deadlock'];

const $ = (id) => document.getElementById(id);

let link = null;
let hiddenAt = null;

const status = $('status');
function setStatus(t) {
  status.textContent = t;
}

const term = new Terminal($('console'), {
  onInput: (bytes) => link && link.input(bytes),
});
const panel = new Panel($('board'), $('pins'), {
  onPin: (pin, level) => link && link.pin(pin, level),
});
const editor = new Editor($('editor'), { onRun: run, hint: $('editor-hint') });

// The examples menu, from examples/*.raku (examples.js, built by xtask).
const select = $('examples');
for (const ex of EXAMPLES) {
  const o = document.createElement('option');
  o.value = ex.name;
  o.textContent = ex.name;
  select.append(o);
}
let fileName = DEFAULT_EXAMPLE;
let loaded = '';
function load(name) {
  const ex = EXAMPLES.find((e) => e.name === name) || EXAMPLES[0];
  if (!ex) return;
  fileName = ex.name;
  editor.value = ex.source;
  loaded = ex.source;
  select.value = ex.name;
}
select.addEventListener('change', () => {
  if (editor.value !== loaded && !window.confirm(`Replace the program with ${select.value}?`)) {
    select.value = fileName;
    return;
  }
  load(select.value);
});
load(DEFAULT_EXAMPLE);

const exitEl = $('exit');
function showExit(o) {
  const what = OUTCOMES[o.outcome] || `outcome ${o.outcome}`;
  exitEl.textContent = `exit ${o.exit} (${what})`;
  exitEl.dataset.ok = String(o.exit === 0);
}

// A power cycle ended a running program with no exit status (a crash, a
// Stop the board did not answer): the label says so instead of "running".
const ENDED = { crash: 'crashed (board restarted)', stop: 'stopped (board restarted)', halt: 'board stopped' };
function showEnded(why) {
  if (exitEl.textContent !== 'running') return;
  exitEl.textContent = ENDED[why] || why;
  exitEl.dataset.ok = 'false';
}

// The status line: after a power cycle the notice stays next to "Ready".
function showReady(notice) {
  const ready = 'Ready: type at the console, or Run the program.';
  setStatus(notice ? `${notice[0].toUpperCase()}${notice.slice(1)}. ${ready}` : ready);
}

function run() {
  if (!link) return;
  exitEl.textContent = 'running';
  delete exitEl.dataset.ok;
  link.run(fileName, editor.value);
}

$('run').addEventListener('click', run);
$('stop').addEventListener('click', () => link && link.stop());
$('install').addEventListener('click', () => link && link.install(fileName, editor.value));
$('reset').addEventListener('click', () => link && link.reset());
const ff = $('ff');
ff.addEventListener('change', () => link && link.setVirtual(ff.checked));

// Stop: Ctrl+. (Cmd+. on a Mac), anywhere on the page.
document.addEventListener('keydown', (e) => {
  if ((e.ctrlKey || e.metaKey) && e.key === '.') {
    e.preventDefault();
    if (link) link.stop();
  }
});

// A starved tab's clock catches up at most 1 s (D4); say why it paused.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) hiddenAt = performance.now();
});
document.addEventListener('freeze', () => {
  hiddenAt = performance.now();
});
function paused(us) {
  const s = Math.round(us / 1e6);
  if (s < 1) return;
  const hidden = document.hidden || (hiddenAt !== null && performance.now() - hiddenAt < 60000);
  setStatus(`clock paused ${s} s while the ${hidden ? 'tab was hidden' : 'page was busy'}`);
}

// #debug: a button that traps the wasm (the crash path, D5).
if (location.hash === '#debug') {
  const b = $('trap');
  b.hidden = false;
  b.addEventListener('click', () => link && link.trap());
}

async function compile() {
  try {
    return await WebAssembly.compileStreaming(fetch(WASM));
  } catch {
    // A server that does not send application/wasm.
    const r = await fetch(WASM);
    if (!r.ok) throw new Error(`${r.status} ${r.statusText}`);
    return WebAssembly.compile(await r.arrayBuffer());
  }
}

function tick() {
  if (link && !document.hidden) link.requestFrame();
  requestAnimationFrame(tick);
}

async function boot() {
  setStatus('Loading the board…');
  let module;
  try {
    module = await compile();
  } catch (e) {
    setStatus(`The board could not be loaded: ${e.message}`);
    return;
  }
  link = new BoardLink({
    module,
    makeWorker: () => new Worker(WORKER, { type: 'module', name: 'board' }),
    virtual: ff.checked,
    on: {
      output: (bytes, ack) => term.write(bytes, ack),
      discard: () => term.discard(),
      dropped: () => term.lost(),
      note: (text, kind) => {
        term.note(text, kind);
        if (kind === 'power') setStatus(text);
      },
      pins: (bytes) => panel.update(bytes),
      outcome: showExit,
      ended: showEnded,
      paused,
      ready: showReady,
      reset: () => panel.reset(),
      failed: (text) => {
        term.note(text, 'power');
        setStatus(text);
        showEnded('halt');
      },
    },
  });
  link.start(true);
  requestAnimationFrame(tick);
}

boot();
