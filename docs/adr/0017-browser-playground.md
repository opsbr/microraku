# ADR 0017: Browser playground

Status: Accepted (2026-12-03), after review (see "Review"). Plans
milestone M8 "Playground" of the approved plan (M6 RP2040, M7 Real-time
runtime, M8 Playground, M9 Second port, M10 Distribution;
`docs/milestones.md` still shows the older numbering and is updated in
step 6). Serves as the ADR AGENTS.md requires for a new target and a new
port: it adds the `wasm32-unknown-unknown` target and `ports/wasm`, and
**no new dependency crate**. When implemented it amends ADR 0006 (a port
that is not a chip), ADR 0012 (the board runtime can compile and run or
install a whole program from source, not only REPL lines) and ADR 0005
(`hal-fake` gains per-pin activity counters and a switch that turns its
pin-write log off). The bytecode format, the value tags, the tether
protocol and PROFILE.md's boundary do not change.

## Context

The request (condensed): a playground in the browser, in the spirit of
sago35/picoperl's (https://sago35.github.io/picoperl/): its README
describes the interpreter compiled to wasm with emscripten (~500 KB),
run in a Web Worker so the page never freezes and "stop" kills the
worker, `sleep` through ASYNCIFY, modules embedded, and a "board panel"
that shows the devices the script uses (an SSD1306 on a canvas, WS2812
LEDs, PWM/tone through a Web Audio square wave, HID keys, GPIO/encoder/ADC
inputs as buttons, wheels and sliders), built and published by a GitHub
Pages workflow on every push. (The picoperl figures are from its README
as relayed in the request; not checked here, UNVERIFIED.)

Decide: the wasm target and the JS glue (wasm-bindgen or hand-written),
the port crate and its HAL, how `sleep`, `await` and `react` work without
ASYNCIFY, stop and reset, the virtual board panel, what of PROFILE.md
works there, the size budget, testing, where the page is built and where
it is hosted. The repository is **private**: GitHub Pages on a private
repository needs a paid plan and makes the site public, so publishing is
the user's decision; this ADR produces a static site directory and a
recipe and leaves publishing as a step for the user.

What MicroRaku has (at 58b6bc3, M6 step 4): the core crates are
`no_std` + `alloc`; the VM runs in slices (`Vm::run(hal, budget)` returns
`Yielded`, `Done`, `Error` or `NeedsEvent`, and the port waits for
`vm.next_deadline()`; the VM itself never blocks, ADR 0008); the shared
board runtime (`board-runtime`, `no_std` + `alloc`) owns the VM's life
cycle, the plain console with the standalone REPL (the compiler on the
board, ADR 0012), the tether server and the program store, behind a
`Platform` trait whose `wait` "may return early"; one `Runtime::step`
runs one slice of `Config::slice` = 20,000 instructions
(`runtime.rs:90`); `hal-fake` (std) is the host HAL with a virtual clock
that moves only in `wait_for_event` and `advance_to` (`fake.rs:101`),
injected stimuli (`Action::PinLevel`, ...) and the RP2350 register
blocks with the Pico 2's MMIO access rules; the prelude is compiled on
the host into a blob (`microraku --compile-prelude --blob`) that the
board ports embed.

Constraints: no new dependency crates without an ADR; core crates stay
target-neutral (the port may use `cfg(target_arch)`); every image passes
the verifier; the REPLs print the same transcripts (`t/repl`); the build
must not need node/npm unless the flake has it (it does not today:
`flake.nix` has no `nodejs` and no `binaryen`).

Evidence: throwaway probe crates (not kept; a session scratchpad)
built in detached worktrees at 0cdb029 (author) and 58b6bc3 (review)
with `wasm32-unknown-unknown` added to the worktree's
`rust-toolchain.toml` and `pkgs.binaryen` (133) to its `flake.nix`. Method,
so the numbers can be reproduced: a cdylib over the named crates with
the root `release` profile, `wasm-opt` with the command of D8, `gzip -9n`
and `brotli -q 11` for the compressed sizes, and three node drivers (run
a program, type REPL lines, type a transcript and diff it), the seed of
step 4's tools. Node was v26.12.1 from the user's profile for the
author's runs; the review re-ran transcripts and the benchmark on the
flake's node 24.22.2. Labels: **measured**, **ESTIMATE**,
**UNVERIFIED**.

## Measurements this ADR relies on

| Item | Value | Basis |
| --- | --- | --- |
| Core crates on `wasm32-unknown-unknown` | `cargo check` and `cargo build --release` of all 8: no code change, no warning (cold check 1.2 s at 58b6bc3); `hal-fake` checks too (std on this target), and so do `port-common` and `board-runtime` (with `standalone-repl`) | measured |
| Probe V0: VM + builtins, runs precompiled images, no compiler | 418,709 B; after `wasm-opt -Oz` 357,310 B; gzip -9 147,615 B; brotli -q 11 124,223 B | measured at 0cdb029 |
| Probe V1: V0 + parser + compiler + prelude compiled from source at boot, a 60-line HAL over JS imports | 957,001 B; `-Oz` 829,569 B (code 708,861, data 117,240); gzip 321,306 B; brotli 264,625 B | measured at 0cdb029 |
| Probe V2: V1 with `hal-fake` as the HAL | 985,560 B; `-Oz` 854,924 B; gzip 331,219 B; brotli 272,997 B | measured at 0cdb029 (`hal-fake` costs ~25 KB, ~10 KB gzip) |
| Probe V3: `board-runtime` (standalone REPL) + `hal-fake` + `SimFlash`, prelude from a blob | at 0cdb029: 1,002,293 B; `-Oz` 862,031 B (code 775,744, data 82,628); gzip 343,902 B; brotli 282,323 B. **At 58b6bc3: 1,029,311 B; `-Oz` 885,965 B; gzip 351,865 B** (M6 step 4 alone added ~24 KB) | measured (the review re-ran `wasm-opt` on the 0cdb029 file and got 862,031 B again) |
| Parser + compiler in wasm | ≈ 430 KB of V1's 830 KB (V1 − V0 − the 44 KB prelude source) | ESTIMATE from the above; on Thumb they are ~230 KB (ADR 0012) |
| Prelude blob | 61,216 B (gzip 26,656 B) | measured at 0cdb029 |
| `wasm-opt -Oz` on a `strip = true` build | binaryen 133 cannot detect the features (the `target_features` section is stripped): 1,539 validator errors ("memory.copy/fill require bulk memory"); with the features named explicitly it validates (862,031 B) | measured by the review |
| Absolute paths in the wasm | 56 source paths of the build's checkout (panic `Location` strings), 7,966 B raw; std's paths are already `/rustc/<hash>/` | measured by the review on V3 |
| wasm imports and exports | V3 imports only `env.js_now_us` and `env.js_write`; no WASI, no wasm-bindgen | measured (`WebAssembly.Module.imports`) |
| Memory layout | `__data_end` = 1,135,097: rustc's default 1 MiB shadow stack comes first (`--stack-first`), data after it; 1,179,648 B of linear memory at instantiation, 2,293,760 B after booting V1 | measured |
| Build time | cold `cargo build --release --target wasm32-unknown-unknown` of V3 into an empty target dir: 7.2 s; host `cargo test` of the same crate 2.6 s (16 cores, no sccache) | measured by the review |
| Boot | instantiate 5.7–8.7 ms; V1 boot with the prelude compiled in wasm 33–47 ms; V3 boot from the blob 6.5 ms (node, no download) | measured |
| Speed | `bench.raku` (2M-iteration loop, `fib(22)`, a 2,000-element map/grep): 330–366 ms in wasm on node 26 vs 320–470 ms for the native `microraku` built with the same `release` profile (`opt-level = "z"`); 195 ms on node 24.22.2 in the review's run | measured; browsers UNVERIFIED |
| Sleeping without ASYNCIFY | V2: six `sleep 0.1` toggles, a 200,000-iteration loop and a 4-tick `react` on `Supply.interval(0.05)`: 780 ms of wall time, 26.7 ms busy, 85 slices | measured |
| The board REPL in wasm | V3's standalone REPL: every `t/repl` transcript that targets the board and has no control key prints **byte for byte** (16 files: begin, board, commands, errors, lexicals, limits, mmio, multiline, nesting, programs, programs-dense, react, regex, run-none, use, values); `keys.txt` and `run-blink.txt` were not typed (the probe's driver has no Ctrl-C/D); the review re-ran values, lexicals, react and errors on node 24.22.2: all equal | measured |
| `t/spec` in wasm | V2, real-time clock, the 55 top-level files: 52 pass; `board-pins` and `mmio-map` need their `.events` scripts (the probe loads none), `test-module` prints its expected TODO `not ok`. `t/spec` has **58** files: the 3 under `t/spec/modules/` need `lib/` and `microraku.lock`; `board-pins` needs `--event-queue 8`, `react-release` `--heap-limit 327680`; every spec image is ≤ 16,604 B, under the 32 KiB RAM-image limit. 55 files serially in real time: 11.9 s | measured |
| MMIO | V2: a `repr('MMIO')` store to SIO's `GPIO_OUT_XOR` works, a store outside the allow-list is an `X::MMIO` | measured |
| Floods on the host (release `microraku`) | `for ^2000000 { $p.toggle }`: 0.47 s (≈ 4.2 M pin writes/s; `hal-fake` keeps a 16-B `PinWrite` per write whether or not tracing is on, `fake.rs:661-668`), and `now - $t0` = 0 afterwards (the clock does not move inside a run); `for ^1000000 { say "line $_" }`: 11,888,890 B in 0.485 s (≈ 24 MB/s) | measured by the review |
| Flake download | nodejs closure 200.6 MiB (the lock resolves 24.22.x), binaryen-133 83.7 MiB, the wasm32 rust-std 1.90.0 86 MB | measured by the review |

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | What runs in the page | **A board in a tab**: the shared `board-runtime` (standalone REPL, program store, Ctrl-C, exit statuses) with `hal-fake` as its HAL, in a new port `ports/wasm`; the editor's Run and Install go through new runtime entry points that compile a whole program on the board | V3 at HEAD: 886 KB after `wasm-opt`, 352 KB gzip; board transcripts byte for byte |
| D2 | Target and glue | `wasm32-unknown-unknown` with std, a hand-written C ABI (15 exports + 3 test exports, 2 imports) and ~200 lines of JS glue; no wasm-bindgen, no emscripten, no new crate | V3 imports 2 functions |
| D3 | `sleep`, `await`, `react` | No ASYNCIFY: the port's `Platform::wait` never blocks, it records the wake-up time and returns; one scheduler in the Worker runs `Runtime::step` for ≤ 8 ms, then yields through a MessageChannel and comes back at the wake-up time or on a message; output has backpressure | 780 ms wall, 27 ms busy for the sleep/react probe |
| D4 | Time | `hal-fake`'s virtual clock pegged to `performance.now()` between slices in the page, catch-up capped at 1 s; pure virtual time for tests and a fast-forward switch; no throttling to the Pico 2's speed | wasm ≈ native host speed |
| D5 | Stop and reset | Stop = Ctrl-C on the console (the board's own interrupt), answered by `stopped`; without an answer within 1 s the page power-cycles (new Worker from the compiled module, reboot from the mirrored flash with autorun off); Run = stop then run, a fresh session as `EXEC` on the board; Reset = `:reset` | — |
| D6 | Board panel | A Pico 2 drawn in SVG: the pins the program configures appear; outputs show their duty (time high per frame, from per-pin activity counters, no log), inputs are native buttons; the LED is GP25; keyboard, screen-reader, touch and IME work; no display, audio or I2C/SPI devices until `Board` has them | `Board` has `Pin` only |
| D7 | Limits and profile | The Pico 2's GC heap (320 KiB, a static), `max_depth` 32 and RAM-image limit; a 1 MiB guarded Rust heap that counts only the Rust heap; everything In/Simplified in PROFILE.md works as on the board, with `use` finding the prelude's modules only | Rust heap 1 MiB (ESTIMATE; peak measured in step 4) |
| D8 | Size | Budgets `playground_wasm_bytes` and `playground_wasm_gzip_bytes` built and measured by `xtask budgets` itself, ceilings 1.125 MiB and 460 KiB (1 MiB and 400 KiB until 2026-12-04); no cargo `strip`, `wasm-opt` with named features and path remapping; `binaryen` in the flake | ≈ 906 KB / ≈ 360 KB expected (ESTIMATE) |
| D9 | Testing | `just check` checks the core crates and `ports/wasm` for wasm32; `just unit` runs the port's host tests; `just test-wasm` (own entry, `xtask test-wasm`) runs `t/spec` through `tools/run-host --bin`, the board transcripts through `tether::transcript::run_board`, the examples and the real-time and flood checks under node (flake, test runtime only); joins `test-host` if it runs in ≤ 20 s warm; browsers checked by hand | — |
| D10 | Build and hosting | `just playground` writes a static site to `target/playground/` (cache-busted URLs, no external requests); `just playground-serve` serves it on 127.0.0.1; publishing is the user's step, the options and what publishing discloses documented | no network requests besides the site's own files |

## D1. A board in a tab

### Options

| Option | For | Against |
| --- | --- | --- |
| **(a) The board runtime in wasm** (chosen): `board-runtime` + `hal-fake` + an in-memory flash, the editor's Run/Install through new runtime entry points | the page *is* a board: banner, standalone REPL, `:help`, Ctrl-C, Ctrl-D, history, END phasers, exit statuses, deadlock message, install and autorun after reset, out of memory as on the board; the board's transcripts already print byte for byte (measured); boot from the prelude blob in 6.5 ms; one more consumer of the code the firmwares run, so a page bug is usually a board bug | small API additions in `board-runtime` (below); the program compile uses the board's compile path (`max_depth` 32, `use` sees prelude modules only) |
| (b) A host-like crate (`port-host` without std I/O): VM + compiler + `hal-fake`, its own run loop and REPL | simplest code (V1/V2 probes are ~250 lines); the host's semantics exactly | a third REPL implementation to keep in step with the transcripts; Ctrl-C, END phasers, exit codes, the deadlock message and the REPL's value display re-done in the port; boot compiles the prelude (33–47 ms) or needs the blob anyway; `port-host`'s REPL is std/terminal code and `modules` needs a filesystem |
| (c) The board runtime plus a tether client in the page (the page speaks the tether protocol to the runtime over the in-memory link, as `microraku --board` does) | the most faithful "host + board" pair; programs compiled host-side with no board limits | `crates/tether` is std and serial-port oriented; the page would have to decode framed output and switch the console between plain and framed modes; much more code for no user-visible gain |

The size difference between (a) and (b) is small (V3 862 KB vs V2 855
KB after `wasm-opt` at 0cdb029: the runtime costs about what the prelude
source saves), so the decision rests on behaviour: (a) gives the user
exactly the console a Pico 2 gives, which is what a playground for a
board language should teach.

### The port

```text
ports/wasm/                 a separate workspace, like the other ports (ADR 0006)
  Cargo.toml                crate `microraku-wasm`, crate-type cdylib (+ rlib for the
                            host tests); deps by path: bytecode, gc, hal, vm-core,
                            builtins, parser, compiler, hal-fake, port-common,
                            board-runtime (`std` on non-wasm targets, for the
                            thread-local stack guard); critical-section with its
                            `std` feature (already used by the ports); its own
                            [profile.release]: a full copy of the root's (lto,
                            opt-level "z", panic "abort", codegen-units 1,
                            debug false), no `strip` (D8)
  build.rs                  the prelude blob, found as ports/rp2's build.rs finds it
                            (MICRORAKU_PRELUDE / MICRORAKU_BIN / the newest host build;
                            MICRORAKU_PRELUDE=none for `cargo check` and host tests)
  src/lib.rs                the exports (D2), the panic hook, the one global `Port`
                            (wasm32 only; tests build their own `Port`)
  src/platform.rs           `Platform` for the page: `Hal = FakeHal`, `Transport` = an
                            input queue and an output buffer drained after every
                            slice; `Flash` = `MemFlash`; `wait` never blocks (D3)
  src/flash.rs              `MemFlash`: NOR semantics over a static 1 MiB region (set
                            to 0xFF at boot), each erase/program logged for the
                            page's mirror (D5)
  src/panel.rs              per-pin duty from `hal-fake`'s activity counters and the
                            slices' real-time spans (D6); host unit tests
  web/                      index.html, style.css, main.js (page), worker.js (the loop),
                            term.js (console), panel.js (board), editor.js; vanilla JS
                            modules, no build step, no third-party code
```

The JS imports are `cfg(target_arch = "wasm32")`; on the host they are
stubs, so `cargo test` in `ports/wasm` runs the port's logic (as
`rp2-logic` is tested on the host). The `#[global_allocator]` (D7) is
`cfg(target_arch = "wasm32")` too, so the host tests do not share a
guarded heap. Host tests get the prelude as `board-runtime`'s `sim`
tests do and never touch a process-wide `Port`. `board-runtime` builds
without its `sim` feature (that one needs threads and Unix sockets).

