// The virtual board (ADR 0017 D6): a Pico 2 drawn in SVG, whose pins
// appear once the program configures them, and a readout list with a
// line per configured pin (mode, level, duty %), so no state is shown by
// colour or brightness alone. Configured inputs get native <button>s:
// pressed drives the level opposite to the pull (pull-up: low), released
// returns it; without a pull a pin is a two-position switch; a separate
// latch button (aria-pressed) holds a press. Under prefers-reduced-motion
// an output's pad shows its duty % instead of changing brightness.
//
// The snapshot (worker.js 'pins'): 30 records of 8 bytes, as
// ports/wasm/src/panel.rs writes them: mode (0 none, 1 input, 2 output),
// pull (0 none, 1 up, 2 down), level, flags, duty (u16 LE, of 10,000),
// writes in the frame (u16 LE).

const SVG = 'http://www.w3.org/2000/svg';
const RECORD = 8;
const FULL = 10000;
const READOUT_MS = 250;

// The Pico 2's 40 pads: pins 1-20 down the left edge, 40-21 down the
// right edge (USB at the top). A number is a GPIO.
const LEFT = [0, 1, 'GND', 2, 3, 4, 5, 'GND', 6, 7, 8, 9, 'GND', 10, 11, 12, 13, 'GND', 14, 15];
const RIGHT = ['VBUS', 'VSYS', 'GND', '3V3_EN', '3V3', 'VREF', 28, 'GND', 27, 26, 'RUN', 22, 'GND', 21, 20, 19, 18, 'GND', 17, 16];
const LED = 25;

const PULL = ['no pull', 'pull-up', 'pull-down'];

export class Panel {
  /**
   * @param {HTMLElement} boardRoot where the SVG goes
   * @param {HTMLElement} listRoot where the readouts go (a <ul>)
   * @param {object} o
   * @param {(pin: number, level: boolean) => void} o.onPin
   */
  constructor(boardRoot, listRoot, o) {
    this.onPin = o.onPin;
    this.list = listRoot;
    this.pads = new Map(); // gpio -> {g, glow, label}
    this.rows = new Map(); // gpio -> row state
    this.last = null;
    this.lastReadout = 0;
    this.reduced = matchMedia('(prefers-reduced-motion: reduce)');
    this.draw(boardRoot);
    this.empty = document.createElement('li');
    this.empty.className = 'empty';
    this.empty.textContent = 'No pins configured yet. Pin.new(25, :out) is the LED.';
    this.list.append(this.empty);
  }

  draw(root) {
    const svg = svgEl('svg', {
      viewBox: '0 0 260 560',
      class: 'board',
      role: 'img',
      'aria-label': 'A Raspberry Pi Pico 2; the configured pins are listed next to it',
    });
    svg.append(svgEl('rect', { x: 30, y: 14, width: 200, height: 536, rx: 10, class: 'pcb' }));
    svg.append(svgEl('rect', { x: 105, y: 2, width: 50, height: 30, rx: 4, class: 'usb' }));
    const chip = svgEl('rect', { x: 95, y: 230, width: 70, height: 70, rx: 4, class: 'chip' });
    svg.append(chip);
    svg.append(text(130, 270, 'RP2350', 'chiplabel', 'middle'));
    // The LED next to the USB connector.
    this.addPad(svg, LED, 170, 52, 'LED', 'end', 'led');
    LEFT.forEach((p, i) => this.addPad(svg, p, 44, 70 + i * 24, label(p), 'start'));
    RIGHT.forEach((p, i) => this.addPad(svg, p, 216, 70 + i * 24, label(p), 'end'));
    root.append(svg);
  }

