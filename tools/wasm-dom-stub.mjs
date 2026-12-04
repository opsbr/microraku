// A DOM stub just large enough for the page's terminal (web/term.js) and
// panel (web/panel.js) under node: elements with children, text nodes
// (`data`, `appendData`, `deleteData`), fragments, attributes, classes,
// `hidden`, `dataset` and event listeners; `requestAnimationFrame` frames
// run by hand (`runFrames`). Installs `document`, `requestAnimationFrame`
// and `matchMedia` as globals. Used by tools/wasm-term-check.mjs and
// tools/wasm-panel-check.mjs (ADR 0017 D9).

class Node {
  constructor() {
    this.parent = null;
  }
  remove() {
    if (!this.parent) return;
    const kids = this.parent.children;
    kids.splice(kids.indexOf(this), 1);
    this.parent = null;
  }
}

export class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  appendData(s) {
    this.data += s;
  }
  deleteData(offset, count) {
    this.data = this.data.slice(0, offset) + this.data.slice(offset + count);
  }
  get textContent() {
    return this.data;
  }
}

export class El extends Node {
  constructor(tag) {
    super();
    this.tag = tag;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
    this.dataset = {};
    this.hidden = false;
    this.className = '';
    this.scrollTop = 0;
    this.scrollHeight = 0;
    this.clientHeight = 0;
    this.value = '';
    const el = this;
    this.classList = {
      add: (...c) => {
        const s = new Set(el.className.split(' ').filter(Boolean));
        for (const x of c) s.add(x);
        el.className = [...s].join(' ');
      },
      remove: (...c) => {
        el.className = el.className
          .split(' ')
          .filter((x) => x && !c.includes(x))
          .join(' ');
      },
      toggle: (c, on) => {
        const has = el.className.split(' ').includes(c);
        const want = on === undefined ? !has : !!on;
        if (want) el.classList.add(c);
        else el.classList.remove(c);
        return want;
      },
      contains: (c) => el.className.split(' ').includes(c),
    };
  }
  setAttribute(k, v) {
    this.attrs[k] = String(v);
  }
  getAttribute(k) {
    return k in this.attrs ? this.attrs[k] : null;
  }
  adopt(nodes) {
    const out = [];
    for (const x of nodes) {
      const n = typeof x === 'string' ? new Text(x) : x;
      if (n.frag) {
        for (const k of n.children) k.parent = this;
        out.push(...n.children);
        n.children = [];
      } else {
        if (n.parent) n.remove();
        n.parent = this;
        out.push(n);
      }
    }
    return out;
  }
  append(...c) {
    this.children.push(...this.adopt(c));
  }
  replaceChildren(...c) {
    for (const k of this.children) k.parent = null;
    this.children = [];
    this.append(...c);
  }
  insertBefore(n, ref) {
    const kids = this.adopt([n]);
    const i = ref ? this.children.indexOf(ref) : -1;
    this.children.splice(i < 0 ? this.children.length : i, 0, ...kids);
  }
  get firstChild() {
    return this.children[0] || null;
  }
  get childNodes() {
    return this.children;
  }
  set textContent(t) {
    this.replaceChildren(...(String(t) ? [new Text(t)] : []));
  }
  get textContent() {
    return this.children.map((c) => c.textContent).join('');
  }
  addEventListener(k, f) {
    (this.listeners[k] ||= []).push(f);
  }
  /** Calls the listeners of `type` with `e` (plus preventDefault). */
  fire(type, e = {}) {
    const ev = { type, detail: 1, preventDefault() {}, ...e };
    for (const f of this.listeners[type] || []) f(ev);
  }
  contains() {
    return false;
  }
  focus() {}
  setPointerCapture() {}
  /** Every element below this one (depth first). */
  *all() {
    for (const c of this.children) {
      if (c instanceof El) {
        yield c;
        yield* c.all();
      }
    }
  }
}

let rafs = [];

/** Runs the animation frames requested so far; returns how many ran. */
export function runFrames() {
  const fs = rafs;
  rafs = [];
  for (const f of fs) f();
  return fs.length;
}

/** Forgets frames requested and not run. */
export function dropFrames() {
  rafs = [];
}

/** True when a frame is requested. */
export function framesPending() {
  return rafs.length > 0;
}

globalThis.document = {
  createElement: (t) => new El(t),
  createElementNS: (_ns, t) => new El(t),
  createTextNode: (t) => new Text(t),
  createDocumentFragment: () => Object.assign(new El('#frag'), { frag: true }),
  getSelection: () => null,
};
globalThis.requestAnimationFrame = (f) => rafs.push(f);
globalThis.matchMedia = () => ({ matches: false, addEventListener() {} });