The board's identity: `BoardInfo { name: "playground", .. }` (banner
"microraku 0.1.0 on playground"); `Board::chip()` is `rp2350` and
`Board::name()` `playground` when ADR 0014 D6's natives land (M6 step
6): `hal-fake` simulates the RP2350's registers, and ADR 0014 names the
chip by the register map a program sees; a program can tell the page
from the host (`sim`). `Pin.new('LED')` resolves to 25, as on the host.

### Runtime entry points (amends ADR 0012)

Behind `standalone-repl` (they need the compiler, which a tethered-only
board does not have):

* `Runtime::run_source(name, src) -> Result<(), String>`: compiles `src`
  as a `Program` unit in a fresh session (its own VM with the prelude,
  exactly as `EXEC` of a program opens one, `runtime.rs` `exec` →
  `new_session`), with the board's `max_depth`, heap guard and stack
  floor, `BEGIN` and `constant` evaluated in that VM with MMIO refused
  (as `BoardEval` does for lines); refuses an image larger than
  `Config::max_ram_image` with the message `EXEC` of a RAM image gives;
  then starts it as a job of kind `Program`. A compile error prints the
  host's `===SORRY!===` report on the console and sets the exit status 1.
  Refused while a job runs (the Worker queues it, D5).
* `Runtime::install_source(name, src) -> Result<(), String>`: the same
  compile, then the install path of `LOAD_BEGIN` with the install target
  (spare slot, verify, header flip, `install_headroom`), so `:run` and the
  next boot's autorun run it.
* `Runtime::take_outcome() -> Option<(u8, u8)>`: the exit status and
  outcome code of the last finished job (the values `microraku --board`
  receives in framed mode), so the page can show "exit 0".
* `Runtime::busy() -> bool`: a job or a REPL compile is in progress (the
  Stop handshake and the queued Run need it).

These are useful on a real board too: M10's USB-drive workflow (a
`main.raku` copied to the board) needs exactly "compile a program on the
board and install it". They add code only where `standalone-repl` is on.
Their flash cost on the Pico 2 is UNVERIFIED (ESTIMATE < 2 KB: the
compile path and the install path exist; this joins them); step 2
measures it with the `[flash]` budgets, and if it is above 4 KB the two
compile entry points move behind their own feature (`source-programs`),
on in `ports/wasm` and off in the firmwares until M10 needs them.

## D2. Target and JS glue

### Options

| Option | For | Against |
| --- | --- | --- |
| **`wasm32-unknown-unknown`, std, hand-written glue** (chosen) | the core crates build unchanged (measured); std gives `hal-fake` (std) and an allocator (dlmalloc) for free; the boundary is ~15 functions of integers and byte buffers, so the glue is ~200 lines of JS and no generated code; no new crate, no CLI whose version must match a crate | strings cross as (pointer, length) by hand; a panic is a wasm `unreachable` trap the page must catch (it power-cycles, D5); std's stderr is a no-op on this target, so the port installs a panic hook (below) |
| wasm-bindgen (+ js-sys/web-sys) | typed bindings, strings and closures, DOM access from Rust | new crates (wasm-bindgen with its proc-macro chain: syn, quote; AGENTS.md discourages heavy proc-macros and every crate needs an ADR); `wasm-bindgen-cli` must match the crate version exactly and is not in the flake; we need none of the DOM in Rust (the Worker has no DOM anyway) |
| emscripten (`wasm32-unknown-emscripten`) | picoperl's route; ASYNCIFY for blocking code; a C runtime | a C toolchain (emsdk) for a pure-Rust codebase; ASYNCIFY instruments the code and grows it (size and speed cost UNVERIFIED for us); we need neither, because the VM already returns instead of blocking (D3) |
| `wasm32v1-none` (`no_std`, MVP features) | the oldest browsers | no std: `hal-fake` does not build, the port needs its own allocator; every current browser supports the post-MVP features rustc 1.90 emits by default |
| WASI (`wasm32-wasip1`) | runs in wasmtime/node's WASI | browsers need a WASI shim; nothing in the page uses files or clocks through WASI |

### The ABI

Exports (C ABI, `#[no_mangle] extern "C"`; buffers are allocated by
`mr_alloc` and freed by `mr_free`):

| Export | Does |
| --- | --- |
| `mr_abi() -> i32` | the ABI version; `worker.js` refuses a wasm whose version differs from its own |
| `mr_alloc(len) -> ptr`, `mr_free(ptr, len)` | buffers for strings and flash images |
| `mr_boot(flash_ptr, flash_len, autorun) -> i32` | builds the parts (the static GC region, `MemFlash` from the given bytes or a fresh flash with the embedded prelude blob, `FakeHal` with tracing and the pin log off and its clock at `js_now_us()`), `Runtime::new` |
| `mr_input(ptr, len)` | console bytes from the page (keys, paste, Ctrl-C = 0x03) |
| `mr_step(budget_ms) -> i32` | runs `Runtime::step` until it returns `Idle` or `budget_ms` passed, pegging the clock (D4) and draining output through `js_write` after every slice: 0 more to do, 1 idle, 2 reset requested |
| `mr_wake_in_us() -> f64` | the recorded wake-up time minus now; −1 when only input can wake it |
| `mr_busy() -> i32` | `Runtime::busy()` |
| `mr_run(ptr, len) -> i32`, `mr_install(ptr, len) -> i32` | `run_source` / `install_source` of the editor's text |
| `mr_outcome() -> i32` | `take_outcome()` packed (−1: none) |
| `mr_pins(ptr) -> i32` | the panel snapshot (D6: mode, pull, level, duty per pin) into a fixed 30-entry record buffer |
| `mr_pin_input(pin, level)` | a button: `hal.inject(Action::PinLevel { .. })` at the current time |
| `mr_set_clock(mode)` | 0 real time, 1 virtual (D4) |
| `mr_flash_log(ptr, cap) -> i32` | erase/program operations since the last call, for the mirror (D5) |

Test exports (small, always present, used by `tools/microraku-wasm`):
`mr_config(event_queue, gc_heap) -> i32` (before `mr_boot`; the GC heap
can only shrink the static 320 KiB region), `mr_load_events(ptr, len) ->
i32` (`Script::parse` and `hal.load_script`; `Script::from_file` needs a
filesystem) and `mr_rust_heap_peak() -> i32` (the guarded heap's peak,
for the flood and compile-peak checks).

Imports (`env`): `js_now_us() -> f64` (`performance.now() * 1000`) and
`js_write(fd, ptr, len)` (console bytes to the page; fd 2 for the panic
hook). Both are required at instantiation; there is no optional import.

The panic hook (`std::panic::set_hook`) writes the panic message through
`js_write(2, ..)` before the abort, so the crash notice of D5 can include
it (`core::fmt` is already in the binary).

The ABI is internal: the page and the wasm are always built together
(`just playground`).

## D3. Sleeping, awaiting and reacting without ASYNCIFY

The VM never blocks: when every coroutine is parked it returns
`NeedsEvent`, and the port waits (ADR 0008). On a board, `Platform::wait`
executes WFI. In the page it must not block the Worker, or input
(Ctrl-C, a button) could never arrive. So:

* `WebPlatform::wait(hal, transport, deadline, wake_on_rx)`: if
  `wake_on_rx` and input is queued, `Wake::Event`; else advance the
  pegged clock (D4), record `wake_at = deadline` and return
  `Wake::Deadline` without waiting. `Platform`'s contract already allows
  an early return. `idle` records "no deadline".
* The Worker has **one scheduler**; every path (the loop itself, a
  timer, a message) goes through `kick()`, so there is never more than
  one pending tick:

  ```text
  kick():   clearTimeout(timer); timer = null
            if !tickQueued: tickQueued = true; channel.port2.postMessage(0)
  channel.port1.onmessage: tickQueued = false; loop()
  loop():
    if unackedOutput > 1 MiB: return            // the page's ack calls kick()
    state = mr_step(8)                          // ≤ 8 ms of work, then back to JS
    post output (≤ 64 KiB per message), the pin snapshot when the page asked for a
      frame, the outcome, `stopped{seq}` when a stop is pending and !mr_busy(),
      and a queued Run when !mr_busy()
    if state == 2: reboot (D5)
    elif state == 0: kick()
    else: w = mr_wake_in_us()
          if w < 0: nothing                     // input will kick
          elif w < 1000: kick()                 // poll below timer resolution
          else: timer = setTimeout(kick, w / 1000)
  onmessage(msg): input / button / run / install / clock / ack → the export, then kick()
  ```

  A timer callback only posts to the MessageChannel and the loop runs in
  the message task, so timers are never nested: HTML's rule that clamps
  a timer set from a timer more than 5 levels deep to 4 ms does not apply
  (`sleep 0.001` keeps 1 ms; browser behaviour UNVERIFIED, checked by
  hand, step 7). Below 1 ms the Worker polls through the channel, which
  busy-yields only during short sleeps and lets input interleave.
* **Output backpressure:** the port's transport accepts everything inside
  a slice (the board runtime's output pump and `wait_for_poll` would
  otherwise spin for `HOST_STALL_US`, 2 s, since JS cannot drain
  mid-step), and `mr_step` hands it to `js_write` after every slice, so
  the wasm holds at most one slice's output. (Amended by the review
  fixes, status notes 2026-12-04: one slice could write megabytes and
  trap the 1 MiB Rust heap; the transport now hands output over at
  64 KiB and a slice and a step end after about 256 KiB.) The Worker forwards it in
  messages of at most 64 KiB and stops stepping while more than 1 MiB is
  unacknowledged by the page; the page acks what it has rendered. A
  `say` flood (≈ 24 MB/s on the host, measured) then runs at the
  terminal's speed instead of flooding the main thread, as a board whose
  host reads slowly waits. A Stop discards the unrendered backlog first.
* What the board runtime does inside one `step` and around waits keeps
  working: the measured probe slept, reacted and answered REPL lines
  this way (D1 measurements).