  addPad(svg, p, cx, cy, name, anchor, extra = '') {
    const g = svgEl('g', { class: `pad ${typeof p === 'number' ? 'gpio' : 'power'} ${extra}` });
    g.append(svgEl('circle', { cx, cy, r: 8, class: 'ring' }));
    const glow = svgEl('circle', { cx, cy, r: 5, class: 'glow', 'fill-opacity': 0 });
    g.append(glow);
    const lx = anchor === 'start' ? cx + 14 : cx - 14;
    const lab = text(lx, cy + 4, name, 'padlabel', anchor);
    g.append(lab);
    const pct = text(cx, cy + 3, '', 'pct', 'middle');
    g.append(pct);
    svg.append(g);
    if (typeof p === 'number') {
      this.pads.set(p, { g, glow, pct });
      // Touch and mouse on a configured input's pad press it too.
      g.addEventListener('pointerdown', (e) => {
        const row = this.rows.get(p);
        if (!row || row.mode !== 1) return;
        if (row.pull === 0) {
          row.press.click();
          return;
        }
        g.setPointerCapture(e.pointerId);
        row.padPointers = (row.padPointers || 0) + 1;
        this.press(row, +1);
      });
      const up = () => {
        const row = this.rows.get(p);
        if (row && row.mode === 1 && row.padPointers > 0) {
          row.padPointers -= 1;
          this.press(row, -1);
        }
      };
      g.addEventListener('pointerup', up);
      g.addEventListener('pointercancel', up);
    }
  }

  /** Forgets every pin (a program started, the board reset). */
  reset() {
    for (const row of this.rows.values()) row.li.remove();
    this.rows.clear();
    for (const pad of this.pads.values()) {
      pad.g.classList.remove('on', 'out', 'in', 'high');
      pad.glow.setAttribute('fill-opacity', 0);
      pad.pct.textContent = '';
    }
    this.empty.hidden = false;
    this.last = null;
  }

  /** A snapshot from the Worker. */
  update(bytes) {
    const now = performance.now();
    const readouts = now - this.lastReadout >= READOUT_MS;
    if (readouts) this.lastReadout = now;
    const reduced = this.reduced.matches;
    const n = Math.floor(bytes.length / RECORD);
    for (let pin = 0; pin < n; pin++) {
      const o = pin * RECORD;
      const mode = bytes[o];
      const pull = bytes[o + 1];
      const level = bytes[o + 2] !== 0;
      const duty = (bytes[o + 4] | (bytes[o + 5] << 8)) / FULL;
      const pad = this.pads.get(pin);
      let row = this.rows.get(pin);
      if (mode === 0) {
        if (row) {
          row.li.remove();
          this.rows.delete(pin);
        }
        if (pad) {
          pad.g.classList.remove('on', 'out', 'in', 'high');
          pad.glow.setAttribute('fill-opacity', 0);
          pad.pct.textContent = '';
        }
        continue;
      }
      if (!row || row.mode !== mode || row.pull !== pull) {
        if (row) row.li.remove();
        row = this.makeRow(pin, mode, pull, level);
        this.rows.set(pin, row);
        this.insertRow(row);
      }
      row.level = level;
      row.duty = duty;
      if (pad) {
        pad.g.classList.add('on');
        pad.g.classList.toggle('out', mode === 2);
        pad.g.classList.toggle('in', mode === 1);
        pad.g.classList.toggle('high', level);
        if (mode === 2) {
          if (reduced) {
            pad.glow.setAttribute('fill-opacity', 0.35);
            if (readouts) pad.pct.textContent = `${Math.round(duty * 100)}`;
          } else {
            pad.glow.setAttribute('fill-opacity', (0.08 + 0.92 * duty).toFixed(3));
            pad.pct.textContent = '';
          }
        } else {
          pad.glow.setAttribute('fill-opacity', level ? 0.9 : 0.08);
          pad.pct.textContent = '';
        }
      }
      if (readouts || row.fresh) {
        row.fresh = false;
        this.readout(row);
      }
    }
    this.empty.hidden = this.rows.size > 0;
  }

  insertRow(row) {
    let before = null;
    for (const li of this.list.children) {
      const p = Number(li.dataset.pin);
      if (li !== this.empty && p > row.pin) {
        before = li;
        break;
      }
    }
    this.list.insertBefore(row.li, before);
  }

