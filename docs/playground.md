# The browser playground

ADR 0017 (M8). The playground is **a Pico 2 in a browser tab**: the board
runtime that the rp2 firmware runs (`board-runtime`: the banner, the
standalone REPL, the program store, Ctrl-C, exit statuses), with `hal-fake`
as its HAL, compiled to `wasm32-unknown-unknown` (`ports/wasm`) and run in
a Web Worker. The page around it has an editor, the board's console and a
drawing of the board whose pins light up as a program uses them.

It is a static site with no server-side code. It makes no request except
for its own files (no CDN, fonts or analytics), and the programs you type
stay in the tab.

## Building and serving it

```sh
just playground         # builds target/playground/ (the wasm, web/, examples.js, VERSION)
just playground-serve   # serves it on http://127.0.0.1:8000/
```

`just playground` builds the host `microraku` (to compile the prelude
blob that the wasm embeds), then the wasm as D8 describes:

- the build remaps paths, so no `/home/`, `/tmp/` or `/nix/store/` path is
  left in the wasm (the build fails if one is);
- `wasm-opt -Oz` runs when binaryen is on `PATH`. Outside the flake
  without it, the site still builds, the wasm is not optimised, and the
  output says so.

It then copies `web/` into a freshly emptied `target/playground/` and
writes `examples.js`, `microraku.wasm` and `VERSION` (`git describe
--always --dirty`). Every URL in the site is relative and carries
`?v=<VERSION>`, including the `import`s between the modules and the
Worker's URL. So the directory works under any path, and after a redeploy a
browser never mixes a cached file with a new one. The build checks that
every such URL names a file of the site.

A server is needed even locally: a module Worker and the wasm cannot load
from `file://`. Any static server works if it sends `.wasm` as
`application/wasm`; if it does not, the page falls back to
`WebAssembly.compile` of the downloaded bytes.

| File | What it is |
| --- | --- |
| `index.html` | the page; a `Content-Security-Policy` meta tag allows only the site's own scripts, styles, images and fetches, plus `wasm-unsafe-eval` to compile the wasm |
| `style.css` | light and dark themes from the system setting; nothing external |
| `main.js` | compiles the wasm **once** (`compileStreaming`) and wires the editor, console and panel to the board |
| `control.js` | the page's side of the board: the Worker, the flash mirror, Stop, queued Run/Install/Reset, the power cycle (no DOM; `just test-wasm` runs it under node) |
| `worker.js` | the board's loop: one scheduler, output backpressure (no imports; also run under node) |
| `term.js` | the console |
| `panel.js` | the board drawing and the pin readouts |
| `editor.js` | the program editor |
| `examples.js` | `examples/*.raku`, except those a Pico 2 cannot run (`# requires: chip rp2040`) |
| `microraku.wasm` | the board |
| `favicon.svg`, `VERSION` | |

The page never treats board output or program text as HTML: every line
is set with `textContent`, and nothing evaluates user data.

## Using it

- **Program**: the editor starts with `examples/blink.raku`. The Example
  menu loads another example, and asks first if you have edited the
  program. Ctrl+Enter (Cmd+Enter) runs.
  - Tab indents (four spaces) while tab capture is on. Ctrl+M switches
    capture off and on, and Esc then Tab leaves the editor, so the
    keyboard is never trapped.
- **Run** compiles the program on the board and starts it, as `EXEC` of
  a program does on a board. If something is running, Run stops it first
  (Ctrl-C). The console shows a `── run NAME ──` line, drawn by the page,
  not printed by the board.
- **Stop** (Ctrl+. or Cmd+. anywhere): Ctrl-C on the board's console. The
  program prints `Interrupted`, and the REPL session survives.
- **Install** compiles the program and installs it in the board's flash.
  It then runs at power-up (Reset) and when you type `:run`. The console
  says `installed NAME (N bytes)`.
