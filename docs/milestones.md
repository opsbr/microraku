# Milestones

Milestones have exit criteria, not dates. (The design doc's milestone diagram
was not included in the exported draft; this list is the working version.)

| Milestone | Exit criteria |
| --- | --- |
| M0 Foundation | Workspace builds on host and for thumbv8m / riscv32imac / riscv32imc; `just gate` runs; ADRs for value tags and heap layout |
| M1 Host language core | `port-host` runs the Pico profile core (subs, closures, classes, roles, multi, arrays/hashes, exceptions, Failure, gather/take, react/whenever on `hal-fake`); the Raku `Test` module runs; spec tests pass, including in GC-stress mode; first fudged roast subset passes; difftest against Rakudo |
| M2 Blink on the board | A Raku blink program runs on a Pico 2 from the program partition; tethered REPL over USB CDC; tier-1 QEMU run with size and instruction-count budgets |
| M3 Interrupts and MMIO | `whenever` on GPIO edges and timers from ISRs via the event ring; `repr('MMIO')`; GC pause budget on the board |
| M4 Standalone REPL | Compiler on the board within its flash budget; regex literals decided for on-device REPL |
| M5 Packages | `use Foo::Bar` resolved by the host compiler from `lib/`, `use lib` and the package cache, with `unit module` and `is export`, linked into one image (install path and verifier unchanged); `microraku pkg add/install/update/remove/list/search` over the zef ecosystem index filtered to `MicroRaku::` distributions (META6.json `microraku` `min-version`, dependencies inside `MicroRaku::` plus the built-in `Test` and `Board`, trust tiers by auth, `microraku.lock` with checksums, a cache in the project); an offline fixture index keeps the gate off the network; a sample `MicroRaku::` package installed into a program runs on the Pico 2 under `just test-hw` |
| M6 RP2040 | `ports/rp2350` becomes `ports/rp2`, one port for the RP2040 and the RP2350 (chip features, board definitions as data, `rp2-logic` with both chips' tables); the Pico 2 still passes `just test-hw` within its M5 budgets, except keys renamed or re-based in M6 with the reason in `budgets.toml` (the per-board `[hw.pico2]`/`[gc.pico2]` tables, `microraku_pico2_bytes`, the icounts and sizes the boot-RAM cuts change, `repl_rust_heap_peak_bytes`); `just check` builds the core crates for `thumbv6m-none-eabi` and checks `ports/rp2` for both boards and the Pico's tethered profile; tier 1 runs thumbv6m code on `mps2-an505` with unaligned-access trapping, the Pico's RAM split and its own size, instruction-count and stack budgets; `just test-hw` passes on a Pico 1 (RP2040), chosen by `runners.local.toml` and its USB serial and run under its own lock, with exactly the expected skips of ADR 0014 D8 (18 files tagged `chip rp2350`, `gc-free` or `max-depth 32`); a deliberate stack overflow on the Pico 1 ends in a watchdog reset that safe boot reports; the Pico 1's flash, RAM (`[ram]`: static, thread stack, Rust heap after boot, GC heap free after boot, exact) and GC-pause (`[gc.pico]`) budgets recorded in `budgets.toml`; `examples/blink.raku` installs on the Pico 1 and autoruns after a reset; the Pico's default size profile is chosen by ADR 0014 D3's acceptance (≥ 48 KB of GC heap free after boot, the `t/repl` transcripts on its console including `programs-*.txt` and the depth-20 variants, a program holding 40 KB live, the overflow check): either the standalone REPL runs, or the board ships tethered-only and says so (banner, console, `HELLO`/`--info`, `docs/board.md`); Num is f64 on both chips, and on the Pico 1 `t/spec/num.raku`, `math-exact.raku`, `coercions.raku`, `int64.raku`, `num-edges.raku`, `t/diff/nums.raku` and `t/hw/num-rom.raku` pass, with the Num micro-benchmarks recorded in `[hw.pico]`; images carry `?abi` and, with MMIO, `?mmio`, and `HELLO` reports the chip and the REPL kind, with the bytecode format still 1.2 and the tether protocol still 1 (ADR 0014) |
| M7 Second port | ESP32-C6/C3 port (RISC-V) |
| M8 Distribution | Not designed yet. Expected: releases built from the board definitions (one firmware per chip and size profile plus a board blob, ADR 0014 D6), prebuilt images diagnosable by `?abi`/`?mmio`, a host release that talks to every board firmware of the same release |

## Status

- **M0, M1:** done (host core, coroutines, gather/take, react/whenever).
- **M2:** done on 2026-12-03 on a Pico 2 (RP2350 A4). `examples/blink.raku`,
  installed with `--install`, blinked the LED five times on its own after
  a reboot (seen). Run with `microraku --board auto` it finishes in real
  time with exit 0, and GPIO 25 reads back high and low as driven. The
  tethered REPL runs over USB CDC.
  `just test-hw` (picotool, no button) passes 65/65; tier 1 has size and
  instruction-count budgets. Not yet checked on hardware: a GPIO edge
  from a real button, safe boot after crashes, and edge latency (M3).
- **M3:** done on 2026-12-03 on the same Pico 2 (RP2350 A4, 150 MHz, no
  wires: only the LED and floating GPIO 2/3). `just test-hw` passes 82/82
  (tier-1 programs equal to the host, then the board-only `t/hw` set within
  `budgets.toml` [hw] and [gc]); measured over 4-8 runs:
  - **GPIO edges from the interrupt through the event ring to
    `whenever`:** `t/hw/edges.raku` (14 tests): pad edges made by
    switching a floating pin's pull arrive in order, each stamped inside
    the call that made it, none spurious in 200 ms; 100 edges at 100 Hz
    all arrive; a 40-edge flood delivers 32 and `.dropped` counts 8; no
    stale edge after `Pin.new`. `t/spec/board-pull.raku` prints the same
    on host, QEMU and board. Edge stamp to `whenever` body: median 1.57
    ms idle (`t/hw/latency-idle.raku`), 1.70 ms with collections running
    (`latency-gc.raku`, max 24.8 ms); PWM-made edges 0.88 ms idle.
  - **Timers from the interrupt:** `t/hw/timers.raku`: a 10 ms
    `Supply.interval` ticks at most 0.6 ms late and drifts 3-16 µs over
    3 s; `sleep 0.01` overshoots 0.44 ms (median); no sleep returns
    early. A mostly idle program spends 93% of its run in WFI.
  - **`repr('MMIO')`:** `t/hw/mmio.raku` (46 tests) reads and writes SIO,
    `IO_BANK0`, `PADS_BANK0` and the raw `TIMER0` count, and gets each
    refusal as an `X::MMIO` (flash pins, spinlocks, interrupt enables,
    `IRQOVER`, unmapped addresses) without the board noticing;
    `t/spec/mmio.raku` and `t/qemu/mmio-sio.raku` print the same on host,
    QEMU and board; `t/hw/mmio-edges.raku` (12 tests) drives GPIO 2 with
    a PWM slice set up from Raku and receives every edge at 100 Hz, with
    stamps within 160 µs of the PWM's schedule under GC load.
  - **GC pause budget:** `gc.max_pause_us` 28,500; measured 22.5 ms with
    100 KB live in the 384 KiB heap (`t/hw/gc.raku`; 23.8 ms seen from
    Raku).
  - **Robustness:** a listened pin driven at 1 MHz no longer gets the
    board reset by its watchdog (`t/hw/edge-storm.raku`: a 0.5 s react
    ends after 0.54 s; a 10 s storm was survived), and a finished react's
    data is freed (a 100 KB array after a 2,000-sample react fits).
  Not verified on hardware: edges from a real (bouncing) button and the
  edge task's lost-edge recovery, safe boot after real crashes, the
  `IRQOVER` hang the allow-list prevents, idle current. Open: while an
  edge storm keeps the event ring full, timer ticks are dropped too
  (docs/board.md, "Edge storms"); react/supply paths cost 3-4% more
  instructions than before ADR 0011 (not profiled).
- **M4:** implemented on 2026-12-03 (ADR 0012), on the host simulator,
  the QEMU board and a Pico 2. The whole parser and compiler are on the
  board (tether firmware 577,504 B, Pico 2 firmware 610,972 B with its
  prelude; `vm_compiler_bytes_max` 577,504 against a 768 KiB design
  ceiling); the M33 firmwares have a 320 KiB GC heap, a 128 KiB Rust heap
  and a ~48 KiB stack; the board compiles with `max_depth` 32; out of
  memory and out of stack while compiling are errors; the plain serial
  console is the REPL (`:help`, history, Ctrl-C/D, type-ahead) and prints
  the host REPL's transcripts (`t/repl`); regex literals behave as on the
  host (same compiler, no board dialect). Exit criteria met: the
  compiler is on the board within its flash budget, and regex literals
  are decided.
  **Verified on the Pico 2** (RP2350 A4, `just test-hw` 85/85 on the
  final firmware, 2026-12-03; ADR 0012 "Verified on a Pico 2" and
  "Second review"): every board transcript over the USB console, typed
  and pasted (26 runs; `run-none.txt` with blink uninstalled for the
  moment), Ctrl-C of `sleep 30`, a 300-byte line typed and inside a
  pasted sub (the paste's rest discarded, none of it run), three 2 KiB
  floods (out of memory while compiling; Rust heap 48,784 -> 49,005 ->
  49,005 bytes), constants of 1,000-19,000 bytes (compiled or refused,
  no reset), `microraku --board -e` and `--install` after REPL use;
  by hand: the reviewers' reconnect scripts (11 close/reopen cycles with
  a half-typed line, no stale input), their 5.5 KB paste (the first line
  ran, 5,466 bytes discarded, the next typed line ran), `microraku
  --board -e` while `BEGIN { loop { } }` ran (exit 0, the console usable
  after), a 100 KB `note` (cut at 4 KiB with a notice) and `say`.
  Measured there: a typed line answers in 5.7-5.8 ms (median, Enter to
  prompt over USB), the slowest transcript compile 14-15.4 ms, a compile's
  Rust heap at most 12,501 B, the deepest compile 34,605 of 50,736 B of
  stack, GC pause 20.65 ms. Costs of the RAM split, recorded and
  re-based: latency-gc's idle share 12.8% -> 10.1-12.6%, PWM edge latency
  under GC median 1.6 -> 1.8-2.4 ms and worst 24-26 -> 30-31.5 ms. Not
  verified on hardware: Up/Down history in a transcript (driven by hand
  in the review only). Known gap: `die` with a message larger than the
  free Rust heap still resets a board (checked on QEMU).

- **M5:** implemented on 2026-12-03 (ADR 0013), on the host, the QEMU
  board and a Pico 2. Not committed yet. `use` of modules from `use lib`,
  `-I`, the project's `lib/` and `microraku.lock` packages, linked into
  one image with the program (bytecode format, verifier and install path
  unchanged); `microraku pkg add/install/update/remove/list/search/check/
  prune` over 360.zef.pm filtered to `MicroRaku::` distributions, with
  trust tiers, `microraku.lock` (sha1 and sha256) and the project's
  `.microraku/` cache. The fixes of three independent reviews (ADR 0013,
  "Review fixes") are in, each with a regression test.
  **Host** (final tree): `just gate` exit 0 (unit 645, 13 doc, 103
  `ports/common`, 39 `rp2350-logic`; spec 57 files, 1,385 tests; difftest
  30/30 against Rakudo 2026.09, including `modules-nested`); the spec
  suite again under `MICRORAKU_GC_STRESS=1` (57 files, 1,385 tests); the
  `pkg` path offline end to end in the gate (fixture registry, `pkg
  install`, the app on the host, `--compile`, a simulated board with
  `--board` and `--install`, tampered and missing installs); hostile
  inputs by test: committed `.microraku`/`tmp`/`dists` links (nothing
  outside the project touched), odd elements in the index (depth 100 and
  200,000, a 70-digit number, a 1.1 MB string, a lone surrogate) next to a
  good entry, terminal escapes in registry text. Read-only checks
  against the real 360.zef.pm (by the phase-2 agent, not repeated):
  `pkg search` and a 304 revalidation (no `MicroRaku::` distribution is
  published yet).
  **QEMU** (`just test-qemu` exit 0): 82 programs on the M33 equal to the
  host, including `t/qemu/modules.raku` and the three `t/spec/modules`
  files; the tether checks 19/19, every REPL transcript (the module
  transcripts on the host and tethered REPLs, including a module whose
  mainline dies).
  **Pico 2** (RP2350 A4, `just test-hw` 90/90 in 108 s, 2026-12-03):
  everything of M4 plus test 90: `pkg install` from the offline fixture
  registry, the app's `main.raku` equal on the host and the board, the
  app installed with autorun (36 of 40 blink lines seen on the console
  after the reset, then `done`), the standalone REPL after it with the
  program's import, a linked dependency, and the refusals (a module not
  linked, an adverb, the program's module after `:new`). Firmware
  640,272 B (`microraku_rp2350_bytes`), the QEMU tether firmware 607,552
  B of the 768 KiB ceiling; `just budgets` 27 ok, 0 regressed (with the
  tier-2 log: 34 improved, 0 regressed). The board was left running this
  firmware with `examples/blink.raku` installed.
  Not verified: a real HTTPS download of a published package (none
  exists), Windows, `pkg check`'s compile hook (not wired to `modules`),
  whether the `zef:microraku` org name is free (registering it is the
  maintainer's decision, before any release). Known gaps: the board's
  standalone REPL does not check qualified names against what was
  loaded; the `our` subs of a nested `module X { }` block are installed
  when its statement runs (PROFILE.md, Simplified); a REPL line whose new
  modules include one that dies forgets all of that line's new modules.

- **M6:** designed on 2026-12-03 (ADR 0014, accepted after review), in
  progress: ADR 0014's "M6 status notes" record each step that landed
  (step 6, 2026-12-03: `?abi`/`?mmio`, the `HELLO` chip and REPL kind,
  `Pin.new('LED')`, `Board::name()`/`Board::chip()`, the tethered
  profile's text). No RP2040 is on the runner yet; the design rests on M33
  measurements, on real `thumbv6m-none-eabi` code run on QEMU
  (`mps2-an505`, all 82 tier-1 programs pass with unaligned accesses
  trapped, with the M33's RAM split; flash +3-4%, stack +12%,
  instructions +20%) and on the RP2040 datasheet. Planned: the
  standalone REPL on the Pico 1 with `max_depth` 20, a 32 KiB thread
  stack (handlers on their own 4 KiB in SRAM5), a 96 KiB Rust heap
  shrinking to 64 KiB after cutting the VM's boot RAM (ESTIMATE ~82 KB
  of GC heap free for programs, ~94 KB tethered-only), with a `tethered`
  size profile as the fallback if the Pico 1 does not meet ADR 0014's
  acceptance; Num f64 with add/sub/mul/div through the RP2040 boot ROM
  (conversions stay IEEE, subnormals flush to zero); a 2 MiB flash plan
  (768 KiB firmware, 2 x 256 KiB slots, 128 KiB prelude, 632 KiB
  littlefs). Step 5 (2026-12-03): the Pico's firmware builds in both
  size profiles (`just firmware pico [tethered]`: 619,332 B of firmware
  with the compiler, 349,372 B tethered, plus the 63,440 B prelude; 25,072 B
  of static RAM, so 141,840 B of GC heap), with the split stacks and MPU
  guards, boot2, the stack-paint lockup classification, the RP2040-E1
  watchdog, the RP2040 MMIO table and pins, and the boot-ROM double
  shims; it boots and runs the standalone REPL on the rp2040js emulator
  (79,648 B of GC heap free after boot there). Step 7 without a Pico 1
  (2026-12-03): `tools/run-hw` runs every board definition's pool
  (`runners.local.toml`, `MICRORAKU_HW_BOARDS`; a configured board that
  is not attached bails out), the per-board `[hw.pico2]`/`[gc.pico2]`
  and `[hw.pico]`/`[gc.pico]` tables (the Pico's not set) and the exact
  `[ram]` table (the Pico 2's recorded, the Pico's from its ELF only),
  `t/hw/gc-40k.raku`. Nothing has run on a Pico 1 yet.
