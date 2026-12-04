// The program editor (ADR 0017 D6): a <textarea> with a line-number
// gutter; Ctrl-Enter (Cmd-Enter) runs. Tab inserts spaces only while tab
// capture is on; Ctrl+M toggles it (as on GitHub), and Esc then Tab
// leaves the editor, so the keyboard is never trapped (WCAG 2.1.2).

const INDENT = '    ';

export class Editor {
  /**
   * @param {HTMLElement} root an empty element
   * @param {object} o
   * @param {() => void} o.onRun Ctrl-Enter
   * @param {HTMLElement} o.hint where the tab-capture state is described
   */
  constructor(root, o) {
    this.onRun = o.onRun;
    this.hint = o.hint;
    root.classList.add('editor');
    this.gutter = document.createElement('pre');
    this.gutter.className = 'gutter';
    this.gutter.setAttribute('aria-hidden', 'true');
    this.area = document.createElement('textarea');
    this.area.className = 'code';
    this.area.setAttribute('aria-label', 'Program');
    this.area.setAttribute('autocapitalize', 'off');
    this.area.setAttribute('autocomplete', 'off');
    this.area.setAttribute('autocorrect', 'off');
    this.area.setAttribute('wrap', 'off');
    this.area.spellcheck = false;
    if (this.hint.id) this.area.setAttribute('aria-describedby', this.hint.id);
    root.append(this.gutter, this.area);
    this.lines = 0;
    this.captureTab = true;
    this.escaped = false;
    this.area.addEventListener('input', () => this.renumber());
    this.area.addEventListener('scroll', () => {
      this.gutter.scrollTop = this.area.scrollTop;
    });
    this.area.addEventListener('keydown', (e) => this.key(e));
    this.area.addEventListener('blur', () => {
      this.escaped = false;
    });
    this.describe();
    this.renumber();
  }

  get value() {
    return this.area.value;
  }

  set value(v) {
    this.area.value = v;
    this.area.scrollTop = 0;
    this.renumber();
  }

  focus() {
    this.area.focus();
  }

  key(e) {
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key === 'Enter') {
      e.preventDefault();
      this.onRun();
      return;
    }
    if (e.ctrlKey && !e.metaKey && !e.altKey && (e.key === 'm' || e.key === 'M')) {
      e.preventDefault();
      this.captureTab = !this.captureTab;
      this.escaped = false;
      this.describe(true);
      return;
    }
    if (e.key === 'Escape') {
      // The next Tab leaves the editor.
      this.escaped = true;
      return;
    }
    if (e.key === 'Tab' && !e.shiftKey && !mod && !e.altKey && this.captureTab && !this.escaped) {
      e.preventDefault();
      this.insert(INDENT);
      return;
    }
    if (e.key !== 'Shift') this.escaped = false;
  }

  insert(s) {
    // execCommand keeps the browser's undo history; setRangeText otherwise.
    let ok = false;
    try {
      ok = document.execCommand('insertText', false, s);
    } catch {
      ok = false;
    }
    if (!ok) {
      this.area.setRangeText(s, this.area.selectionStart, this.area.selectionEnd, 'end');
      this.renumber();
    }
  }

  describe(changed = false) {
    this.hint.textContent = this.captureTab
      ? 'Tab indents; press Esc then Tab to leave the editor, or Ctrl+M to let Tab move focus. Ctrl+Enter runs.'
      : 'Tab moves focus; Ctrl+M makes Tab indent again. Ctrl+Enter runs.';
    this.hint.setAttribute('aria-live', changed ? 'polite' : 'off');
  }

  renumber() {
    const n = this.area.value.split('\n').length;
    if (n === this.lines) return;
    this.lines = n;
    let s = '';
    for (let i = 1; i <= n; i++) s += `${i}\n`;
    this.gutter.textContent = s;
    this.gutter.scrollTop = this.area.scrollTop;
  }
}