- **Reset**: `:reset`. The board restarts and runs the installed program.
- **Fast-forward**: virtual time. `sleep` and timers jump to their
  deadline, as `microraku FILE` does on the host, so a 10-second blink
  ends at once. Off (the default), the board's clock follows real time.
- **The exit status** of the last program (`exit 0 (finished)`, `exit 130
  (interrupted)`, ...) is shown next to the buttons.
- **Console**: the board's own REPL. Click the console to type.
  - Enter runs a line. Up and Down recall lines. Ctrl-C interrupts, but
    copies instead when console text is selected. Ctrl-D starts a new
    session. A paste is sent as typed bytes.
  - `:help` lists the REPL's commands.
  - Typing goes through a hidden text field, so phone keyboards and IME
    input (Japanese, ...) work.
  - The console keeps the last 5,000 lines.
  - For screen readers, completed lines are announced at most once a
    second, the last few at a time.
- **Board**: a Pico 2 drawn in SVG. A pin is highlighted once the program
  configures it, and gets a line in the list next to the drawing (mode,
  level, duty %).
  - Outputs: the pad's brightness is the share of the frame the pin was
    high. A fast toggle loop shows about 50 % instead of flickering. With
    *reduce motion* set, the pad shows the percentage instead.
  - Inputs get a **Press** button. Pressing drives the level opposite to
    the pull (pull-up: low), and releasing returns it. The button works
    with a mouse, touch (two fingers can hold two buttons), Space or
    Enter. A separate **Hold** button keeps it pressed. An input without
    a pull is a two-position switch.
  - The onboard LED is GP25, next to the USB connector.

`examples/button.raku` uses GP15 with a pull-up: press GP15's button
while the LED blinks.

## How it differs from a Pico 2

The same crates run, so the language, the messages and the limits are the
board's (PROFILE.md does not change; the playground is a port, not a
dialect). The differences:

- **Speed.** The VM runs at your computer's speed (about the native host
  build's), far faster than a Pico 2 (a Num `+` there takes 13.4 µs).
  Programs that time themselves or rely on a slow CPU behave differently.
- **`now` granularity and timer resolution.** `hal-fake`'s clock does
  not move inside a slice of 20,000 instructions. In a compute-bound loop
  `now` advances once per slice, and a busy-wait such as `until now > $t {
  }` moves in those steps. Browsers also coarsen `performance.now()`
  (about 100 µs in Chrome and 1 ms in Firefox without cross-origin
  isolation, which a static host cannot turn on), so short sleeps and
  short `now` differences are quantised. A tab that the browser starves
  (hidden, frozen, a sleeping laptop) catches up at most 1 s. The rest of
  the gap is skipped, and the status line says `clock paused N s`.
- **Compile-time code cannot be interrupted.** On a board, Ctrl-C ends
  `BEGIN { loop { } }` and keeps the REPL session. In the page the
  compile runs inside one call into the wasm, so Stop cannot reach it.
  After 1 s the page power-cycles the board instead: a new Worker boots
  from the flash mirror with autorun off, and the REPL session is lost.
  The console says `the board did not stop within 1 s (compile-time code
  cannot be interrupted here); it was restarted (safe boot)`.
  Compile-time `sleep` busy-waits in real time.
- **A crash** (a Rust panic or another wasm trap) power-cycles the board
  the same way: `the board crashed and was restarted (safe boot)`, with
  the panic's message. Autorun is off afterwards, like a board's safe
  boot.
- **Run starts a fresh session**, as `EXEC` of a program and `microraku
  --board FILE` do on a board, so the REPL's variables are gone
  afterwards.
- **The flash lives in the page's memory.** The installed program
  survives Reset, Stop and crashes, but not a reload of the page.