  makeRow(pin, mode, pull, level) {
    const li = document.createElement('li');
    li.dataset.pin = String(pin);
    const name = document.createElement('span');
    name.className = 'pin-name';
    name.textContent = pin === LED ? 'GP25 (LED)' : `GP${pin}`;
    const state = document.createElement('span');
    state.className = 'pin-state';
    li.append(name, state);
    const row = { pin, mode, pull, level, duty: 0, li, state, down: 0, latched: false, fresh: true };
    if (mode === 1) {
      const press = document.createElement('button');
      press.type = 'button';
      press.className = 'press';
      row.press = press;
      if (pull === 0) {
        // No pull: a two-position switch.
        row.switchLevel = level;
        press.setAttribute('aria-pressed', String(level));
        press.addEventListener('click', () => {
          row.switchLevel = !row.switchLevel;
          press.setAttribute('aria-pressed', String(row.switchLevel));
          this.onPin(pin, row.switchLevel);
          this.readout(row);
        });
      } else {
        press.addEventListener('pointerdown', (e) => {
          press.setPointerCapture(e.pointerId);
          row.pointers = (row.pointers || 0) + 1;
          this.press(row, +1);
        });
        const up = () => {
          if (row.pointers > 0) {
            row.pointers -= 1;
            this.press(row, -1);
          }
        };
        press.addEventListener('pointerup', up);
        press.addEventListener('pointercancel', up);
        press.addEventListener('keydown', (e) => {
          if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) {
            e.preventDefault();
            row.keys = (row.keys || 0) + 1;
            this.press(row, +1);
          } else if (e.key === ' ' || e.key === 'Enter') {
            e.preventDefault();
          }
        });
        press.addEventListener('keyup', (e) => {
          if ((e.key === ' ' || e.key === 'Enter') && row.keys > 0) {
            e.preventDefault();
            row.keys -= 1;
            this.press(row, -1);
          }
        });
        press.addEventListener('blur', () => {
          while (row.keys > 0) {
            row.keys -= 1;
            this.press(row, -1);
          }
        });
        // A click without a pointer or a key (a screen reader's): a
        // short press.
        press.addEventListener('click', (e) => {
          if (e.detail !== 0 || row.keys > 0) return;
          this.press(row, +1);
          setTimeout(() => this.press(row, -1), 150);
        });
        const latch = document.createElement('button');
        latch.type = 'button';
        latch.className = 'latch';
        latch.textContent = 'Hold';
        latch.setAttribute('aria-pressed', 'false');
        latch.setAttribute('aria-label', `Hold GP${pin} pressed`);
        latch.addEventListener('click', () => this.toggleLatch(row));
        row.latch = latch;
      }
      li.append(press);
      if (row.latch) li.append(row.latch);
    }
    return row;
  }

  /** A press (+1) or a release (-1) of an input with a pull. */
  press(row, d) {
    this.change(row, () => {
      row.down = Math.max(0, row.down + d);
    });
  }

  /** The Hold button: the latch on or off. */
  toggleLatch(row) {
    this.change(row, () => {
      row.latched = !row.latched;
    });
    row.latch.setAttribute('aria-pressed', String(row.latched));
  }

  /**
   * Applies `f` (a change of the presses or of the latch) to an input with
   * a pull and drives the pin when whether it is pressed changed. `was` is
   * read before the change: the Hold button once changed the latch first,
   * so `was` equalled `is` and the pin was never driven.
   */
  change(row, f) {
    const was = row.down > 0 || row.latched;
    f();
    const is = row.down > 0 || row.latched;
    if (was !== is) {
      // Pressed drives the level opposite to the pull.
      const high = row.pull === 1 ? !is : is;
      this.onPin(row.pin, high);
    }
    this.readout(row);
  }

  readout(row) {
    const lvl = row.level ? 'high' : 'low';
    if (row.mode === 2) {
      row.state.textContent = `output, ${lvl}, duty ${Math.round(row.duty * 100)} %`;
      return;
    }
    row.state.textContent = `input, ${PULL[row.pull] || 'no pull'}, ${lvl}`;
    if (!row.press) return;
    if (row.pull === 0) {
      const on = row.switchLevel ? 'high' : 'low';
      row.press.textContent = `Switch: ${on}`;
      row.press.setAttribute('aria-label', `GP${row.pin} input, no pull, switch ${on}`);
    } else {
      const pressed = row.down > 0 || row.latched;
      row.press.textContent = pressed ? 'Pressed' : 'Press';
      row.press.setAttribute(
        'aria-label',
        `GP${row.pin} input, ${PULL[row.pull]}, ${pressed ? 'pressed' : 'released'}`,
      );
      row.press.classList.toggle('down', pressed);
    }
  }
}

function label(p) {
  return typeof p === 'number' ? `GP${p}` : p;
}

function svgEl(tag, attrs) {
  const e = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, String(v));
  return e;
}

function text(x, y, s, cls, anchor) {
  const t = svgEl('text', { x, y, class: cls, 'text-anchor': anchor });
  t.textContent = s;
  return t;
}
