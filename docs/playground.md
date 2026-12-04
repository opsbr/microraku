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
--always --dirty`, then a 12-digit hash of the site's contents, so two
builds of an edited tree that differ never share a version). Every URL in
the site is relative and carries `?v=<VERSION>`, including the `import`s
between the modules and the Worker's URL. So the directory works under any
path, and after a redeploy a browser never mixes a cached file with a new
one. The build checks that every such URL names a file of the site.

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
| `examples.js` | `examples/*.raku`, except those the page's board cannot run (`# requires: chip rp2040`, or a `max-depth` other than 32) |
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
  program prints `Interrupted`, and the REPL session survives. Stop also
  cancels a Run or Install that has not started yet: nothing runs after a
  Stop.
- **Install** compiles the program and installs it in the board's flash.
  It then runs at power-up (Reset) and when you type `:run`. The console
  says `installed NAME (N bytes)`.
- **Reset**: `:reset`. The board restarts and runs the installed program.
- **Fast-forward**: virtual time. `sleep` and timers jump to their
  deadline, as `microraku FILE` does on the host, so a 10-second blink
  ends at once. Off (the default), the board's clock follows real time.
  Unlike the host, a program that waits for something nothing scheduled
  can bring (a `react` on a pin's edges, `await` of a promise the
  console must keep) waits for the console or a panel button instead of
  ending with `deadlock`.
- **The exit status** of the last program (`exit 0 (finished)`, `exit 130
  (interrupted)`, ...) is shown next to the buttons. A program that a Run
  interrupted does not show its status: the label belongs to the new one.
- **Console**: the board's own REPL. Click the console to type.
  - Enter runs a line. Up and Down recall lines. Ctrl-C interrupts, but
    copies instead when console text is selected. Ctrl-D starts a new
    session, and Ctrl-U erases the line. On a non-Latin keyboard layout
    these Ctrl keys work by the key's position. A paste is sent as typed
    bytes; the board's input queue takes 64 KiB at a time, and the console
    says how many bytes of a larger paste it dropped (the line editor
    refuses a line that long anyway).
  - `:help` lists the REPL's commands.
  - Typing goes through a hidden text field, so phone keyboards and IME
    input (Japanese, ...) work.
  - The console keeps the last 5,000 lines, and wraps a line at 4,096
    columns. It renders at most 128 KiB of output per animation frame;
    the board waits for it (backpressure), so a `say` flood runs at the
    console's speed and loses nothing. Lines are kept 64 to an element,
    and those off screen are not laid out, so a flood leaves the page
    responsive.
  - Output thrown away by Stop or Run may have ended the line on screen:
    what the board prints next (`^C`, `Interrupted`) starts on a line of
    its own.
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
  (hidden, frozen, a sleeping laptop) while the program waits for a timer
  catches up at most 1 s past the time the timer was due. The rest of the
  gap is skipped, and the status line says `clock paused N s`. A wait
  that ends on time (`sleep 4`, `Supply.interval(3)`) skips nothing. A board that waited for input only (the
  REPL prompt, a `react` on a button) just moves its clock on: nothing
  was due. Reset starts the new board's clock at 0.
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
  the panic's message, or `out of Rust heap (N bytes requested, ...)`
  when an allocation failed. What the board printed before the crash
  stays on the console. Autorun is off afterwards, like a board's safe
  boot. The exit label next to Run says `crashed (board restarted)`
  (`stopped (board restarted)` after a Stop's power cycle), and the
  status line keeps the notice next to "Ready". A board that crashes
  again within 5 s of coming up, four times in a row, is not restarted
  again: the page says to reload it.
- **Programs too large for the board** get a message, not a crash: a
  program whose compile does not fit the Rust heap gets the board's `Out
  of memory while compiling` report (exit 1), and one whose text does not
  even fit (megabytes) a note that the board has no room for it.
- **Run starts a fresh session**, as `EXEC` of a program and `microraku
  --board FILE` do on a board, so the REPL's variables are gone
  afterwards.
- **The flash lives in the page's memory.** The installed program
  survives Reset, Stop and crashes, but not a reload of the page.
- **The Rust heap is 1 MiB, not 128 KiB.** The page compiles whole
  programs on the board, which a Pico 2 does only line by line in its
  REPL. The page's board uses 13,600 B of it at the prompt (the Pico 2:
  12,232 B). These spec files need more Rust heap to compile than a
  Pico 2 leaves (128 KiB − 12,232 B idle − the 8 KiB compile reserve =
  110,648 B; measured by `just test-wasm`, bytes above idle, the source's
  buffer included; 2026-12-04, after the review fixes stopped copying the
  source):

  | File | Bytes |
  | --- | --- |
  | `t/spec/long-literals.raku` | 197,146 |
  | `t/spec/constant-tables.raku` | 193,841 |
  | `t/spec/gather-take.raku` | 152,693 |
  | `t/spec/int64.raku` | 148,423 |
  | `t/spec/constants.raku` | 138,017 |
  | `t/spec/react.raku` | 133,814 |
  | `t/spec/lazy.raku` | 129,328 |
  | `t/spec/long-literals-bare.raku` | 128,400 |
  | `t/spec/supply.raku` | 126,118 |

  They run on a Pico 2 through `microraku --board`, which compiles on the
  host. The other 55 spec files and all 4 examples fit (59 of the 68
  programs measured). Whether the page should take the Pico 2's 128 KiB
  instead (fidelity over these programs) is ADR 0017's open question 1.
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

The wasm is **1,087,936 B** after `wasm-opt`, and **438,429 B**
gzipped (2026-12-04, after the M8 review fixes), under ADR 0017's
design ceilings of **1,179,648 B (1.125 MiB) and 471,040 B (460 KiB)**,
which `just test-wasm` checks (`FAIL wasm:size`, `FAIL wasm:size-gzip`
above them). The first ceilings, 1,048,576 B and 409,600 B, were raised
on 2026-12-04 (ADR 0017's M8 status notes): the wasm was 39,360 B raw
and 28,829 B gzipped over them because the language core grew in M6-M7
(the firmwares 11-12 %, and wasm code is 1.8-2.6× Thumb code), not
because of the playground. The options that were weighed:

| Option | Raw | gzip | Gets under the old ceilings? |
| --- | --- | --- | --- |
| Raise the ceilings (chosen: 1.125 MiB and 460 KiB) | — | — | — |
| Leave the test exports out of the site's build (the event-script parser behind `mr_load_events`, measured at step 4) | −18,218 B → about 1,069,700 B | −6,557 B → about 431,900 B | **no**, neither (and `just test-wasm` would test another build) |
| A size pass (`core::fmt` in the compiler's messages, generic instantiations: sorts, `BTreeMap`s) | at least −39,360 B needed | at least −28,829 B needed | only if it finds that much; it would shrink the firmwares too |

The size pass is still planned, before M10's USB drive: the Pico's
768 KiB slot has ~27 KB spare, and the wasm would gain too.

`budgets.toml` `[wasm]` keeps the size as a ratchet: `just budgets` builds
the wasm itself and measures it. The size depends a few hundred bytes on
where the checkout is (the same commit measured 1,086,226–1,086,566 B in
three checkouts, and 570 B apart in two), so `xtask budgets` allows these two keys 1,024 B and
256 B over their budget. The page's other files add 72 KB (examples
included).

## Tests

`just test-wasm` (docs/testing.md) runs on the wasm under node:

- `t/spec` and the board transcripts;
- the examples;
- the real-time checks;
- the page's own `worker.js` and `control.js` under node's
  `worker_threads`: the scheduler, backpressure, Stop, queued Run, the
  power cycle and the flash mirror, large input, long sleeps, Reset,
  fast-forward, crashes; the scheduler's checks also with node's own
  MessageChannel;
- `term.js` against a DOM stub: a `say` flood in chunks, empty lines and
  notes, a half-drawn line after a Stop, wrapping, the per-frame limit,
  the keys;
- `panel.js` against the same stub: Hold, presses, switches, the "no
  pins" line;
- the compile peaks.

The spec and transcript parts are also in the gate. Browsers are checked
by hand (ADR 0017 step 7); on 2026-12-04 the checklist ran headless in
Chromium 158 and Firefox 160 (docs/milestones.md, M8).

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