Two places in `board-runtime` loop on `wait` *inside* one step: `drain_tx`
before a reset (bounded to 100 ms) and compile-time code that sleeps or
loops (`BEGIN { sleep 1 }`, `BEGIN { loop {} }` in a REPL line or a
program). On a board the compile loop pumps input and honours Ctrl-C
every slice (`compile.rs:209-235`), so `BEGIN { loop {} }` prints
`Interrupted` and keeps the REPL session. In the page input cannot
arrive inside a step, so compile-time sleeping busy-waits the Worker in
real time, and compile-time code cannot be interrupted: Stop ends in the
1 s power cycle of D5, which loses the REPL session, and the page then
prints "compile-time code cannot be interrupted here; the board was
restarted". Accepted and listed as a divergence in `docs/playground.md`:
compile-time sleeping and looping are rare, and jumping virtual time
during a compile instead would make `BEGIN { sleep 1 }` differ from the
board in the other direction.

Rejected for blocking: `Atomics.wait` on a `SharedArrayBuffer` would let
`wait` block in the Worker until input, but `SharedArrayBuffer` needs a
cross-origin-isolated page (COOP/COEP headers), which GitHub Pages cannot
set (the usual workaround is a service worker that rewrites responses).

## D4. Time

| Mode | Clock | Used by |
| --- | --- | --- |
| **Real time** (the page's default) | `hal-fake`'s virtual clock pegged to the page's: before each slice and in every `wait`, `hal.advance_to(max(hal.now, min(js_now_us(), due + 1 s)))`, which also fires its timers and scripted stimuli; `due` is `hal.now`, or, after the board blocked, the time it blocked until (its deadline, the HAL's next timer, never for input only), so a wait that ends at its deadline skips nothing (amended 2026-12-04, M8 status notes: `hal.now + 1 s` made `sleep 4` take 10 s) | users: `sleep 0.5` takes half a second, a blink blinks |
| **Virtual** | `hal-fake` as on the host: `wait` jumps the clock to the deadline (`Wake::Exhausted` means deadlock) | `just test-wasm`'s spec run (output equal to `microraku FILE`), and a "fast-forward" switch in the page |

Speed: the VM runs at the host's speed (measured ≈ the native `release`
build), far faster than a Pico 2 (a Num `+` there is 13.4 µs, ADR 0014).
Programs that measure their own speed or rely on a slow CPU behave
differently; the page says "runs at your computer's speed, not the
board's". A throttle calibrated from tier-1 instruction counts is later
work.

Granularity: `hal-fake`'s clock does not move inside a slice (measured:
`now - $t0` = 0 after 2 M toggles on the host), so in real time `now`
inside a compute-bound loop advances once per slice of 20,000
instructions (a fraction of a millisecond at host speed, ESTIMATE), and
a busy-wait such as `until now > $t { }` moves in those steps. Without
cross-origin isolation (impossible here, D3) browsers coarsen
`performance.now()` (about 100 µs in Chrome, about 1 ms in Firefox, per
vendor documentation; UNVERIFIED), so short `now` differences and short
sleeps are quantised in the page, which node-based tests do not show.
Advancing the clock per HAL call by a calibrated cost was rejected: it
would change `hal-fake`'s semantics for every host test.

