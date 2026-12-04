// A small terminal for the board's console (ADR 0017 D6): UTF-8 text,
// `\r`, `\n` and `\b \b` (the line editor's erase), with other escape
// sequences ignored. Output is never interpreted as HTML: every line is a
// DOM node whose text is set with `textContent`.
//
// * Rendering happens at most once per animation frame and takes at most
//   128 KiB of output per frame (the rest waits for the next one); the
//   bytes of a frame are acknowledged (the Worker's backpressure) once
//   they are on the screen. The scrollback keeps the last 5,000 lines; a
//   line longer than 4,096 columns wraps there (so `loop { print "x" }`
//   cannot grow one line without bound).
// * The output region is `role="log"` (not announced itself); completed
//   lines are announced through a separate polite live region at most
//   once a second, the last few at a time.
// * Input goes through a visually hidden <textarea>, so soft keyboards
//   open on phones and IME composition works: text and composition
//   results go to the board as UTF-8, keydown only for control keys
//   (Enter, Backspace, the arrows, Ctrl-D, Ctrl-U; Ctrl-C copies when
//   output is selected and interrupts otherwise; Ctrl-letters are also
//   matched by their key's position, for non-Latin layouts), and a
//   soft keyboard's Backspace through `beforeinput`. A paste goes as
//   bytes.

const SCROLLBACK = 5000;
// Columns after which a line wraps.
const WRAP = 4096;
// Output bytes rendered per animation frame at most.
const FRAME_BYTES = 128 * 1024;
const ANNOUNCE_MS = 1000;
// Ctrl-letter keys sent to the board, by key and by position (e.code).
const CTRL_KEYS = { c: '\x03', d: '\x04', u: '\x15' };
const CTRL_CODES = { KeyC: 'c', KeyD: 'd', KeyU: 'u' };
const ANNOUNCE_LINES = 5;

const enc = new TextEncoder();

export class Terminal {
  /**
   * @param {HTMLElement} root an empty element
   * @param {object} o
   * @param {(bytes: Uint8Array) => void} o.onInput console bytes typed or pasted
   */
  constructor(root, o) {
    this.onInput = o.onInput;
    this.root = root;
    root.classList.add('term');

    this.screen = el('div', 'screen');
    this.screen.setAttribute('role', 'log');
    this.screen.setAttribute('aria-live', 'off');
    this.screen.setAttribute('aria-label', 'Board console output');
    this.screen.tabIndex = -1;
    this.curEl = el('div', 'line current');
    this.cursor = el('span', 'cursor');
    this.cursor.setAttribute('aria-hidden', 'true');
    this.screen.append(this.curEl);
    this.count = 0;

    this.input = el('textarea', 'term-input');
    this.input.setAttribute('aria-label', 'Board console input');
    this.input.setAttribute('autocapitalize', 'off');
    this.input.setAttribute('autocomplete', 'off');
    this.input.setAttribute('autocorrect', 'off');
    this.input.spellcheck = false;
    this.input.rows = 1;

    this.preview = el('span', 'composing');
    this.announcer = el('div', 'sr-only');
    this.announcer.setAttribute('aria-live', 'polite');

    root.append(this.screen, this.input, this.announcer);

    // The model: completed lines not yet on screen, the current line.
    this.queue = []; // {bytes, ack} | {note, kind}
    this.decoder = new TextDecoder('utf-8');
    this.cur = [];
    this.col = 0;
    this.esc = 0; // 0 none, 1 after ESC, 2 in a CSI sequence
    this.afterNote = false;
    this.scheduled = false;
    this.toAnnounce = [];
    this.announceTimer = null;
    this.focused = false;
    this.composing = false;

    this.wireInput();
    this.renderCurrent();
  }

  /** Board output; `ack` is called once it is on the screen. */
  write(bytes, ack) {
    this.queue.push({ bytes, ack });
    this.schedule();
  }

  /** A line drawn by the page, not console bytes (a separator, a notice). */
  note(text, kind = 'note') {
    this.queue.push({ note: String(text), kind });
    this.schedule();
  }

  /** Throws away output not rendered yet (a Stop). */
  discard() {
    this.queue = [];
    this.decoder = new TextDecoder('utf-8');
  }