- **The Rust heap is 1 MiB, not 128 KiB.** The page compiles whole
  programs on the board, which a Pico 2 does only line by line in its
  REPL. These spec files need more Rust heap to compile than a Pico 2
  leaves (128 KiB − 12,232 B idle − the 8 KiB compile reserve =
  110,648 B; measured by `just test-wasm` at M8 step 4, bytes above idle):

  | File | Bytes |
  | --- | --- |
  | `t/spec/long-literals.raku` | 210,440 |
  | `t/spec/constant-tables.raku` | 200,736 |
  | `t/spec/gather-take.raku` | 160,442 |
  | `t/spec/int64.raku` | 157,610 |
  | `t/spec/constants.raku` | 144,462 |
  | `t/spec/react.raku` | 140,549 |
  | `t/spec/long-literals-bare.raku` | 139,549 |
  | `t/spec/lazy.raku` | 135,562 |
  | `t/spec/supply.raku` | 132,589 |
  | `t/spec/mmio.raku` | 118,002 |

  They run on a Pico 2 through `microraku --board`, which compiles on the
  host. The other 58 spec files and all the examples fit. Whether the
  page should take the Pico 2's 128 KiB instead (fidelity over these
  programs) is ADR 0017's open question 1.
- **`use`** finds the prelude's modules only (`Test`, `Board`). `use lib`,
  a project's `lib/` and packages need files that the page does not have.
- **Devices**: only what `Board` has, which is `Pin` (outputs, inputs,
  pulls, edges with `.dropped`) and the timers. `repr('MMIO')` reaches
  `hal-fake`'s simulated RP2350 blocks (SIO, `IO_BANK0`, `PADS_BANK0`,
  `TIMER0`) with the Pico 2's access rules. A display, NeoPixels, PWM
  tone or ADC will appear when `Board` gets them.
- **Identity**: the banner says `microraku 0.1.0 on playground`,
  `Board::name()` is `playground` and `Board::chip()` is `rp2350`.

## Size

The wasm is **1,086,557 B** after `wasm-opt`, and **437,841 B**
gzipped (2026-12-04). Both are **over** ADR 0017's design ceilings of
1 MiB and 400 KiB, so `just test-wasm` reports `FAIL wasm:size` and
`FAIL wasm:size-gzip` until the ceilings are raised or the wasm shrinks;
that decision is open.

`budgets.toml` `[wasm]` keeps the size as a ratchet: `just budgets` builds
the wasm itself and measures it. The page's other files add 65 KB
(examples included).

## Tests

`just test-wasm` (docs/testing.md) runs on the wasm under node:

- `t/spec` and the board transcripts;
- the examples;
- the real-time checks;
- the page's own `worker.js` and `control.js` under node's
  `worker_threads`: the scheduler, backpressure, Stop, queued Run, the
  power cycle and the flash mirror;
- the compile peaks.

The spec and transcript parts are also in the gate. Browsers are checked
by hand (ADR 0017 step 7).

## Publishing it

**Publishing is the maintainer's decision; nothing here publishes
anything, and nothing is committed under `.github/`.** Publishing the
site publishes the implementation in a form that can be decompiled: the
compiler, the VM and the prelude's bytecode are all in the wasm. The
build's path check keeps the builder's directories out of it.

| Option | Notes |
| --- | --- |
| Keep it local (`just playground-serve`) | M8's default |
| GitHub Pages | This repository is private. Pages for a private repository needs a paid plan, and the site is public anyway (access control for Pages is an Enterprise Cloud feature). A workflow would need the toolchain (the flake through a Nix action, or rustup + binaryen) and the host build: check out, install Nix, run `nix develop --command just playground`, then upload `target/playground/` with the Pages artifact actions |
| Cloudflare Pages behind Cloudflare Access | Access-controlled hosting ("private but shareable") without GitHub Enterprise; free-tier limits UNVERIFIED |
| Any static host (Netlify, your own server) | Upload `target/playground/`; serve `.wasm` as `application/wasm` |
| A release asset | M10 may ship `microraku-playground-<version>.zip` next to the firmwares |

The site needs no special headers. It does not use `SharedArrayBuffer`, so
no COOP/COEP is needed.