A Worker that is starved (a background tab, a frozen mobile tab, a
sleeping laptop) catches up at most **1 s** past the time the board was
due to run (its deadline, or the HAL's time when it was not waiting): `run_due`
(`fake.rs:347-380`) costs O(missed ticks × timers), and 8 h with a 1 ms
interval would be ~28.8 M iterations (ESTIMATE). The rest of the gap is
skipped, the page's status line says "clock paused N s while the tab was
hidden" (not the console, whose bytes stay the board's), and the page
also listens for `visibilitychange` and `freeze`. Within the 1 s,
periodic timers fire back to back, as a busy board's would, and the
32-entry event queue drops and counts what does not fit (`.dropped`).

## D5. Stop, run, reset and the flash

* **Stop** (the button, or Ctrl/Cmd+`.`; not Escape, D6): the page
  discards unrendered output and posts `{stop, seq}`; the Worker sends
  Ctrl-C (0x03) on the console, the board's own interrupt: the job stops
  at the next slice, `Interrupted` is printed, the REPL session survives
  (`keys.txt` behaviour). When `mr_busy()` is false the Worker posts
  `stopped{seq}` (at once if nothing ran). If `stopped{seq}` has not
  arrived when a timer finds 1 s passed by `performance.now()` deltas,
  the page **power-cycles**: `worker.terminate()`, a new Worker given the
  already compiled `WebAssembly.Module`, `mr_boot(mirror, autorun =
  false)`. That covers a native that runs long inside one slice,
  compile-time code (D3) and a wasm trap: a Rust panic is `unreachable`;
  the Worker's `onerror` triggers the same power cycle and the console
  prints "the board crashed and was restarted (safe boot)" with the
  panic message from the hook (D2). Autorun is off after a power cycle,
  like the board's safe boot after a crash, so an installed program that
  hangs at start cannot trap the page. A late or janked main thread
  cannot cause a false power cycle: only a missing `stopped` does, and
  an idle Worker answers at once.
* **Run** is one message `{run, src, seq}`: the Worker sends Ctrl-C if
  `mr_busy()`, queues the run and calls `mr_run` once the job has ended
  (the page power-cycles first if that takes over 1 s, then runs). Run
  starts the program in a fresh session, as `EXEC` of a program and
  `microraku --board FILE` do on the board, so the REPL's lexicals are
  gone afterwards; the page's terminal shows a separator line
  (`── run <name> ──`, drawn by the page, not console bytes). Half-typed
  console input is discarded by the Ctrl-C, as on the board.
* **Reset** (button or `:reset`): `Step::Reset`; the port rebuilds the
  runtime from its parts (as the simulator's `into_parts`), autorun on.
* **Flash**: `MemFlash` uses `port_common::layout::SIM` (1 MiB: two
  128 KiB slots, prelude 128 KiB, ...). The page keeps a mirror of it,
  updated from `mr_flash_log` after each loop, so a power cycle keeps the
  installed program, as a real board's flash does. The mirror lives in
  page memory only in M8; keeping it across page reloads (IndexedDB) is
  later work.
* **Module reuse:** `main.js` calls `WebAssembly.compileStreaming` once
  (falling back to `compile(arrayBuffer)` when the server does not send
  `application/wasm`) and posts the `WebAssembly.Module` to every new
  Worker, so a power cycle instantiates (5.7–8.7 ms on node, measured)
  instead of fetching and compiling again.

## D6. The virtual board panel

What a MicroRaku program can touch is what the `Board` module has: `Pin`
(out, in, pulls, `toggle`, `read`, edges with `.dropped`), timers through
`Supply.interval`/`Promise.in`/`sleep`, and `repr('MMIO')` registers.
picoperl's devices (display, NeoPixels, tone, HID, ADC) have no MicroRaku
class yet, so the panel has none of them; each arrives with its `Board`
class (later work, picoperl's list is the backlog).

* **Drawing**: an SVG Pico 2 (40 castellated pads, GP0–GP28 named as on
  the board, the onboard LED next to the USB connector). A pin appears
  highlighted once the program configures it (`hal-fake`'s `pin_mode`),
  as picoperl shows only the devices a script uses. Each configured pin
  also has a text readout (mode, level, duty %), so no state is shown by
  colour or brightness alone.
* **Outputs, without a log** (amends ADR 0005): `hal-fake`'s pin-write
  log grows by 16 B per write whether or not tracing is on; at ≈ 4.2 M
  writes/s (measured) a `loop { $led.toggle }` would add ~540 KB per 8 ms
  step and exhaust the Rust heap. So `FakeConfig` gains `pin_log: bool`
  (default on: the host's `--trace-pins` keeps reading `pin_writes()`;
  off in the page) and `hal-fake` keeps per-pin counters (`writes`,
  `high_writes`), O(pins) memory and no allocation per write, read and
  reset with `take_pin_activity()`. Since the clock is frozen inside a
  slice, all writes of a slice share one time stamp, so durations cannot
  come from time stamps. After every slice the port's `panel.rs` takes
  the counters and, for each pin, spreads its k writes evenly over the
  slice's real-time span [t₀, t₁]: high time += (t₀ − previous t₁) ×
  level before, + (t₁ − t₀) × (level before + high writes) / (k + 1); the
  idle time between slices holds the level. The snapshot reports duty =
  high time / frame time and resets per frame. A `loop { $p.high; $p.low
  }` then shows ≈ 50 % and dims instead of flickering, a slow blink shows
  0 % and 100 %, and MMIO writes (`GPIO_OUT_XOR`, ...) reach the same
  counters (`fake.rs:734`, `:754` call `write_output`), so
  `examples/mmio-blink.raku` blinks the LED. Under
  `prefers-reduced-motion` the pad shows the duty % instead of animating
  brightness.
* **Inputs**: a configured input is a native `<button>` labelled like
  "GP15 input, pull-up, released": pressed drives the level opposite to
  its pull (pull-up: low), released returns it to the pull's level;
  without a pull it is a two-position switch. Pointer events with
  `setPointerCapture` and `touch-action: none` (two fingers can hold two
  buttons); Space or Enter keydown presses and keyup releases; a separate
  latch control (`aria-pressed`) replaces shift-click. Each change is
  `Action::PinLevel` at the current clock, so the edge, its time stamp,
  the queue and `.dropped` follow `hal-fake`'s rules, the same as an
  `--events` script on the host.
* **MMIO**: `hal-fake`'s RP2350 blocks (SIO, `IO_BANK0`, `PADS_BANK0`,
  `TIMER0`) with the Pico 2's access rules; anything else is an `X::MMIO`
  (measured). The panel adds nothing here.
* **Console**: `term.js`, a small terminal for what the board's console
  emits (UTF-8 text, `\r`, `\n`, and `\b \b` for erasing). Input goes
  through a visually hidden `<textarea>` (xterm.js's approach), so soft
  keyboards open on phones and IME composition works: `compositionend`
  and `input` data go to the board as UTF-8 (its line editor handles
  UTF-8, `ports/common/src/line.rs`), `keydown` only for control keys
  (Enter `\r`, Backspace 0x7f, Up/Down `ESC [ A`/`ESC [ B`, Ctrl-D 0x04
  with `preventDefault`). Ctrl-C copies when output is selected and sends
  0x03 otherwise. Paste goes as bytes. Rendering happens at most once per
  animation frame; scrollback keeps the last 5,000 lines and drops the
  oldest. The output region is `role="log"` with announcements of
  completed lines rate-limited. No xterm.js.
* **Editor**: a `<textarea>` with a line-number gutter and Ctrl-Enter =
  Run. Tab inserts spaces only while tab capture is on; Ctrl+M toggles
  it (as on GitHub) and Esc then Tab leaves the editor, so there is no
  keyboard trap (WCAG 2.1.2). An examples menu built from
  `examples/*.raku`; buttons Run, Stop, Install, Reset, a fast-forward
  switch and the exit status of the last run. No CodeMirror/Monaco
  (third-party code from a CDN would be the site's only external
  request); highlighting is later.
* **Layout**: the editor, the console and the panel stack at phone
  width.

## D7. Limits and what of PROFILE.md works

| | Playground | Pico 2 | Host |
| --- | --- | --- | --- |
| GC heap | 320 KiB (a static region) | 320 KiB | 400 KiB default |
| `max_depth` | 32 | 32 | 48 |
| RAM image (Run) | 32 KiB (`max_ram_image`) | 32 KiB | none |
| Rust heap | `GuardedHeap<System>` with 1 MiB (ESTIMATE) | 128 KiB | unbounded |
| Flash | 1 MiB `layout::SIM` (a static region) | 4 MiB | none |
| Stack | 1 MiB shadow stack (`stack_free` from a local's address: the stack is first in linear memory, measured) and the engine's own call stack | ~49.6 KiB | 8 MiB |
| `use` | prelude modules (`Test`, `Board`, and those M7 adds) | the same, plus the installed program's | `use lib`, `-I`, `lib/`, packages |

**The Rust heap counts only the Rust heap.** `board_runtime::heap`
counts every allocation, before or after `init` (`heap.rs:90`, `:131`),
so a GC region and a flash built with `vec!` or `Box::leak` (as the
probe and `sim.rs:434` do) would use 1.3 MiB of a 1 MiB limit before any
program ran, and the next allocation outside a compile would abort. The
GC region and the flash are therefore zero-initialised statics, as the
rp2 port's are (`ports/rp2/src/heap.rs`); in wasm they cost no file
size (linear memory at instantiation grows by ~1.3 MiB). The page's
output buffers and the console are bounded by D3's backpressure and the
pin log is off (D6), so what remains on the Rust heap is what the board
has there plus whole-program compiles.

The Rust heap is larger than the Pico 2's because the page compiles
whole programs on it (D1), which no board does today; the REPL's heap
guard and `repl_heap_reserve` keep working against that size. Step 4
records the guarded heap's peak while compiling every example and spec
file (`mr_rust_heap_peak`); if every one fits the Pico 2's contract
(128 KiB minus the idle use and the reserve), the playground takes the
Pico 2's 128 KiB so out-of-memory behaviour matches exactly; otherwise
it keeps 1 MiB and `docs/playground.md` lists the programs a Pico 2
could not compile on the board (they still run there through
`microraku --board`, which compiles on the host).

Everything In and Simplified in PROFILE.md behaves as on the board,
since the same crates run: subs, classes, roles, multis, natives, MMIO
(the RP2350's simulated blocks), arrays/hashes, junctions, exceptions,
Failure, gather/take, start/await, react/whenever, regexes when they
land, BEGIN/constant (evaluated in the page's VM), Num as IEEE f64 (as
the host and the Pico 2; not the RP2040's ROM rounding). Modules: `use
Test` and `use Board` only; `use lib`, project `lib/` and packages need
files the page does not have (multi-file tabs are later work). `now` and
`Instant` count from the page's boot, as `hal-fake` does on the host.
Nothing outside the profile is added, so PROFILE.md does not change; it
gains no row (the playground is a port, not a dialect).

## D8. Size

Expected size of the real port: V3 at 58b6bc3 plus the program entry
points, the panel and the ABI, minus the remapped paths: **≈ 906 KB
after `wasm-opt`, ≈ 360 KB gzip** (ESTIMATE: V3's 885,965 / 351,865 B
measured + ~20 KB). Page assets (HTML, CSS, JS) are hand-written and
small (ESTIMATE < 50 KB). For comparison: picoperl ~500 KB (its README,
UNVERIFIED), the Pico 2 firmware 640,272 B with its prelude.

* **Build** (`xtask playground`, also used by `test-wasm` and `budgets`):
  `cargo build --release --target wasm32-unknown-unknown` in
  `ports/wasm` with `RUSTFLAGS="--remap-path-prefix=<repo
  root>=microraku --remap-path-prefix=<CARGO_HOME>=cargo"`. Setting
  RUSTFLAGS explicitly also drops the justfile's exported `-C
  linker=clang -C link-arg=-fuse-ld=mold`, which breaks the wasm link
  (`clang: error: invalid linker name in argument '-fuse-ld=mold'`,
  measured by the review; `cargo check` never links, so the gate would
  not notice). Without remapping the wasm carries 56 absolute paths of
  the builder's checkout (measured), which a published site would
  disclose and which make the size depend on where the checkout lives
  (~4 KB raw between the main checkout and a worktree). The build then
  fails if the wasm contains `/home/`, `/tmp/` or `/nix/store/`.
* **Optimise**: no cargo `strip` (it removes the `target_features`
  section that binaryen needs, measured above); then `wasm-opt -Oz
  --enable-bulk-memory --enable-bulk-memory-opt
  --enable-nontrapping-float-to-int --enable-sign-ext
  --enable-mutable-globals --enable-multivalue --enable-reference-types
  --strip-debug --strip-producers --strip-target-features` (886,589 B
  without the feature flags and 885,965 B with them on V3 at HEAD,
  measured by the review; the flags are named so a stripped input cannot
  break it). Verified with binaryen 133 (the flake's); older versions
  UNVERIFIED. `wasm-opt` saves 13–14 % raw, 4–5 % gzip (measured).
  Outside the flake without `wasm-opt` the site still builds, the recipe
  says the wasm is not optimised, and the budgets are skipped.
* **Budgets** (`budgets.toml`, new `[wasm]` table):
  `playground_wasm_bytes` (after `wasm-opt`) and
  `playground_wasm_gzip_bytes` (`gzip -9n -c`, a subprocess; xtask has
  no deflate code and gains no crate), ratchets from the first build,
  design ceilings **1,179,648 B (1.125 MiB) and 471,040 B (460 KiB)**
  (`xtask`'s `wasm::CEILING_BYTES`, `CEILING_GZIP_BYTES`). `xtask
  budgets` builds the
  wasm itself (≈ 7 s cold, measured) rather than reading the last
  `just playground` output, the stale-artifact failure `[flash]` already
  documents. The first ceilings, 1,048,576 B and 409,600 B, were meant
  to leave ~140 KB raw and ~40 KB gzip for M7 and later language growth
  (ESTIMATE); M6-M7 took more than that, and they were raised on
  2026-12-04 (M8 status notes, "D8's ceilings raised"). Crossing one
  needs a decision (a lazily loaded compiler was considered and
  rejected: the REPL needs the compiler at the first prompt).
* Where the bytes are: VM + builtins ≈ 357 KB, parser + compiler ≈ 430 KB,
  board runtime + `hal-fake` + prelude blob the rest (measured V0, V1, V3
  at 0cdb029). A first size pass, if a ceiling gets close, would look at
  `core::fmt` in the compiler's messages, as ADR 0012 did on Thumb.

## D9. Testing

| Where | What |
| --- | --- |
| `just check` (tier 0, the gate) | `RUSTFLAGS= cargo check` of the core crates for `wasm32-unknown-unknown` (1.2 s cold, measured) and, from step 3, of `ports/wasm` for it with `MICRORAKU_PRELUDE=none` (1.4 s cold, 0.02 s warm for a port-like crate, measured) |
| `just unit` (tier 0, the gate) | `ports/wasm`'s host tests (`board-runtime/std`, `MICRORAKU_PRELUDE=none`, no shared global `Port`): `MemFlash` NOR rules and the mirror log, duty from activity counters (a high/low loop gives 40–60 %, a slow blink 0/100 %), the ABI's packing, the panic hook's message; `hal-fake`'s activity counters and `pin_log = false`; the new `board-runtime` entry points through the host simulator (`sim`): `run_source` equals `EXEC` of the host-compiled image for every `t/qemu` program, `install_source` survives the power-cut tests the install path already has, compile errors and oversized programs |
| `just test-wasm` (its own entry, `xtask test-wasm`; before a commit that touches `ports/wasm`, `board-runtime`, `hal-fake` or `web/`) | builds the release wasm as D8 (and checks size and paths), then under node: **spec**: every `t/spec` file through the existing `tools/run-host --bin tools/microraku-wasm` (xtask spec: `# microraku-args:`, `.events` siblings, TAP, `flaky-tests.txt`, the summary) in virtual time, in parallel; `tools/microraku-wasm` is a node script taking `FILE`, `--events`, `--event-queue` and `--heap-limit` through the test exports; the three `t/spec/modules/**` files are skipped by a checked-in list with the reason (they need `lib/` and `microraku.lock`). **Transcripts**: every board-targeted `t/repl` transcript, typed and pasted, byte for byte, driven by `tether::transcript::run_board` unchanged over a `HostTransport` whose other end is a child `node tools/wasm-console.mjs` (stdin/stdout are the console bytes; it delivers input only between `mr_step` calls, as the page does), so the `targets`, `# installed:`, `# requires:`, paste-limit and Ctrl-C rules are not copied into JS. **Examples**: output equal to the host's. **Real time** (lower bounds, generous upper bounds, e.g. `sleep 0.2` takes 0.2–2 s; listed in `flaky-tests.txt` if they still flake under parallel tiers): a Stop during `loop { }` prints `Interrupted`. **Worker**: `worker.js` under node's `worker_threads` with a 10-line shim: `mr_step` calls during `sleep 1` with 100 injected keys stay ≤ 2 per key plus the wake-up; a 5 s toggle loop keeps `mr_rust_heap_peak` under 256 KiB (ESTIMATE bound) and shows duty 40–60 %; a 1 M-line `say` flood keeps unacknowledged output ≤ 1 MiB. The run time is recorded |
| By hand, at the milestone (step 7) | the page in a current Chrome and Firefox (Safari if one is available): blink, button presses (mouse, touch, keyboard), mmio-blink, Stop of a busy loop, Run during a running job, Install + Reset + autorun, a forced trap, 100 × `sleep 0.001` in under 0.3 s (timer clamping), a `say` flood, a keyboard-only pass, a screen-reader pass, a phone-width layout with the soft keyboard, Japanese IME input at the REPL; recorded in `docs/milestones.md` |

Node joins the flake (`pkgs.nodejs`, 24.x) **as a test runtime only**:
no npm, no packages, no `package.json`; the page needs no build step;
`tools/*.mjs` need node ≥ 20 (ESTIMATE; the probes ran on 24.22.2 and
26.12.1). **Gate membership**: `test-wasm` is not in the gate in M8. Its
cost is a ≈ 7 s cold wasm build (measured; LTO relinks after any core
change) plus the suite (55 files serially in real time took 11.9 s;
virtual time and parallel runs ESTIMATE a few seconds). Step 4 records
the warm run time of the spec and transcript parts; if it is ≤ 20 s,
those parts join `just test-host` when node is on PATH (skipped with a
one-line note otherwise), and the real-time and Worker checks stay
outside. A headless-browser test (Chromium + a driver) is later work: it
would add a browser and a driver to the flake for a page whose logic
`test-wasm` already exercises.

## D10. Build and hosting

* `just playground` (build only; it runs no tests): builds the host
  `microraku` (for the prelude blob), the wasm as D8, then writes
  **`target/playground/`**: `index.html`, `style.css`, `main.js`,
  `worker.js`, `term.js`, `panel.js`, `editor.js`, `microraku.wasm`,
  `examples.js` (the examples as a JS module), `VERSION` (`git describe
  --always --dirty`), and prints the sizes. Relative URLs only, so the
  directory works under any path (GitHub Pages serves a project at
  `/<repo>/`). Every asset URL, including the `import` specifiers between
  the JS modules, carries `?v=<VERSION>`, so a browser never mixes a
  cached `worker.js` with a new wasm after a redeploy; `index.html` has
  `<link rel="modulepreload">` for the modules and a preload for the
  wasm. The logic is a short `xtask playground` (Rust, as `xtask uf2` and
  `pkg-fixtures`), which the recipe calls.
* `just playground-serve`: `python3 -m http.server --bind 127.0.0.1
  --directory target/playground 8000` (python3 is in the flake).
  `file://` cannot load a module Worker or `fetch` the wasm, so a server
  is needed even locally.
* The site makes **no request** besides its own files: no CDN, no
  fonts, no analytics; the programs a user types stay in the tab.
* **Publishing is the user's step** (`docs/playground.md` lists the
  options; nothing is committed under `.github/`). Publishing the site
  publishes the implementation in decompilable form (the compiler, the
  VM and the prelude's bytecode), so the user decides with that stated;
  D8's path check keeps the builder's paths out.

  | Option | Note |
  | --- | --- |
  | Keep it local (`just playground-serve`) | the default of M8 |
  | GitHub Pages | this repository is private: Pages needs a paid plan for a private repository and the site is public anyway (access control for Pages is an Enterprise Cloud feature); a workflow would need the toolchain (the flake via a Nix action, or rustup + binaryen) and the host build; the later-work list keeps a sketch |
  | Cloudflare Pages behind Cloudflare Access | access-controlled hosting ("private but shareable") without GitHub Enterprise; free-tier limits UNVERIFIED |
  | Any static host (Netlify, an own server) | upload `target/playground/`; serve `.wasm` as `application/wasm` |
  | A release asset | M10 Distribution may ship `microraku-playground-<version>.zip` next to the firmwares |

## Implementation plan (M8, in order)

1. **Toolchain.** `wasm32-unknown-unknown` in `rust-toolchain.toml`;
   `pkgs.binaryen` and `pkgs.nodejs` in `flake.nix`; the core-crate
   wasm32 line in `just check` (with `RUSTFLAGS=`). Exit: `just gate`
   passes; `nix develop` has `wasm-opt` (binaryen 133) and node 24.
2. **`hal-fake` and `board-runtime`.** `FakeConfig::pin_log`, per-pin
   activity counters and `take_pin_activity()` (the host's
   `--trace-pins` unchanged); `run_source`, `install_source`,
   `take_outcome`, `busy`, tested through the host simulator. Exit:
   `just gate`; the Pico 2 flash delta of the entry points recorded from
   `[flash]` (above 4 KB: the `source-programs` feature of D1).
3. **`ports/wasm`.** Platform, `MemFlash` and the GC region as statics,
   `GuardedHeap` on wasm32 only, the exports and test exports of D2, the
   panic hook, `build.rs`, `panel.rs`, host tests; the `ports/wasm` line
   in `just check` and its tests in `just unit`. Exit: `just gate`
   passes with the D9 tier-0 rows.
4. **`xtask test-wasm` and `just test-wasm`.** The D8 build (RUSTFLAGS,
   remap, `wasm-opt` command, path check), `tools/microraku-wasm` through
   `tools/run-host --bin` with the modules skip list,
   `tools/wasm-console.mjs` with the transcripts through `run_board`,
   the examples, the real-time checks, the compile-peak measurement of
   D7. Exit: all pass on the flake's node; the run time and the Rust
   heap peak recorded; the gate-membership rule of D9 and the heap rule
   of D7 applied.
5. **`web/` and the site.** `worker.js` (one scheduler, backpressure,
   the stop handshake, queued Run, the catch-up cap), `term.js` (hidden
   textarea input, per-frame rendering, scrollback cap, `role="log"`),
   `panel.js` (SVG, buttons, readouts, reduced motion), `editor.js`;
   `main.js` compiling once and posting the module; `xtask playground`
   (cache-busted relative URLs), `just playground`, `just
   playground-serve`. Exit: the Worker checks of D9 pass under
   `test-wasm`.
6. **Budgets and docs.** `[wasm]` in `budgets.toml` measured by
   `xtask budgets`; `docs/playground.md` (what it is, the divergences
   from the Pico 2: speed, `now` granularity and timer resolution,
   compile-time code not interruptible, Run's fresh session, the Rust
   heap, `use`; publishing options with the disclosure note), a README
   section, AGENTS.md (crate table: `microraku-wasm` in `ports/wasm` may
   depend on the core crates, `hal-fake`, `port-common`,
   `board-runtime`; the `test-wasm` entry command, named as its own
   entry, not a tier number), design.md (the port in the crate and
   toolchain tables), `docs/milestones.md` (the new numbering, M8's exit
   criteria and status). Exit: `just budgets` shows the `[wasm]` rows;
   `just gate` passes.
7. **By-hand browser check** (D9's list); numbers recorded. Exit: the M8
   exit criteria below.

Proposed M8 exit criteria: `just playground` builds `target/playground/`
from a clean checkout in the flake; `just test-wasm` passes (every
`t/spec` file except the three listed module tests, every board
transcript typed and pasted, the examples, the real-time and Worker
checks); the wasm is within the D8 ceilings with its budgets recorded
and contains no absolute paths; in Chrome and Firefox the page runs
`examples/blink.raku` with the LED blinking in real time,
`examples/button.raku` with presses from the panel (mouse, touch and
keyboard), `examples/mmio-blink.raku`, the standalone REPL with history,
IME input and Ctrl-C, Stop of `loop { }`, Run during a running job,
Install + Reset with autorun, and a forced trap ending in a power cycle
with the panic message; a keyboard-only and a screen-reader pass are
recorded; publishing documented, not done.

M8 does not depend on M7 (ADRs 0015 and 0016): the page runs whatever
the core crates and the prelude of its checkout are, so M7's GC and
constant-table changes arrive in the playground without port work
(the prelude blob is built from the same checkout, and the blob's build
id check refuses a mismatch). `Pin.new('LED')` needs M6 step 6; until
then the examples use 25.

## Rejected

* A host-like crate without the board runtime (D1 b): a third REPL to
  keep in step, and the board's console behaviour re-implemented.
* The tether protocol between the page and the runtime (D1 c): a framed
  client in the page for no visible gain.
* wasm-bindgen, emscripten/ASYNCIFY, `wasm32v1-none`, WASI (D2).
* `Atomics.wait` with `SharedArrayBuffer` (D3): needs COOP/COEP headers
  that GitHub Pages cannot set.
* Running the VM on the page's main thread from `requestAnimationFrame`:
  no freeze-proof Stop, and a long slice janks the page.
* Compiling the prelude in the page at boot: 33–47 ms per boot against
  6.5 ms from the blob, and the board's build-id check is lost.
* A JS HAL instead of `hal-fake` (V1): `hal-fake` already has the pins'
  pull and edge rules, the event queue with its drop counters, timers,
  MMIO blocks with the Pico 2's rules and scripts, all tested in tier 0,
  for ~25 KB.
* A drained pin-write log for the panel (the proposed version): one
  entry per write grows ~540 KB per step in a toggle loop, and its time
  stamps are all equal within a slice (D6).
* Dropping console output to keep up with a flood: backpressure keeps
  every byte, as a board does when its host reads slowly (D3).
* Advancing `hal-fake`'s clock per HAL call by a calibrated cost (D4):
  changes the semantics every host test relies on.
* Jumping virtual time for compile-time `sleep` in the page (D3): would
  differ from the board in the other direction.
* Keeping the REPL session across Run (D5): `EXEC` of a program opens a
  fresh session on the board, and the page is a board.
* Throttling the VM to the Pico 2's speed in M8 (D4).
* CodeMirror, Monaco, xterm.js (D6): external code and requests.
* A lazily loaded compiler (D8): the REPL needs it at the first prompt.
* cargo `strip = true` for the wasm (D8): breaks `wasm-opt`'s feature
  detection.
* A JS transcript driver (D9): it would copy `tether::transcript`'s
  rules, which change with every milestone.
* The fourth REPL as a test in `crates/port-host/tests/repl.rs` (D9): a
  cargo test cannot build the wasm it needs without reading a stale
  artifact; `xtask test-wasm` builds it first.
* A wasm link in the gate in M8 (D9): the recipes set `RUSTFLAGS`
  themselves; the step-4 rule decides what of `test-wasm` joins the
  gate.
* A headless browser in `test-wasm` (D9): a browser and a driver in the
  flake for little extra coverage.
* A GitHub Actions workflow in the repository (D10): publishing is the
  user's decision, and a private repository's Pages site is public.

## Later work

* Persisting the flash mirror across reloads (IndexedDB), and share
  links (the program in the URL fragment).
* Multi-file programs: tabs as an in-memory `use lib`, through the
  compiler's `UseHook`, so `use` of project modules works in the page
  (and `t/spec/modules/**` can run in `test-wasm`).
* Devices as `Board` grows them, each with its panel widget: PWM and
  tone (Web Audio), an I2C display on a canvas, WS2812 strips, ADC
  sliders, UART as a second console (picoperl's list).
* Web Serial: the page as `microraku --board` for a real board (Chrome
  only): run the editor's program on a Pico 2, install it, the tethered
  REPL; a natural part of M10 Distribution.
* A single-file build (the wasm inlined as base64, ~1.15 MB, the Worker
  from a Blob URL) that might open from `file://` (UNVERIFIED in Chrome
  and Firefox), for a private hand-off or an M10 release asset.
* A Pico 1 (RP2040) panel and register map, once `hal-fake` can select
  the chip (ADR 0014 later work).
* A speed throttle calibrated from tier-1 instruction counts (D4).
* Syntax highlighting; a headless-browser smoke test; a GitHub Pages or
  release workflow when the user decides to publish (sketch: check out,
  install Nix, `nix develop --command just playground`, upload
  `target/playground/` with the Pages artifact actions).
* The same path remapping for M10's firmware and release builds (the
  firmware ELFs very likely carry the same absolute paths; not checked).
* A size pass (`core::fmt` in the compiler's messages, generic
  instantiations: sorts, `BTreeMap`s) before M10's USB drive, because
  the Pico's 768 KiB slot has ~27 KB spare and the wasm would gain too
  (the raise of D8's ceilings on 2026-12-04 bought room, not a cure).

## Consequences

* MicroRaku can be tried without a board: a page that behaves like a
  Pico 2's console, with an editor, a panel and the same messages, limits
  and transcripts as the board, usable by keyboard, touch and screen
  reader.
* The board runtime gets a third home (QEMU, the rp2 boards, the page)
  and entry points that M10's USB-drive workflow can reuse.
* `wasm32-unknown-unknown` joins the targets `just check` keeps honest;
  the core crates needed no change for it.
* The flake grows by `binaryen` and `nodejs` (test runtime only), and
  the toolchain by the wasm32 rust-std: about 370 MB more to download
  for every flake or rustup user, including those who never build the
  playground (measured: 200.6 + 83.7 MiB + 86 MB). The page needs no
  npm, no bundler and no third-party JS.
* `hal-fake` gains activity counters and a pin-log switch; the host's
  behaviour does not change (the log stays on by default).
* A new size ratchet (`[wasm]`) and a new test entry (`just test-wasm`)
  outside the gate in M8.
* Programs see the host's speed, a coarser `now`, and possibly a larger
  Rust heap than the board's; compile-time code cannot be interrupted;
  `docs/playground.md` says so.
* Nothing is published: the user decides where, if anywhere, knowing
  that publishing discloses the implementation.

## Open questions

1. D7: if the compile peaks of step 4 straddle the Pico 2's contract
   (most programs fit, a few do not), should the page take 128 KiB and
   tell the user which programs need `microraku --board`, or keep 1 MiB?
   The rule of D7 picks 1 MiB; the user may prefer fidelity.
2. D5: should the flash mirror survive page reloads already in M8
   (IndexedDB, ~50 lines of JS, ESTIMATE), so an installed program
   autoruns when the page is reopened?

## Review

Two critics (web platform and UX; build, test, dependencies and
core-crate rules) reviewed the proposed version on 2026-12-03. Their
code-level claims were checked against 58b6bc3 (`fake.rs:661-668` and
`:801`, `runtime.rs:90` and `exec`, `heap.rs:90/:131`, `compile.rs`,
the justfile's `RUSTFLAGS`, 58 `t/spec` files, `# microraku-args:`
lines, `tether::transcript::run_board`, xtask spec's `--bin`), the
`wasm-opt` failure and the 56 embedded paths were reproduced, and four
transcripts and the benchmark were re-run on the flake's node 24.22.2.
What changed:

* **The pin-write log** (UX, major): the page turns it off and the panel
  uses per-pin activity counters, so a toggle loop allocates nothing
  (D6); a flood check joins `test-wasm`.
* **Duty with a frozen clock** (UX, major): writes are spread over each
  slice's real-time span, the duty test is 40–60 %, and D4 states the
  `now` granularity.
* **One scheduler** (UX, major): `kick()` with one timer handle and one
  queued tick replaces the loop that forked on every message; timers
  only post to the MessageChannel, so wake-ups are not clamped to 4 ms;
  a step-count check joins `test-wasm`.
* **Output floods** (UX, major): backpressure (≤ 1 MiB unacknowledged,
  ≤ 64 KiB per message), per-frame rendering, a 5,000-line scrollback.
* **Accessibility and input** (UX, major): native buttons with labels
  and keyboard presses, a latch control, text readouts, `role="log"`,
  tab capture with Ctrl+M and Esc-then-Tab, Stop moved off Escape,
  reduced motion, a hidden-textarea input for phones and IME, Ctrl-C
  copy versus interrupt, `preventDefault` on Ctrl-D, and the by-hand
  passes.
* **Absolute paths** (UX, major): `--remap-path-prefix` and a path check
  (D8); the publishing note says what a site discloses.
* **The justfile's mold flags** (build, major): every wasm build sets
  `RUSTFLAGS` itself (D8, D9).
* **`wasm-opt` on a stripped wasm** (build, major): no cargo `strip`,
  the exact command with named features, binaryen 133 recorded; the
  port's profile is a full copy of the root's.
* **The guarded heap counting boot buffers** (build, major): the GC
  region and the flash are statics; the global allocator is wasm32-only.
* **`t/spec` under `test-wasm`** (build, major): 58 files, not 55; test
  exports for event scripts and the queue/heap arguments; the spec runs
  through `tools/run-host --bin` with a skip list for the module tests;
  the exit criterion is reworded.
* **The transcript driver** (build, major): `tether::transcript::run_board`
  over a node child process instead of a JS copy of its rules.
* **Minor findings adopted:** the Stop handshake (`stopped{seq}`, an
  idle Worker answers at once) and Run as one queued message; the
  compile-time Ctrl-C divergence listed, its message, and input only
  between steps in the test driver; the 1 s catch-up cap with a status
  notice; `performance.now()` coarsening; the module compiled once and
  posted to each Worker, cache-busted URLs, preloads; the ABI table
  (`mr_abi`, the count, no optional import, `js_write` with an fd); the
  hosting rows (Cloudflare Access) and the disclosure note; the evidence
  described by its method instead of a scratch path; the measured 7.2 s
  cold build instead of "~1 min"; the sizes re-based on HEAD; `xtask
  budgets` building the wasm and `gzip -9n`; the download cost and node
  version; generous real-time bounds; `test-wasm` named as its own entry
  and `just playground` building only; the `ports/wasm` check line moved
  to step 3; the host tests' prelude, `std` feature and globals; the
  panic hook.
* **The proposed version's open questions** are decided: the entry
  points live in `board-runtime`, with a feature if their Pico 2 cost
  exceeds 4 KB (1); the Rust heap by the measured rule of D7 (2); the
  catch-up is capped at 1 s (3); `Board::name()` is `playground` (4);
  `test-wasm` joins `test-host` by the measured rule of D9 and node is
  in the flake as a test runtime (5); publishing is not an exit
  criterion (6); compile-time `sleep` keeps busy-waiting with the hard
  stop (7).

Rejected or changed from the critics' suggestions:

* Keeping the REPL session across Run (UX 9): `EXEC` of a program opens
  a fresh session on the board (`runtime.rs` `exec` → `new_session`),
  so Run does the same and the page draws a separator.
* Dropping the middle of a flood with a count (UX 4): backpressure
  instead, which loses nothing and bounds memory the same way.
* Polling through the MessageChannel below 4 ms (UX 8): wake-ups are
  routed so timers never nest, and polling is kept for waits under 1 ms;
  the 100 × `sleep 0.001` check moved to the browser pass, because
  node's timers do not clamp as browsers do.
* Advancing the clock per HAL call (UX 2, alternative): rejected, it
  changes `hal-fake` for every host test.
* A single-file build (UX 15): later work for M10, since module Workers
  from `file://` are UNVERIFIED.
* Linking the wasm in the gate (build 1, optional) and the fourth REPL
  inside `repl.rs` (build 5, option): the recipes set `RUSTFLAGS`, and
  a cargo test cannot build the wasm it needs; `xtask test-wasm` does,
  and the step-4 rule decides gate membership.
* `heap::init(boot_used + 1 MiB)` (build 3, alternative): statics match
  the rp2 port and keep "Rust heap" meaning the same thing on every
  board.

Still UNVERIFIED after the review: everything in a browser (timer
clamping and resolution, `performance.now()` coarsening, posting a
`WebAssembly.Module` to Workers, pointer capture, IME and soft-keyboard
input, background-tab freezing); the real port's size (≈ 906 KB /
≈ 360 KB); the Pico 2 flash cost of the entry points; the Rust-heap peak
of whole-program compiles; the `wasm-opt` flags on binaryen older than
133; the run time of the full `test-wasm` suite in virtual time; the
Cloudflare free tier; picoperl's figures.

## M8 status notes

**2026-12-04, steps 1 and 2.**

* Step 1: the flake's nodejs is 24.22.3 and binaryen 133 (`wasm-opt
  version 133`); the wasm32 rust-std came with the pinned 1.90.0. The
  core crates check for `wasm32-unknown-unknown` with no change, as
  measured.
* Step 2, the Pico 2 flash cost of the entry points (D1's ESTIMATE < 2
  KB): `just budgets` shows `flash.microraku_pico2_bytes` **727,644 →
  727,388 B (−256)**, because no firmware calls `run_source` or
  `install_source` and LTO drops them; what the firmwares do link is
  the install commit factored out of `LOAD_END` (`commit_install`, now
  shared with `install_source`), `busy()` and the outcome record. Linked
  for real (a throwaway Pico 2 build whose main loop calls `run_source`,
  `install_source` and `take_outcome` behind `black_box`, not kept):
  **730,892 B, +3,504 B**: above the ESTIMATE, below the 4 KB threshold,
  so there is **no `source-programs` feature**; M10 pays ~3.5 KB when it
  calls them. The ARMv6-M builds grew where the Armv8-M ones shrank
  (`microraku_pico_bytes` +64, `microraku_pico_tethered_bytes` +48,
  `vm_compiler_bytes_v6m_max` +80; raised with dated comments in
  `budgets.toml`).
* Decisions made while implementing D1's entry points:
  * `take_outcome` records programs only (a run, `EXEC` of a program,
    the installed program, and a `run_source` that fails: status 1,
    outcome `DIED`), not REPL lines, so the page's "exit N" is the
    program's; it is behind `standalone-repl` like the compile entry
    points (built in, the tethered Pico recorded it for nothing).
  * `busy()` is also true while a typed REPL input waits for the next
    step's compile (D1: "a job or a REPL compile is in progress"; a
    compile itself never spans two steps).
  * `run_source` and `install_source` refuse without printing while the
    board is busy and while a host tool is attached (framed mode: the
    page never is; a host tool did not start the job and would not
    follow it); every other failure (no prelude, a compile error, an
    image over `max_ram_image`, a store error) is printed on the console,
    then the prompt. Both discard half-typed console input, as Ctrl-C at
    the prompt does. A successful install says `installed NAME (N
    bytes): it runs at power-up; :run runs it now` on the console.
  * A compile error is word for word the host's (`===SORRY!=== Error
    while compiling NAME` / message / `at NAME:LINE`), checked against
    `FrontEnd::compile_program` for a parse and a compile error; a `use`
    of a module the board does not have says the board's message.
  * The program is compiled in the fresh session it then runs in, so
    `BEGIN` and constants run in that VM; the image carries `?abi` (it
    may be installed).
* Tests (`crates/tether/tests/source.rs`, tier 0): every `t/qemu`
  program but `modules.raku` (it needs `use lib` and `t/qemu/lib`, which
  a board does not have) prints the same lines, interleaved, and ends
  with the same exit status and outcome through `run_source` as the
  host-compiled image through `EXEC` (21 programs); the install
  power-cut test of `e2e.rs` through `install_source`; compile errors;
  an image over `max_ram_image` refused for a run but installed and
  autorun; a second run refused while one runs, Ctrl-C, then accepted.
  `SimBoard::with_runtime` runs a closure on the simulated board's
  thread between two steps, as a port calls the entry points.
* Verified: `just gate`, `just test-qemu` (251 ok in both lanes), `just
  test-hw` on the Pico 2 (117 ok, 5 skipped for the RP2040) with `xtask
  budgets --hw-log`: no `[gc.pico2]`/`[hw.pico2]` regression (66 rows
  measured better than their budgets in this one run; not tightened).

**2026-12-04, step 3 (`ports/wasm`).**

* The crate is an `rlib` (the host tests) and the wasm is linked by
  `cargo rustc --release --target wasm32-unknown-unknown --lib
  --crate-type cdylib`: a crate that is a `cdylib` and an `rlib` at once
  linked a wasm **21 % larger** (1,757,512 vs 1,476,134 B before
  `wasm-opt`, 1,145,068 vs 1,086,395 B after; measured), so D2's
  "cdylib (+ rlib for the host tests)" is one crate type per build.
* ABI details D2 left open: `mr_run`/`mr_install` take `NAME NUL SOURCE`
  (no NUL: `main.raku`) and return 0 started, 1 failed (the console says
  why), 2 busy; what they print reaches the page with the next `mr_step`
  (the runtime's console flushes in its step). `mr_boot(ptr, len,
  autorun)` takes the flash image (exactly 1 MiB, or `len` 0 for an
  erased flash with the embedded prelude) **and frees its buffer** before
  the runtime boots, and sets the guarded heap's limit only then: the
  page's 1 MiB mirror buffer would otherwise exceed the limit and count
  as idle use. On `:reset` `mr_step` rebuilds the runtime from its parts
  (fresh HAL, autorun on) itself and returns 2. `mr_pins` writes 30
  records of 8 bytes (mode, an input's pull, level, flags, duty in
  1/10,000 as `u16`, writes in the frame as `u16`); an unconfigured
  RP2350 pad pulls down from reset, so the pull is reported for inputs
  only. `mr_flash_log` hands out the dirty 4 KiB sectors' contents
  (offset, length, bytes) rather than each operation: the mirror ends up
  equal, and the log needs no allocation.
* One more test export than D2's three: `mr_rust_heap_used()`, and
  `mr_rust_heap_peak()` returns the peak since its last call (new
  `board_runtime::heap::reset_peak`, never called by a board), so the
  compile peak of step 4 is a window, not the peak since boot.
* `program_start` gives each program a fresh `hal-fake` HAL, as the
  simulator does: `now` counts from the program's start (the host's
  `microraku FILE`, so event scripts and `Instant`s match the host),
  pins start unconfigured (the Pico 2 forgets its pin configurations),
  and `mr_load_events` applies to the next program's HAL.
* `board-runtime` gained `Runtime::parts_mut` (platform, HAL, transport
  and flash at once, between steps), and `hal-fake`
  `FakeHal::pin_pull_of` (the pad's pulls). The shadow stack's bounds
  come from wasm-ld's `__stack_low`/`__stack_high`; `hal`'s critical
  sections from `critical-section`'s `std` implementation (it exports
  `_critical_section_1_0_acquire`/`_release` from the module, harmless).
* Host tests (`just unit`, 18): `MemFlash` NOR rules and the mirror log,
  duty (a high/low loop 40–60 %, a slow blink 0/100 %), records, and
  through a `Port` with the stubbed JS clock: the REPL, Run's exit status
  and fresh session, a compile error, `sleep` in real time without
  blocking (`mr_wake_in_us`), the 1 s catch-up cap, virtual time and its
  deadlock, Ctrl-C of `loop { }`, a toggle loop's duty, a panel button
  waking a `react`, an install surviving a power cycle through the
  mirror with and without autorun, `:reset`, event scripts, and the
  panic hook's message on fd 2.

**2026-12-04, step 4 (`xtask test-wasm`, `just test-wasm`).**

* **Size (D8) is over both ceilings**: **1,086,460 B** after `wasm-opt`
  and **437,719 B** gzipped, against 1,048,576 B and 409,600 B (the
  ESTIMATE was ≈ 906 KB / ≈ 360 KB). V3 measured 885,965 B at 58b6bc3;
  since then the firmwares grew 11–12 % (`microraku_pico2_bytes` 655,108
  → 727,388, `vm_compiler_bytes_max` 620,936 → 696,152: M6's steps 5–6
  and M7), the wasm 22.6 %: per crate its code is 1.8–2.6× the Thumb
  code (before `wasm-opt`, function bodies against the Pico 2 ELF's
  symbol sizes: compiler 213 vs 114 KB, parser 181 vs 81, vm-core 189 vs
  113, builtins 140 vs 72, `alloc` 79 vs 30, `core` 92 vs 42; Thumb has
  the machine outliner). The test exports are not "small": the event
  script parser behind `mr_load_events` (`hal_fake::Script::parse`)
  costs 18,218 B raw and 6,557 B gzipped, the panic hook 2,602 / 1,396 B.
  Tried without effect worth keeping: `wasm-opt --converge` (−1 KB),
  `--merge-similar-functions` (0), opt-level `s` (+247 KB) and 2 (+975
  KB), `-C llvm-args=-inline-threshold=0` (−3.5 KB; negative thresholds
  −14 KB at an unmeasured speed cost). Crossing a ceiling needs a
  decision (D8); the options are a raise that accepts the measured
  growth, a size pass (`core::fmt` in the compiler's messages, generic
  instantiations: sorts, `BTreeMap`s; it would shrink the firmwares
  too), and the test exports behind a feature the site's build leaves
  out (−18 KB / −6.5 KB, but `test-wasm` would test another build).
  Until then `just test-wasm` reports `FAIL wasm:size` and `FAIL
  wasm:size-gzip`; the gate's part does not check the size (step 6's
  `[wasm]` budgets will).
* The path check passes: with the checkout and `CARGO_HOME` remapped the
  wasm holds no `/home/`, `/tmp/` or `/nix/store/` (panic locations read
  `microraku/crates/...`, std's `/rustc/<hash>/...`).
* Spec: **64 of 67** `t/spec` files pass in virtual time (t/spec has 67
  files now, not 58); the three module tests are in `wasm-skip.txt`.
  `t/spec/board-names.raku` gained `playground` in its table of boards.
* Transcripts: **43 runs ok** (typed and pasted), 6 skipped (5 by
  requirement tags: the `-d20` variants and the RP2040's, and
  `run-blink.txt` on a board without a program); `run-blink.txt` passes
  on a second board that installed `examples/blink.raku` from source.
  They run in real time, the page's clock (in virtual time blink ends
  before the transcript's Ctrl-C). **Deviation:** `tools/wasm-console.mjs`
  serves the board on a Unix socket and `microraku --board unix:PATH
  --repl-transcripts` drives it (tether's existing runner over
  `run_board`, with its `:info`-based `# installed:` and `# requires:`
  selection, as tiers 1 and 2 use it), instead of a `HostTransport` over
  the child's stdin/stdout inside xtask: that would make xtask depend on
  tether and through it on the compiler and the VM, so every `cargo run
  -p xtask` (spec, roast, difftest, budgets) would relink after each core
  change. Without `--socket` the console is a terminal on stdin/stdout.
* Examples: blink, button (with its events) and mmio-blink print what
  the host prints, with its exit status; mmio-blink-rp2040 is skipped
  (`chip rp2040`).
* Real time: `sleep 0.2` took 0.2–2 s of wall time (the node process,
  start-up included), a Stop of `loop { }` printed `Interrupted` with
  exit 130, a 1 s toggle loop's Rust heap peak was **17,647 B** (bound
  256 KiB).
* **D7's heap rule: the playground keeps 1 MiB.** The guarded heap's
  peak above idle (13,600 B idle; the Pico 2's is 12,232 B) while each of
  the 68 spec files and examples compiles on the board (the source's
  buffer included: the page holds the text, as a board compiling a file
  from its drive would): the largest **210,440 B** (`long-literals.raku`,
  absolute peak 223,816 B), and **10 of 68** need more than a Pico 2
  leaves (128 KiB − 12,232 B idle − 8 KiB guard reserve = 110,648 B):
  long-literals (210,440), constant-tables (200,736), gather-take
  (160,442), int64 (157,610), constants (144,462), react (140,549),
  long-literals-bare (139,549), lazy (135,562), supply (132,589), mmio
  (118,002). `docs/playground.md` (step 6) lists them; they run on a
  Pico 2 through `microraku --board`. Open question 1 stays for the user.
* **D9's gate rule: the spec and transcript parts joined `just
  test-host`** (`just wasm-spec`, `xtask test-wasm --gate`, skipped with
  a note when node is not on `PATH`): warm, spec 1.0 s and transcripts
  0.9 s, plus the wasm build (0.9 s warm, `wasm-opt` alone; about 6 s
  when a core change relinks it). The examples, real-time checks and
  compile peaks stay in `just test-wasm` (5.3 s warm, 11.5 s with a
  relink).
* `tools/microraku-wasm` is a CommonJS node script (it loads the shared
  `tools/wasm-board.mjs` with `import()`), so it runs as an executable
  without a `package.json`.

**2026-12-04, steps 5 and 6 (`web/`, the site, budgets and docs).**

* The page is `web/`: `index.html`, `style.css`, `main.js`, `worker.js`,
  `term.js`, `panel.js`, `editor.js` and `favicon.svg`, plus **one module
  D1 did not list, `control.js`**. It is the page's side of the board,
  with no DOM: it owns the Worker, the flash mirror, the Stop watchdog,
  queued Run/Install/Reset and the power cycle. Keeping it apart lets
  `just test-wasm` run the power cycle and the mirror under node, not
  just the Worker.
  * `index.html` has a CSP meta tag: `default-src 'none'`; scripts,
    styles, images, fetches and workers from `'self'`; and
    `'wasm-unsafe-eval'`.
  * Board output and program text are only ever set as `textContent`.
    No `innerHTML`, `eval` or `Function` is used, and no URL outside the
    site is fetched (`curl` of the served site; a grep finds no such
    sinks).
* **ABI 2.** Two changes:
  * A new export, `mr_skipped_us() -> f64`: the page time the clock has
    skipped in total because of D4's 1 s catch-up cap. The page's status
    line says `clock paused N s while the tab was hidden` (or `while the
    page was busy`).
  * `mr_boot` of an erased flash marks the prelude's sectors as written
    (`MemFlash::mark_written`, with a host test). The first
    `mr_flash_log` then hands them out, so the page's mirror can start
    as an erased 1 MiB (all 0xFF) and become a whole image that a power
    cycle can boot. Without this, a mirror would lack the prelude, which
    the page does not have.
* **Backpressure, as built.** `worker.js` posts output only while less
  than 1 MiB is unacknowledged and holds the rest itself. It does not
  step the board while it holds any: at most one step's output, measured
  182,000 B in the flood. The page acknowledges what it has rendered. So
  "unacknowledged" never exceeds 1 MiB: the flood check measured
  exactly 1,048,576 B at most.
* **Stop, Run, Install, Reset:**
  * Each starts a new *epoch*. The page throws away output it has not
    rendered, the Worker throws away output it holds, and late messages
    of the old epoch are ignored. D5 said this for Stop only; Run,
    Install and Reset stop the running program too.
  * `started{seq}` is posted **before** `mr_run`/`mr_install` compiles.
    A program whose compile-time code never ends (`BEGIN { loop { } }`)
    is then treated as running: Stop power-cycles it after 1 s. It is
    not a run that did not start, which the page would repeat after the
    power cycle. A Run whose previous job does not end within 1 s still
    power-cycles and is then sent again, once.
  * Install while a program runs stops it first, as Run does.
  * Reset sends Ctrl-C and then types `:reset` at the clean prompt, so
    the console shows the command. If it has not started within 1 s, the
    page power-cycles with autorun on.
  * The separator line (`── run NAME ──`, `── reset ──`) is drawn when
    `started` arrives, in order with the output.
* Panel frames are answered in the Worker's `onmessage` directly, not
  in the loop, so a board that sleeps still answers them. The page asks
  for one frame per animation frame, one at a time.
* **Node's MessagePort batching.** In node a port is handed up to 1,000
  queued messages per turn. The Worker's MessageChannel tick posts the
  next tick, so under node it starved `parentPort`: the first run of the
  Worker checks missed 5 s of panel frames and power-cycled a Run. The
  test shim (`tools/wasm-worker-shim.mjs`) therefore gives the Worker a
  MessageChannel built on `setImmediate`, which interleaves with the
  page's messages in posting order, as browsers' posted-message tasks
  do. That browsers do interleave them is **UNVERIFIED** until step 7. If
  one does not, the fix belongs in `worker.js`, for example a
  `setTimeout(0)` every few ticks.
* **The Worker checks** (`tools/wasm-worker-check.mjs`, in `just
  test-wasm`, 10.5 s):
  * 101 `mr_step` calls for 100 keys during `sleep 1` (bound 205);
  * a 5 s toggle loop: Rust heap peak 83,692 B (bound 256 KiB), GP25's
    duty 49.9-50.5 % over 99 frames, and Stop answered in 21 ms with
    exit 130;
  * a 1 M-line `say` flood against a terminal that renders 128 KiB per
    frame: all 1,000,005 lines arrived in 1.8-2.0 s, at most 1,048,576 B
    unacknowledged, Rust heap peak 147,572 B;
  * Stop at the prompt answered in 5-10 ms;
  * Run during `loop { }`: the new program printed after 32 ms, with no
    power cycle;
  * Stop of `BEGIN { loop { } }`: a power cycle after 1,001 ms;
  * an installed program survived a wasm trap through the mirror, ran by
    `:run` after the safe boot (no autorun), and ran by autorun after
    Reset.

  The trap is a deliberate out-of-bounds store (a `trap` message to the
  Worker; the page shows a button for it with `#debug`), not a Rust
  panic. The panic message's path to the notice is covered by step 3's
  host test of the hook and by `control.js`'s handling of `panic`
  messages, but not end to end.
* **`just test-wasm`**: 16.0 s warm. Everything passes except the two
  size checks.
* `xtask playground` builds the site and checks that every `?v=` URL in
  it names a file of the site. The examples menu leaves out
  `mmio-blink-rp2040.raku` (`# requires: chip rp2040`). The page's files
  without the wasm come to 65,370 B, over the ESTIMATE of under 50 KB;
  they are plain, unminified JS and CSS.
* **Budgets.** `[wasm]` was set from the first build:
  `playground_wasm_bytes` 1,086,557 and `playground_wasm_gzip_bytes`
  437,841, measured by the new `wasm` group of `xtask budgets`. ABI 2
  added 97 B over step 4's wasm. Both values are **over D8's ceilings**.
  The decision stays the maintainer's (step 4's notes list the options);
  the ratchets keep the wasm from growing meanwhile.
* The page's behaviour where D6 left it open:
  * A configured input's pad in the SVG can also be pressed by pointer.
  * A click without a pointer or key (a screen reader's) is a 150 ms
    press.
  * The readout list updates at most 4 times a second.
  * When a page note ends a non-empty console line (the prompt), the
    board's next newline is absorbed, so no empty line appears.
* Not verified: anything in a browser (step 7). In particular, a soft
  keyboard's Backspace on the empty hidden textarea may send no event
  that reaches the board. Hardware Backspace is a keydown and works.

**2026-12-04, review fixes (ABI 3).** Three reviews of steps 1-6
(the wasm runtime, the web page, the process) reported 8 major and 22
minor problems and 3 nits (Stop not cancelling a queued Run twice);
each was checked against the code, and the runtime and page ones were
reproduced with the reviewers' probes before the fix (the path-dependent
size was taken from the review's measurement); each fix has a regression
test (host tests in
`ports/wasm/tests/port.rs`, the Worker checks, the new terminal checks,
xtask unit tests) unless it says otherwise.

* **Output was not bounded per slice** (D3 said the wasm holds at most
  one slice's output; one slice of 20,000 instructions could write
  megabytes: `my $s = 'x' x 1000; say $s for ^1000` trapped the 1 MiB
  Rust heap, so did compile-time `say` loops). Now
  `WebTransport::write` hands output to the page at 64 KiB (also inside
  a compile), `WebPlatform::run_slice` runs a slice in pieces of 1,000
  instructions and ends it once it has written 256 KiB, and `Port::step`
  ends its step at 256 KiB too. Measured: 2,000 lines of 1,000
  characters peak at 211,186 B of Rust heap, the Worker holds at most
  286,572 B of output per step (D3's "one step's output": 256 KiB plus
  what one 1,000-instruction piece writes), and 200,000 compile-time
  `say`s end normally.
* **The clock after `:reset` and at an idle prompt.** `reboot` kept the
  old offset, so the new HAL's clock started at up to 1 s and the
  uptime counted as "paused" (`restart_clock`). Found while testing that
  fix: the Worker never steps a board that waits for input only, so any
  key after more than 1 s at the prompt also counted as a paused clock
  (D4's cap). The cap exists because catching up runs the missed timers;
  a board that blocked with no deadline and nothing scheduled in the HAL
  has none, so the next peg moves its clock all the way and counts
  nothing (`input_only`). A starved board with a timer still catches up
  at most 1 s.
* **Large input** trapped instead of refusing (an unbounded input queue,
  a second copy of the source, `compile_program` ignoring `heap::arm`'s
  answer, the Worker treating a refused `mr_alloc` as a crash). Now the
  transport queues at most 64 KiB (the rest dropped, the page says how
  much; the line editor refuses such a line anyway), the source is
  borrowed, not copied, `compile_program` reports out of memory when the
  guard cannot be armed (`board-runtime`, so the firmwares' build of it
  changed; their `run_source` is not linked), and a refused buffer is a
  note and an exit 1. Measured: a 360 KB program gets `Out of memory
  while compiling`, a 2 MB one a note, a 600 KB paste a note; the REPL
  goes on. Removing the copy also lowered every compile peak: the
  largest is now 197,146 B above idle (was 210,440), and 59 of 68
  programs fit a Pico 2 (was 58; `mmio.raku` fits now).
* **Stop did not cancel a queued Run**, and a Stop's power cycle sent it
  again. Stop now drops the Worker's queued request and the page's
  pending one; a Stop's power cycle re-sends nothing.
* **The scheduler.** A Run, Install or Reset started from `afterStep`
  left the board marked as blocked, so nothing stepped it until another
  message came (a hidden tab acks nothing): `Port::run`, `install` and
  `input` now clear `blocked`. `sleep Inf` (deadline `u64::MAX`) wrapped
  to "wake now" and polled 116,802 times a second: `wake_in_us` is in
  `f64` and answers −1 past 2^53 µs, and `worker.js` caps `setTimeout`
  at 2^31 − 1 ms (a longer sleep wakes early and sleeps again). Every
  ninth consecutive tick goes through a zero timer, so the page's
  messages get a turn even where posted messages are batched: with it,
  the scheduler's Worker checks also pass on node's own MessageChannel,
  which they now run on too (the shim's `setImmediate` channel stays the
  default; browsers' behaviour is still for step 7).
* **Fast-forward deadlocked** a program waiting for a button. The page's
  fast-forward is a new clock mode (`mr_set_clock(2)`): virtual time,
  but a wait that nothing scheduled can end waits for the page instead
  of being a deadlock. `test-wasm`'s spec run keeps mode 1, the host's
  semantics.
* **The page's idle Rust heap was 79,504 B, not 13,600 B**: the Worker
  allocated its panel and flash-log buffers on the guarded heap. They
  are statics now (`mr_buffer`): 13,600 B at the prompt, as measured
  for D7.
* **The ABI** checks every buffer against linear memory (an error code,
  not a trap or a stray write), `mr_boot` frees its buffer on every
  path, and `mr_run`/`mr_install` answer 3 before boot or for a bad
  buffer. An allocation the guarded heap refuses is reported on fd 3
  (`out of Rust heap (N bytes requested, U of S in use)`), which the
  page shows when a trap follows in the same call: std's alloc-error
  abort skips the panic hook, so such a crash said only "unreachable".
  The `#debug` trap is now `mr_panic`, a real panic, so the Worker checks
  see the panic hook's message reach the crash notice end to end.
* **The page:** an outcome that arrives while a Run waits to start (the
  interrupted program's) is not shown; a crash's power cycle keeps the
  output flushed before it; the crash-loop guard counts crashes until a
  board has been up 5 s (it reset on every `ready` and could never
  fire); the watchdog moves its deadlines on by the gap when the page
  itself was blocked over 300 ms (D5's "a janked main thread cannot
  cause a false power cycle"); the terminal wraps a line at 4,096
  columns and renders at most 128 KiB per frame, acknowledging only
  that; Ctrl-U goes to the board, Ctrl-C/D/U also match by `e.code`
  (non-Latin layouts), and a soft keyboard's Backspace on the empty
  textarea goes through `beforeinput` (UNVERIFIED in a browser); the
  site's version adds a hash of its contents, so two dirty builds never
  share URLs; the examples menu filters by the page's `max-depth` 32,
  not the host's 48.
* **Process:** the gate's wasm transcripts can be listed as flaky
  (`repl:wasm:<file> (typed|pasted)`); `test-wasm` sets
  `MICRORAKU_WASM` to the wasm it built for every child; the console's
  socket falls back to `/tmp` when `TMPDIR` is too long for `sun_path`,
  and a `listen` error is a setup error, not "the board crashed"; the
  prelude blob is written by xtask to `target/wasm/prelude.mrpl` only
  when it changes and `build.rs` reruns on that file, so a change to a
  host-only crate no longer relinks the wasm (`test-wasm --gate`'s
  build: 0.9 s after touching `crates/pkg`, 8.3 s after touching
  `crates/vm-core`).
* **Size is path-dependent.** The process review measured the same
  commit at 1,086,557, 1,086,226 and 1,086,566 B raw and 437,841,
  437,786 and 437,829 B gzipped in three checkouts: remapping removes
  the paths' bytes but not every effect of the path (the cause was not
  identified; crate metadata hashes changing LTO's layout is the likely
  one), and the commit of these fixes measured 1,087,936 B here and
  1,087,366 B (438,413 B gzipped) in a clone under the scratch
  directory: a spread of 570 B. D8's reason for remapping holds only to
  about a kilobyte, so `xtask budgets` gives the two `[wasm]` keys a
  tolerance of 1,024 B and 256 B. The gzip size also moves by a few
  bytes when only line numbers change (panic locations): 438,424 B
  before a `rustfmt` of the port, 438,429 B after. The fixes above grew the wasm to **1,087,936 B and 438,429 B
  gzipped** (+1,379 and +588; `[wasm]` raised with a dated comment).
* **D8's ceilings, the arithmetic for the decision.** The wasm is
  39,360 B raw and 28,829 B gzipped over them. Step 4's third option
  (the test exports behind a feature: −18,218 B and −6,557 B) does not
  get under either ceiling on its own (about 1,069,700 B and 431,900 B).
  Only a raise or a size pass of at least those amounts does; the
  decision stays the maintainer's.
* **Not changed** (a review nit): Reset at an idle prompt still sends
  Ctrl-C before `:reset`, so the console shows `^C` and a fresh prompt
  first. The Ctrl-C is what discards half-typed input, which the page
  cannot see; a board user typing `:reset` after Ctrl-C sees the same.
* **Recorded, not a code change:** the page lives in `web/` at the
  repository root, not in `ports/wasm/web/` as D1's tree drew it: it is
  the site's source, which `xtask playground` copies, and no Rust crate
  reads it.
* Verified on the final tree: `just gate` (the wasm part: 64 spec
  files, 43 + 1 transcript runs), `just spec-stress` (67 files),
  `just test-qemu` (251 ok in both lanes), `just test-wasm` (everything
  but the two size checks: 18 + 4 Worker checks, 3 terminal checks;
  37.9 s), `just playground` (the wasm 1,087,936 B, gzip 438,429 B; the
  page without it 71,994 B), `just budgets` (no regression; the
  `[flash]` sizes unchanged, `microraku_pico2_bytes` 727,388 B: the
  `compile_program` change is not linked into the firmwares). `just
  test-hw` on the Pico 2, three runs: each 116 of 117 (5 skipped for
  the RP2040), each failure a `--reset` of the board not answered in
  time: the packages check's `--reset` in the first run, check 4's
  `--info` after its reset in the next two; a `--reset` then `--info`
  by hand worked three times in three, and the firmware's size is
  unchanged. Recorded as a USB reset flake of this machine, not
  explained. `xtask budgets --hw-log` of the first and the third run:
  no `[hw.pico2]`/`[gc.pico2]` regression.

**2026-12-04, the tier-2 `--reset` failures explained and fixed.** The
three `just test-hw` runs above (and one in M7) each failed one check
with "--reset failed" or check 4's "the board did not answer --info
after a reset". Both are one bug: the board reset before the host had
the reply to `RESET`.

* **Reproduced** without run-hw, with `microraku --board --reset`'s
  standard error kept (run-hw threw it away): `--reset` alone failed 2
  times in 40, `--install examples/blink.raku` then `--reset` 7 in 40,
  and with `t/hw/install/const-table.raku` installed 2 in 15. Every
  failure was `microraku: lost the board: Input/output error (os error
  5)`, exit status 2. `strace` of one: the `HELLO` reply arrives (64 B),
  `RESET` is written, no byte comes back, the tty hangs up 2 ms later
  (reads return 0 at once, 46,038 of them), and the retransmission after
  the link's 1 s timeout fails with `EIO`. Check 4's message was the same
  failure: `reboot_board` returned 1 when `--reset` failed, before its
  wait for `--info` began. That wait (1 s, then `--info` every 0.5 s
  until the run's timeout, through the by-id link, which fails cleanly
  while udev has it removed) was not involved.
* **Cause.** The rp2 port's `usb::drain` (before `safeboot::
  requested_reset`) waited until its transmit ring was empty, but an
  empty ring does not mean the host has the bytes: embassy-rp's
  `write_packet` returns as soon as the packet is in the endpoint's
  buffer (it waits only for the previous packet to go), and the host
  takes it at its next IN token. The reply could still be in the
  transmit task (behind the zero-length packet that ends the 64-byte
  `HELLO` reply) or in the endpoint's buffer when the chip reset. The
  runtime's own `drain_tx` only empties the console's queue.
* **Fix, board.** The transmit task marks what it takes from the ring
  as unconfirmed (in the same critical section); when a flush is asked
  for it sends a zero-length packet behind it, whose `write_packet`
  returns only once the host took the packet before it. `usb::drain`
  (reset, `bootsel`) waits for that, and a new `Transport::flushed`
  (default `true`; the rp2 port's asks for the flush) lets the
  runtime's `drain_tx` wait for it before `RESET` and the test
  overflow; still bounded by 100 ms. Firmware: +272 to +328 B of flash
  per build, +8 B of statics on the Pico 2 (`budgets.toml`, dated).
* **Fix, host.** `Board::reset` (and the overflow test request) treat
  the transport failing after the request was sent as done
  (`Link::request_then_gone`): the board left with the reply. A board
  that does not answer while its port stays, or a port that fails
  before the request went out, is still an error. A serial read that
  returns nothing at once three times (a hung-up tty) is now an error
  instead of a busy loop until the timeout.
* **run-hw** prints a failed `--reset`'s exit status and standard error
  (`reset_board`), and check 4 and the overflow check say which step
  failed.
* **Tests**: the host simulator's loopback has a USB-like mode (output
  counts as sent once the host read it; a reset drops what it had not
  read), and `reset_waits_until_the_host_has_the_reply`
  (`crates/tether/tests/e2e.rs`) resets five times in it: without the
  board fix it fails (the second reset's reply was lost); the link's
  unit tests check the reset rule's three cases.
* **After**: the firmware with the fix and the old host: 0 of 40
  (install then reset) and 0 of 60 (reset alone); the old firmware and
  the new host: 0 of 40 (reset alone); both: 0 of 40 with
  const-table.raku installed, 0 of 20 with blink.raku. `just test-hw`
  three runs in a row: 117 of 117 each, none re-run (a run before them
  failed only check 2, the +8 B of statics before `budgets.toml` had
  them); `xtask budgets --hw-log` of each: no regression.

**2026-12-04, D8's ceilings raised.** Decided by the lead under the
user's standing go-ahead to work through M10: the design ceilings are
now **1,179,648 B raw (1.125 MiB) and 471,040 B gzipped (460 KiB)**,
were 1,048,576 B and 409,600 B (D8's text, `xtask`'s
`wasm::CEILING_BYTES` and `CEILING_GZIP_BYTES`, `docs/playground.md`).

* **Why a raise and not a cut.** The growth past the old ceilings is
  the language core's (M6 steps 5-6 and M7), not the playground's: in
  the same span the firmwares grew 11-12 % (`microraku_pico2_bytes`
  655,108 → 727,388 B, `vm_compiler_bytes_max` 620,936 → 696,152 B),
  and per crate the wasm's code is 1.8-2.6× the Thumb code (step 4's
  measurement: compiler 213 vs 114 KB, parser 181 vs 81, vm-core 189 vs
  113, builtins 140 vs 72), so the same growth is 22.6 % of the wasm
  (885,965 B at V3 → 1,086,460 B at step 4). The arithmetic of the
  review-fix notes holds: the wasm was 39,360 B raw and 28,829 B gzipped
  over the old ceilings, and the one playground-only cut (the test
  exports behind a feature, −18,218 B and −6,557 B) gets under neither;
  a size pass large enough would shrink the firmwares too and belongs
  to the core, not to M8.
* **What the new ceilings leave**: 91,712 B raw and 32,611 B gzipped
  (7.8 % and 6.9 % of them) above the measured 1,087,936 B and
  438,429 B: less than half of what M6-M7 added (200,495 B raw from V3
  to step 4), so another such milestone would not fit and a size pass
  comes first (below).
* **The `[wasm]` budgets stay ratchets** at the measured values
  (`budgets.toml`, unchanged); the ceilings are what `just test-wasm`
  checks (`FAIL wasm:size`, `wasm:size-gzip` above them) and what a
  later raise needs a decision for.
* **Later work** (added above): a size pass (`core::fmt` in the
  compiler's messages, generic instantiations: sorts, `BTreeMap`s)
  before M10's USB drive, because the Pico's 768 KiB slot has ~27 KB
  spare (759,424 B of 786,432 B) and the wasm would gain too.

**2026-12-04, browser findings and fixes (step 7, headless).** The D9
checklist ran against the site at VERSION `2ad3b1a` in Chromium 158
(headless, over CDP) and Firefox 160 (headless, over WebDriver BiDi);
the results are in `docs/milestones.md` (M8). Six findings, each fixed
with a regression test, then re-checked in both browsers against the
fixed site:

1. **Hold never drove the pin** (both browsers). `panel.js`'s Hold
   handler flipped `row.latched` before calling `press(row, 0)`, which
   read `was` after the change, so `was === is` and `onPin` was never
   called. Fix: `change(row, f)` reads `was`, applies the change (a
   press, a release or the latch) and drives the pin when it differs;
   Hold sets its `aria-pressed` after. Test: `tools/wasm-panel-check.mjs`
   (new, in `just test-wasm`): Hold drives GP15 low with a pull-up and
   high with a pull-down, and back; press, Hold, release, Hold off give
   one edge each way; a pin without a pull is a switch. On the old
   `panel.js` it fails ("Hold sent []").
2. **A wait longer than 1 s overran and reported a paused clock**
   (both browsers): `sleep 1.5` took ~2 s, `sleep 2` 3 s, `sleep 3` 6 s,
   `sleep 4` 10 s, each with "clock paused N s while the page was busy";
   stopping `sleep Inf` after 3 s reported 2 s. Cause: `peg` capped the
   catch-up at the HAL's time + 1 s, and the HAL's time is when the
   board blocked, so a board that woke at its own deadline looked
   starved; the cap moved the page offset on, and the board blocked
   again for the rest. Fix (`platform.rs`): `block` records the time
   the board had nothing to do until (`quiet_until`: its deadline or
   the HAL's next timer or stimulus; never for input only, which
   replaces the `input_only` flag of the review fixes), and `peg` caps
   at `max(hal.now, quiet_until) + 1 s` (D4's formula amended). A
   Worker that ran late (a hidden tab, a blocked thread) is still
   capped and reported. Tests (`ports/wasm/tests/port.rs`):
   `a_long_sleep_wakes_once_at_its_deadline_with_nothing_skipped`
   (`sleep 1.5`, `2`, `4`: one step at the deadline prints the slept
   time, 0 µs skipped), `a_supply_interval_keeps_time_and_skips_nothing`
   (`Supply.interval(3)`), `stopping_sleep_inf_skips_nothing`,
   `a_late_wake_up_is_capped_a_second_past_the_deadline` (`sleep 4`
   stepped at 10 s: the HAL at 5 s, 5 s skipped); all four fail on the
   old `peg`. `a_starved_worker_catches_up_at_most_a_second` now allows
   the sleep's 0.1 s before the cap.
3. **"No pins configured yet" stayed visible** (and in the
   accessibility tree) once pins existed: `.pins li { display: flex }`
   overrode the `hidden` attribute. Fix: `[hidden] { display: none
   !important; }` in `style.css`. Test: `wasm-panel-check.mjs` checks
   the placeholder's `hidden` through pins, a reset and an empty
   snapshot, and that the stylesheet has the rule.
4. **After a crash the exit label still said "running"** (no outcome
   comes from a board that trapped), and in Firefox the status line
   went back to "Ready" at once, so the crash notice was only in the
   console. Fix: `control.js` emits `ended('crash' | 'stop')` when a
   power cycle sends nothing again (a Stop's cycle too), and `ready`
   after a cycle carries its notice; `main.js` shows `crashed (board
   restarted)` / `stopped (board restarted)` instead of "running"
   (`board stopped` after a halt) and keeps the notice before "Ready".
   Test: the Worker check `crash-ends-the-run` (`ended` is
   `["crash"]`, no outcome, `ready`'s notice is the crash's); the check
   `compile-time-loop-power-cycle` also asserts `ended` is `["stop"]`.
5. **Chromium was busy during a 1 M-line `say` flood**: main thread
   ~100 % (layout 30 %), rAF median 100 ms (10 fps), ~70,000 DOM nodes;
   Firefox kept ~60 fps. Cause: `term.js` made a `<div>` per line, so a
   frame of 128 KiB (~10,000 lines of `line N`) created 5,000 elements,
   removed as many, and laid out the whole scrollback. Fix: completed
   lines live in chunks, one `<div>` and one text node per 64 lines or
   16 K characters (each line ends in `\n`, `white-space: pre-wrap`;
   the character cap keeps the chunk that grows, and is laid out again,
   small when lines are 4,096 columns), appended with
   `appendData` and trimmed with `deleteData`, so the scrollback stays
   exactly 5,000 lines in ~80 elements; chunks have `content-visibility:
   auto` (`contain-intrinsic-block-size: auto 1216px`), so off-screen
   ones are not laid out; a frame also stops taking queued output after
   6 ms of decoding (besides the 128 KiB). Output is still acknowledged
   only once rendered, so backpressure and "nothing lost" hold. After
   (Chromium 158, site with the fixes): rAF median 16.7 ms (p95
   16.8 ms), main thread 19-20 % busy (script 10 %, layout 2 %),
   601-2,206 nodes in the document, 80 elements in the console, the
   last 5,000 lines consecutive, and the 1 M lines done in under 3.5 s;
   `loop { print "x" }` went from a 33 ms rAF median (p95 50 ms) to
   16.7 ms (p95 16.7 ms), its main thread 66 % busy (layout 22 %).
   Test: `wasm-term-check.mjs`'s `say-flood-dom` (1 M lines in 128 KiB
   writes: 5,000 lines in 79 chunks, every line right; 3.4 ms a frame
   median under node) and `chunks-keep-empty-lines-and-notes`.
6. **`^C` overwrote a half-drawn line** (`^Cne 536808`). The page
   threw away the `\n` after `line 536808\r` with the rest of the
   unrendered output (a Stop), and the board's echo `^C\r\n` started
   at column 0 of that line. Fix: when output is thrown away (queued
   bytes on `discard()`, or an old epoch's `out` message, which
   `control.js` now reports as `dropped` and `main.js` passes to
   `term.lost()`), the next output starts on a line of its own; with
   nothing thrown away (a Stop at the prompt) the echo stays `> ^C`, as
   on a board. Test: `wasm-term-check.mjs`'s
   `discarded-output-breaks-the-line`; the Worker check
   `stop-during-a-flood-drops-old-output`. In Chromium six Stops in a
   10 M-line flood left `^C` on its own line each time (twice after a
   half-drawn `li`).

The DOM stub the terminal and panel checks share is
`tools/wasm-dom-stub.mjs`. Re-checked in both browsers after the fixes:
Hold ends `button.raku`-style `react` with `pressed`; the placeholder's
computed `display` is `none`; `sleep 1.5` and `sleep 4` print `slept
1.5` and `slept 4` with no paused notice, `Supply.interval(2)` ticks at
0, 2 and 4 s, and stopping `sleep Inf` after 3 s shows none; a trap
leaves `crashed (board restarted)` and "The board crashed and was
restarted (safe boot): ... Ready: ..."; a Stop mid-flood draws `^C` on
its own line.