  /** Clears the screen. */
  clear() {
    this.discard();
    for (const n of [...this.screen.childNodes]) if (n !== this.curEl) n.remove();
    this.count = 0;
    this.cur = [];
    this.col = 0;
    this.renderCurrent();
  }

  focus() {
    this.input.focus({ preventScroll: true });
  }

  schedule() {
    if (this.scheduled) return;
    this.scheduled = true;
    requestAnimationFrame(() => this.frame());
  }

  frame() {
    this.scheduled = false;
    const stick = this.atBottom();
    const done = []; // strings, or {note, kind}
    const acks = [];
    let bytes = 0;
    let n = 0;
    // At most FRAME_BYTES of output a frame (at least one item): the rest
    // is not acknowledged yet, so the board waits for it (backpressure).
    for (; n < this.queue.length; n++) {
      const item = this.queue[n];
      if (item.note !== undefined) {
        if (this.cur.length) done.push(this.cur.join(''));
        this.cur = [];
        this.col = 0;
        done.push(item);
        this.afterNote = true;
      } else {
        if (n > 0 && bytes + item.bytes.length > FRAME_BYTES) break;
        bytes += item.bytes.length;
        this.feed(this.decoder.decode(item.bytes, { stream: true }), done);
        if (item.ack) acks.push(item.ack);
      }
    }
    this.queue = this.queue.slice(n);
    if (this.queue.length) this.schedule();
    // Only the last SCROLLBACK lines can be on the screen.
    const fresh = done.length > SCROLLBACK ? done.slice(done.length - SCROLLBACK) : done;
    if (fresh.length) {
      const frag = document.createDocumentFragment();
      for (const d of fresh) {
        const div = el('div', typeof d === 'string' ? 'line' : `line note ${d.kind}`);
        div.textContent = typeof d === 'string' ? d : d.note;
        frag.append(div);
      }
      this.screen.insertBefore(frag, this.curEl);
      this.count += fresh.length;
      while (this.count > SCROLLBACK) {
        this.screen.firstChild.remove();
        this.count -= 1;
      }
    }
    this.renderCurrent();
    if (stick) this.screen.scrollTop = this.screen.scrollHeight;
    for (const a of acks) a();
    if (done.length) this.announce(done);
  }

  atBottom() {
    const s = this.screen;
    return s.scrollHeight - s.scrollTop - s.clientHeight < 24;
  }

  /** Interprets `text` into the model; completed lines go to `done`. */
  feed(text, done) {
    for (const ch of text) {
      const c = ch.codePointAt(0);
      if (this.esc === 1) {
        this.esc = ch === '[' ? 2 : 0;
        continue;
      }
      if (this.esc === 2) {
        if (c >= 0x40 && c <= 0x7e) this.esc = 0;
        continue;
      }
      if (ch === '\n') {
        if (this.afterNote && this.cur.length === 0) {
          // The board ends the prompt's line the page's note already ended.
          this.afterNote = false;
          continue;
        }
        done.push(this.cur.join(''));
        this.cur = [];
        this.col = 0;
      } else if (ch === '\r') {
        this.col = 0;
      } else if (ch === '\b') {
        if (this.col > 0) this.col -= 1;
      } else if (ch === '\t') {
        const n = 8 - (this.col % 8);
        for (let i = 0; i < n; i++) this.put(' ', done);
      } else if (c === 0x1b) {
        this.esc = 1;
      } else if (c < 0x20 || c === 0x7f) {
        // Other control characters are not shown.
      } else {
        this.put(ch, done);
        this.afterNote = false;
      }
    }
  }

  put(ch, done) {
    if (this.col >= WRAP) {
      // A soft wrap: the line so far is finished on the screen.
      done.push(this.cur.join(''));
      this.cur = [];
      this.col = 0;
    }
    while (this.cur.length < this.col) this.cur.push(' ');
    this.cur[this.col] = ch;
    this.col += 1;
  }

  renderCurrent() {
    const before = this.cur.slice(0, this.col).join('');
    const at = this.cur[this.col] ?? ' ';
    const after = this.cur.slice(this.col + 1).join('');
    this.curEl.textContent = before;
    this.cursor.textContent = at;
    this.curEl.append(this.preview, this.cursor, document.createTextNode(after));
    this.cursor.classList.toggle('focused', this.focused);
  }

  /** Completed lines for screen readers, rate-limited. */
  announce(done) {
    for (const d of done) {
      const t = typeof d === 'string' ? d : d.note;
      if (t.trim()) this.toAnnounce.push(t);
    }
    if (this.toAnnounce.length > 50) this.toAnnounce.splice(0, this.toAnnounce.length - 50);
    if (this.announceTimer !== null) return;
    this.announceTimer = setTimeout(() => {
      this.announceTimer = null;
      const lines = this.toAnnounce;
      this.toAnnounce = [];
      if (!lines.length) return;
      const skipped = lines.length - ANNOUNCE_LINES;
      const shown = skipped > 0 ? lines.slice(skipped) : lines;
      const p = el('p');
      p.textContent = (skipped > 0 ? `${skipped} more lines. ` : '') + shown.join('. ');
      this.announcer.replaceChildren(p);
    }, ANNOUNCE_MS);
  }

  send(text) {
    if (text) this.onInput(enc.encode(text));
  }

  wireInput() {
    const ta = this.input;
    ta.addEventListener('focus', () => {
      this.focused = true;
      this.root.classList.add('focused');
      this.cursor.classList.add('focused');
    });
    ta.addEventListener('blur', () => {
      this.focused = false;
      this.root.classList.remove('focused');
      this.cursor.classList.remove('focused');
    });
    ta.addEventListener('keydown', (e) => {
      if (e.isComposing || this.composing || e.keyCode === 229) return;
      let seq = null;
      const k = e.key;
      if (e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
        // By key, else by position (a Cyrillic layout's Ctrl+С is KeyC).
        const lower = k.length === 1 ? k.toLowerCase() : '';
        const letter = CTRL_KEYS[lower] !== undefined ? lower : CTRL_CODES[e.code];
        if (letter === 'c') {
          if (hasSelectionIn(this.screen)) return; // copy
          seq = CTRL_KEYS.c;
        } else if (letter) {
          // Ctrl-D, and Ctrl-U (erase the line; a browser's view-source
          // otherwise).
          seq = CTRL_KEYS[letter];
        }
      } else if (!e.ctrlKey && !e.altKey && !e.metaKey) {
        if (k === 'Enter') seq = '\r';
        else if (k === 'Backspace') seq = '\x7f';
        else if (k === 'ArrowUp') seq = '\x1b[A';
        else if (k === 'ArrowDown') seq = '\x1b[B';
        else if (k === 'ArrowLeft') seq = '\x1b[D';
        else if (k === 'ArrowRight') seq = '\x1b[C';
      }
      if (seq !== null) {
        e.preventDefault();
        this.send(seq);
      }
    });
    ta.addEventListener('compositionstart', () => {
      this.composing = true;
    });
    ta.addEventListener('compositionupdate', (e) => {
      this.preview.textContent = e.data || '';
    });
    ta.addEventListener('compositionend', (e) => {
      this.composing = false;
      this.preview.textContent = '';
      ta.value = '';
      this.send(e.data || '');
    });
    // A soft keyboard's Backspace often has no keydown with a key (229):
    // the textarea is empty, so it comes as a deletion request.
    ta.addEventListener('beforeinput', (e) => {
      if (this.composing || e.isComposing) return;
      if (e.inputType === 'deleteContentBackward' && !ta.value) {
        e.preventDefault();
        this.send('\x7f');
      }
    });
    ta.addEventListener('input', (e) => {
      if (this.composing || e.isComposing) return;
      const v = ta.value;
      ta.value = '';
      this.send(v.replace(/\r?\n/g, '\r'));
    });
    ta.addEventListener('paste', (e) => {
      const text = e.clipboardData ? e.clipboardData.getData('text/plain') : '';
      e.preventDefault();
      this.send(text);
    });
    // A click (not a selection) on the console focuses its input.
    this.root.addEventListener('mouseup', () => {
      if (!hasSelectionIn(this.screen)) this.focus();
    });
  }
}

function el(tag, cls) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  return e;
}

function hasSelectionIn(node) {
  const s = document.getSelection();
  if (!s || s.isCollapsed || s.rangeCount === 0) return false;
  return node.contains(s.getRangeAt(0).commonAncestorContainer);
}
