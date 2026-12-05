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
| M6 RP2040 | `ports/rp2350` becomes `ports/rp2`, one port for the RP2040 and the RP2350 (chip features, board definitions as data, `rp2-logic` with both chips' tables); the Pico 2 still passes `just test-hw` within its M5 budgets, except keys renamed or re-based in M6 with the reason in `budgets.toml` (the per-board `[hw.pico2]`/`[gc.pico2]` tables, `microraku_pico2_bytes`, the icounts and sizes the boot-RAM cuts change, `repl_rust_heap_peak_bytes`, and `edge_gc_latency_median_us`/`edge_gc_idle_pct_min` of `[hw.pico2]`, whose figure is bimodal on the M5 firmware too); `just check` builds the core crates for `thumbv6m-none-eabi` and checks `ports/rp2` for both boards and the Pico's tethered profile; tier 1 runs thumbv6m code on `mps2-an505` with unaligned-access trapping, the Pico's RAM split and its own size, instruction-count and stack budgets; `just test-hw` passes on a Pico 1 (RP2040; since 2026-12-04 the user's Arduino Nano RP2040 Connect stands in for it, the user's decision, ADR 0014's note "First RP2040 silicon"), chosen by `runners.local.toml` and its USB serial and run under its own lock, with exactly the expected skips of ADR 0014 D8 (18 files tagged `chip rp2350`, `gc-free` or `max-depth 32`); a deliberate stack overflow on the Pico 1 ends in a watchdog reset that safe boot reports; the Pico 1's flash, RAM (`[ram]`: static, thread stack, Rust heap after boot, GC heap free after boot, exact) and GC-pause (`[gc.pico]`) budgets recorded in `budgets.toml`; `examples/blink.raku` installs on the Pico 1 and autoruns after a reset; the Pico's default size profile is chosen by ADR 0014 D3's acceptance (≥ 48 KB of GC heap free after boot, the `t/repl` transcripts on its console including `programs-*.txt` and the depth-20 variants, a program holding 40 KB live, the overflow check): either the standalone REPL runs, or the board ships tethered-only and says so (banner, console, `HELLO`/`--info`, `docs/board.md`); Num is f64 on both chips, and on the Pico 1 `t/spec/num.raku`, `math-exact.raku`, `coercions.raku`, `int64.raku`, `num-edges.raku`, `t/diff/nums.raku` and `t/hw/num-rom.raku` pass, with the Num micro-benchmarks recorded in `[hw.pico]`; images carry `?abi` and, with MMIO, `?mmio`, and `HELLO` reports the chip and the REPL kind, with the bytecode format still 1.2 and the tether protocol still 1 (ADR 0014) |
| M7 Real-time runtime | GC pauses (ADR 0015): the stop-the-world fixes (the `gc` crate at opt-level 3, a table-driven sweep, a resumable mark stack, no allocation per event in the runtime's own path), lazy sweep with bounded allocation, `GC` control from Raku (`collect`, `info`, `threshold`, idle collection, the GC interval log), `--print-allocs`, and boot objects out of the mark, each step within ADR 0015 D10's targets or recorded against them (Pico 2 pause <= 10, then 7, then 5 ms; the Pico 1 and the v6m lane by ratio to their M6 values); incremental SATB marking decided by a tier-1 prototype and its go/no-go gate, not shipped; constant tables (ADR 0016): bytecode format 1.3 with `LIST`, `MAP` and `PAIR` image constants read in place from flash, `constant` evaluated at compile time into the image, `constant @x = <Seq>` a List and `%`/`$` coercions as in Rakudo, immutability errors with Rakudo's messages, compile-time code refused the board's devices; the gate, GC stress, both QEMU lanes and `just test-hw` pass, budgets re-based with reasons |
| M8 Playground | `ports/wasm` (ADR 0017): the board runtime and `hal-fake` built for `wasm32-unknown-unknown` behind a hand-written ABI, run in a Worker (sleep, `react`/`whenever` and timers without ASYNCIFY), a page (`web/`) with the board's REPL, an editor with Run/Stop/Install/Reset and a virtual board panel (the LED and the pins a program configures, outputs' duty, inputs as buttons); `just playground` builds `target/playground/` from a clean checkout in the flake, `just playground-serve` serves it locally; `just test-wasm` passes (every `t/spec` file but the three module tests, every board transcript typed and pasted, the examples, the real-time and Worker checks); the wasm within 1.125 MiB raw and 460 KiB gzip (ADR 0017 D8, raised from 1 MiB and 400 KiB on 2026-12-04) with `[wasm]` budgets recorded and no absolute paths; in Chrome and Firefox blink, button presses (mouse, touch, keyboard), mmio-blink, the REPL with history, IME and Ctrl-C, Stop of `loop { }`, Run during a running job, Install + Reset with autorun and a forced trap's power cycle work, with a keyboard-only and a screen-reader pass recorded; publishing documented, not done (the maintainer's decision) |
| M9 Second port | `ports/esp` (ADR 0018) for the ESP32-C6, the ESP32-S3 and the ESP32-C3, in that order, on Rust 1.95 and esp-hal 1.2.3 (the S3 on Espressif's `esp` toolchain): **M9a "built and emulated"**: `just check` builds every ESP board, tier 0 tests their logic, tier 1 runs the RV32 lanes and Espressif QEMU's `esp32c3`/`esp32s3` firmware lanes (the Xtensa half after the user's toolchain run), budgets recorded; **M9b "on silicon"**, per chip: `just test-hw` on an Arduino Nesso N1 for the C6 (the C6-DevKitC-1 until D14's second 2026-12-04 amendment), an Arduino Nano ESP32 for the S3 (internal heap and `gc-psram`; the S3-DevKitC-1 until D14's 2026-12-04 amendment) and a C3-DevKit-RUST-1 with the expected skips, blink installed and autorun, overflow and crash-loop safe boot, `[hw]`/`[gc]`/`[ram]` recorded (ADR 0018 D14) |
| M10 Distribution | Releases (ADR 0019): per-board builds from the board definitions (8 boards), a flat release directory (UF2s, merged ESP images, prelude blobs, static musl hosts for x86_64 and aarch64 Linux, the playground, `manifest.json`, `SHA256SUMS`, third-party licences), versions `X.Y.Z+g<hash>` with a build id the host checks against the board, `xtask release` reproducible on one machine, a CI workflow committed disabled; `microraku doctor`, `flash`, `console` and `watch`; the USB drive ("save `main.raku` and it runs") on boards that can do it, verified on the Pico 2; signing, tagging and publishing are the maintainer's (ADR 0019 D13); no ESP firmware is published for a chip whose M9b is open |
| M11 Checked rooting | ADR 0020 D1, D2, D5 and D3's reference update, with the maintainer's go-ahead (its step 0's measurements and prototypes are M11's first step): the `Gc` move token, branded `Local`s and scoped `Root`s, `Fresh` with its debug epoch, natives and continuations as `(vm, cx, args)`, constructors that take roots, vm-core's operations, `Args`, `Ctl` and `CallReq` without heap values, the slot visitor and the reference update over every root kind, the audited raw holders under clippy's `disallowed_methods` (run by `just check`) and `[rooting] raw_holders_max`; the incremental prototype deleted; `just spec-move` (a partial mover with quarantined, poisoned copies) passes, its subset in the gate; `.WHICH` and `Mu.Str` print stable ids in every profile; the `compile_fail` tests; the gate, and in `nix develop .#esp` `MICRORAKU_REQUIRE_ESP=1 just check` and `just test-qemu` (the Espressif QEMU lanes), `just test-wasm`, `just test-hw` on the boards attached; tier-1 instruction counts within ±1% on the whole suite (a miss goes to the maintainer, with its figures, as a re-base or a redesign); flash measured against D6; while it runs, no other code change to the core crates or the ports (M9b's hardware-only runs go on) |
| M12 Size | ADR 0021, after M11, with the maintainer's go-ahead: step 0's measurements (feature symbols, string duplicates, the boot set's write census by object, the Rust heap's idle breakdown); the boot heap built on the host and kept in flash above the RAM arena as an entry of the prelude blob (on ESP boards moved to the `mr_prelude` partition, which `tools/run-hw`, the QEMU merged images, M10's `xtask release` and `microraku flash` then write: a prelude `.bin` per ESP board at its plan's `mr_prelude` offset (`0x20_2000` on `ESP_4MB`, `0x30_2000` on `ESP_S3_8MB`), amending ADR 0019 D2, D5 and D10), with its state record and allocation table, `make_writable` and a store into flash that panics; the section's CRC and the builder's source digest embedded in the firmware and no fallback (a mismatched section refuses to start; a stale `MICRORAKU_BIN` or a blob from other sources fails the firmware build); `pico2_gc_free_after_boot_min`, `heap-free-boot-v6m_min` and the `esp32c3`/`esp32s3` QEMU after-boot keys up by ≥ 48 KB; every ESP app image and every blob fits (the S3 lines with `MICRORAKU_REQUIRE_ESP=1` in the esp shell); tier-1 counts within +1%, a method-call-heavy program at most 5% slower on a Pico 2 and an ESP board (an ESTIMATE threshold: if missed, ADR 0021's open-question lever, the class method tables copied into RAM); the word-for-word test on every lane that exists by then; after the pre-M10 size pass, D4's `f64` parser, compressed messages and prelude without line tables (Pico 2 tethered −20 KB or more from step 1's figure); the `num-math`, `mmio` and `sprintf` features with stub natives and `HELLO`'s feature bits, their `requires` tags with expected skips for every board and variant; the RAM knobs and per-board Rust-heap limits and idle figures, with the host running `t/spec` on tier 0 under class M's Rust-heap limit and GC-heap floor; M12 does not build the class M lane: the lane, class M's budgets and its stack are M13a's (ADR 0021 step 4) |
| M13 micro:bit | ADR 0022, after M12, with the maintainer's go-ahead: **M13a "built and emulated"** (it needs the board once, for step 1's smoke firmware): `nrf-logic` and the board-model and flash-plan additions in tier 0, `thumbv7em-none-eabihf` in `just check`, a smoke firmware's answers on the board (no-init RAM across a watchdog reset, the debug interface after a break reset), `ports/nrf` built and linked within its pages with D4's headroom or the headroom the maintainer chose, the program slot fixed by D4's rule (the larger of 28 and 24 KiB that leaves 8 KiB of headroom; on today's estimate 24 KiB needs credits not yet measured, and without them the maintainer chooses among 20 or 16 KiB slots, ADR 0021's levers and less headroom) and frozen before the board's first release, the `mps2-an386` lane (ADR 0021 D7's class M lane, which M12 leaves to M13a) with the micro:bit's split in `just test-qemu`, class M's `[qemu]`, `[ram]` and `[flash]` budgets, `t/spec` on it under class M's limits and the word-for-word test on its own `boot-check` build, and the thread stack, Rust-heap idle figure and 56 KiB GC-heap floor set from its measured peaks (on today's estimate the stack rule's 29 KiB leaves 53,488 B of GC heap, under the floor; if the measurements agree, the maintainer chooses: ADR 0022's Decision 8); **M13b "on silicon"**: console and tether through DAPLink at the measured line speed, the break reset and `--board auto`, then `just test-hw` on the user's micro:bit v2 with the expected skips (every board and variant gets entries for its new tags), blink installed and autorun, overflow, panic and a Rust hang reported by safe boot, `now` checked against the host, `[ram]`/`[flash]`/`[hw]`/`[gc]` recorded |
| M14 Moving collector | ADR 0020 D3, D4, after M13 (so after M11 and M12), with the maintainer's go-ahead: sliding compaction behind `compact` (`GC::compact`, the forwarding table reserved per board, `spec-move` with the real compactor, the fragmentation program passing on every board with `compact` and listed in the expected skips elsewhere, `compact_pause_us` measured on a Pico 2 and the PaperS3, the esp-shell checks of M11 passing with the `gc-psram` build non-moving); then the young generation's prototype behind `young` and its go/no-go gate per chip (ADR 0020 D4): for the chips with a counted tier-1 lane (the M33, v6m, rv32imac and rv32imc lanes, the stand-ins for the Pico 2, the Pico, the C6 and the C3) Num counts −30%, the suite +2% at most, flash within the prototype's measured figure, and pauses, MMU and edge latency no worse on a tier-2 board of that chip; a chip with no tier-2 board yet (today the Pico, the C6 and the C3) stays without `young` until one runs and its gate is run again; the Espressif QEMU lanes count no instructions and only run the suite with `young` on, so the S3 is judged on the PaperS3, each figure a median over three layout-varied builds with `young` against three without: `num_add_us` −30%, `num_base_assign_us`, `num_base_int_add_us`, `const_read_heap_us` and `const_table_runtime_build_us` +2% at most (the barrier's cost), flash, and `[gc.esp32s3-papers3]`'s pause and MMU and the edge latencies no worse; the three builds without `young` are measured first, and if any of those four figures spreads by more than 2% across them the S3 stays without `young`; a board gets `young` only if its chip's gate passes |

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
  (boards/pico2/README.md, "Edge storms"); react/supply paths cost 3-4% more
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
  board and a Pico 2, committed as 99d7dd9. `use` of modules from `use lib`,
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
  progress: everything that can be done without RP2040 silicon was done
  and verified by 2026-12-03, and since 2026-12-04 the exit criteria that
  need it are read on the user's **Arduino Nano RP2040 Connect**
  (`nano-rp2040`, RP2040 rev B2), which stands in for the Pico 1 (the
  user's decision: no Pico 1 is on the bench), and hold there (below).
  ADR 0014's "M6 status notes" record each step (1-7), the review's
  fixes and the note "First RP2040 silicon".
  Done and verified on the host, on QEMU (both lanes) and on the Pico 2:
  `ports/rp2350` became `ports/rp2`, one port for both chips with board
  definitions as data (`rp2-logic`, both chips' tables tested on the
  host); `just check` builds the core crates for `thumbv6m-none-eabi`
  and checks `ports/rp2` for the Pico 2 and the Pico in both size
  profiles (and the Pico's `test-commands` build); the boot-RAM cuts (256
  roots, natives and global names as tables in flash); tier 1's thumbv6m
  lane (`just test-qemu`: ARMv6-M code on `mps2-an505` with unaligned
  accesses trapped; its tether board has the Pico's RAM split and runs
  every t/qemu, t/spec and examples program, 8 skipped by tag; 79,264 B
  of GC heap free after boot, Rust heap idle 11,913 B, run-path stack
  peak 24,956 of 32,768 B; its own size, instruction-count and stack
  budgets); the RP2040 chip support (step 5: boot2, PSP/MPU split stacks,
  stack-paint classification, E1 watchdog, the RP2040 MMIO table, boot-ROM
  doubles, E14-safe UF2s) builds: 688,932 B of firmware with the compiler,
  420,696 B tethered (25,060 / 25,044 B of statics); `?abi`/`?mmio`,
  `HELLO`'s chip and REPL kind, `INFO` in pages (no key dropped),
  `Pin.new('LED')`, `Board::name()`/`Board::chip()`, the tethered
  profile's text; `tools/run-hw` with board pools, per-board budget
  tables, `[ram]`, the expected-skip check (`boards/<board>/expected-skips.txt`),
  the deliberate-overflow check (a `test-commands` firmware), a
  tethered-only firmware and its self-test `tools/test-run-hw`. The
  Pico 2 still passes `just test-hw` (103 tests: 7 skipped by tag,
  exactly its expected set; the overflow resets in ~1 s with "restarted
  after a fault"; also run in the tethered profile) within its budgets,
  with the Num micro-benchmarks and the 40 KB latency-under-GC figures
  recorded in `[hw.pico2]`. Rejected review finding: a `constant` calling
  `Board::chip()` is not folded, so it already gives the chip the image
  runs on.
  **The RP2040 on silicon** (2026-12-04, the Nano RP2040 Connect; ADR
  0014's note "First RP2040 silicon" has each criterion): the first run
  passed 113 of 118 and found five things, all fixed: `board-names.raku`
  and `mmio-blink-rp2040.raku` assumed a Pico's pins (now board-aware;
  the latter compared with an expected `.out`, since the host simulates
  only the RP2350's registers), `t/hw/edges.raku` failed on the edge
  decoder's order and, likely, on the pad's Schmitt trigger, which
  embassy-rp turns off (both fixed; it passed in every run since),
  `gc-idle-40k.raku`'s live set was 64 KiB, not
  40 KB (fixed; its idle share is recorded, not targeted, on the RP2040,
  ADR 0015), and the deliberate overflow reached the HardFault handler
  instead of locking the M0+ up, so the handler now records it ("restarted
  after a stack overflow" 0.5-1.05 s after the request, not D1's lockup
  and 8 s watchdog). Then three runs passed **119 of 119** each with
  exactly the board's 20 expected skips (D8's 18 and ADR 0015's two).
  The new deliberate hang showed the watchdog's reset 8,070-8,073 ms
  after the request (the console leaving USB), the board answering again
  at 8,585-8,595 ms with "restarted after a hang: watchdog": RP2040-E1's
  doubled `LOAD` gives the 8 s period, measured on silicon for the first
  time. D3's acceptance holds (77,824 B of GC heap free after boot, the
  transcripts with `programs-*.txt` and the d20 variants, 40 KB live, the
  overflow), so the RP2040's default size profile stays the standalone
  REPL; the Num files and `t/hw/num-rom.raku` pass on the boot ROM;
  `examples/blink.raku` installs and an installed program autoruns after
  a reset; the `chip rp2040` files pass; `[ram]`'s after-boot keys
  (77,824 B, Rust heap 12,232 B), `[gc.nano-rp2040]` and
  `[hw.nano-rp2040]` are recorded. So every M6 criterion that needed
  RP2040 silicon holds on the Nano as amended (two deviations: the board
  was found without a `runners.local.toml` table, and `examples/blink.raku`'s
  own autorun is not a separate check); recording M6 as done is the
  maintainer's call. Not checked by these runs: the Pico 1's own
  definition (`pico`, whose `[hw.pico]`/`[gc.pico]` stay 0), the
  tethered profile on an RP2040, the PSM-reset test of safe boot, the
  stack paint surviving a watchdog reset, a UF2 copied onto the BOOTSEL
  drive and the boot ROM's version. The BOOTSEL serial is not the flash
  unique ID: the RP2040's boot ROM reports a 12-digit serial of its own,
  so `tools/run-hw` adopts the console's after flashing.
  M7 starts with these open: the maintainer's go-ahead (2026-12-03) is
  to work through M10, leaving what needs a Pico 1 UNVERIFIED; ADR
  0015's Pico 1 column is then measured on the v6m tier-1 lane only.

- **M7:** done on 2026-12-04 (ADRs 0015 and 0016, each accepted after
  review), verified on the host, on both tier-1 QEMU lanes (the M33 and
  the thumbv6m lane with the Pico's split) and on a Pico 2 (RP2350); the
  Pico 1 (RP2040) items are UNVERIFIED (no Pico 1: its column is the v6m
  lane's). GC pauses (ADR 0015): "metrics first" (per-phase pause
  counters, net allocation, the `GC` module, `xtask mmu`), step 1 (D2,
  D3: `gc` at opt-level 3, the table sweep, a depth-first mark stack in
  the heap's region, an event path that allocates only the event), step
  2 (D4-D6: lazy sweep, per-size free lists, `Vm::idle`, `GC::threshold`,
  `GC::idle`, `--print-allocs`), step 3 (D7: the boot objects sealed out
  of the mark, a store check with a remembered set) and step 4 (D8: an
  incremental SATB prototype, never in firmware). Constant tables (ADR
  0016): format 1.3 with `LIST`, `MAP` and `PAIR` image constants read
  in place, the compile-time value writer, D4's sigil coercions and
  Rakudo's mutation messages, D6's compile-time visibility (earlier
  constants mirrored, earlier subs), constants evaluated on the computer
  for tethered compiles (D8), and the image-object stress mode, the
  method-table test and the `[qemu]`/`[hw]` budgets (D10).
  ADR 0015 D10, measured against its targets (tier 1 in instructions):

  | Step | Tier 1 (M33) | Pico 2 | Pico 1 column (v6m lane) |
  | --- | --- | --- | --- |
  | 1 | react-blink pause 0.57M (<= 0.85M) | pause 4.6 ms (<= 10), `.edges` under GC max 4.9-7.9 ms (<= 14) | react-blink 0.36x M6 (<= 0.55x) |
  | 2 | react-blink 0.54M (<= 0.65M), MMU(1M) 44% (>= 30%), gc-idle 100% at idle (>= 90%); **not met**: alloc search gc-churn 38k (<= 20k) | pause 4.3 ms (<= 7), MMU(10 ms) 51% (>= 25%); **not met**: alloc max 279-376 us (<= 300) | recorded |
  | 3 | react-blink 0.33M (<= 0.45M), MMU(1M) 65% (>= 50%), suite -4.4% (<= +2%); **not met**: gc-churn 647k (<= 611k) | pause 2.7 ms (<= 5), `.edges` under GC max 6.2 ms (<= 10), MMU(10 ms) 64% (>= 45%) | 0.20x / 0.25x M6 (<= 0.25x) |
  | 4 (D8 gate) | fast path 2.78% of the suite, slices 47k, no fallback; **failed**: gc-churn MMU(1M) 28% (>= 70%) | **no-go** (no named application) | **no-go**: fast path 5.8% of the suite, react-blink +15% |
  | final (2026-12-04) | react-blink 328,403, gc-churn 647,220 (v6m 429,552 and 883,773), MMU(1M) 65.4% and 35.2%; alloc search gc-churn 34,679 (still over 20k) | pause 2,685-2,691 us (40 KB live 1,608-1,612), `.edges` under GC max 6.87-6.92 ms, MMU(10 ms) 63-64%; alloc max 267-371 us (over 300 in the worst run) | v6m MMU(1M) 54.7% and 11.6% |

  D8: **no-go** on both boards; real time stays soft, with the measured
  numbers in `docs/design.md`. ADR 0016 on the Pico 2: an installed
  4096-entry table adds 0 B of GC heap (six runs, ADR's 16 B), reads
  in 11.63-11.64 us from flash and RAM alike and 10.31 from a heap copy,
  the first line in 0.6 ms (built at run time: 336 ms); the v6m lane
  gives the Pico column (GC heap 0 B apart, the REPL session holding
  seven 256-entry table lines). Not met or found: the targets marked
  above; `.edges` latencies 10-20% above the GC half's alone, and the
  register-write lag's rise with the GC half (cause not found); Num
  benchmark and `sleep` figures that move with the XIP layout from build
  to build (budgets.toml). The review of the M7 work (GC safety,
  constants, process) found a free-list range check that wrapped on
  32-bit targets (a firmware panic from an ordinary program), a constant
  holding an earlier container constant failing to compile, lost sharing
  and exponential copies of shared containers, an infinite generator
  failing at compile time, and RAM-fallback, `.cache` and pin-name
  errors; all fixed on 2026-12-04 with regression tests (ADR 0015's and
  ADR 0016's status notes), and the image writing order changed to
  children first (format 1.3, unreleased). UNVERIFIED: everything that
  needs an RP2040 (`[gc.pico]`, `[hw.pico]` are 0, not measured).

- **M8:** built and tested on 2026-12-04 (ADR 0017 steps 1-6), then
  reviewed (the wasm runtime, the page, the process) and fixed the same
  day (ABI 3; ADR 0017's status notes); step 7's browser checklist ran
  headless in Chromium and Firefox the same day, and its six findings
  were fixed (below). The playground is a Pico 2 in a tab: the board runtime
  with `hal-fake` in `ports/wasm`, a Web Worker (`web/worker.js`) that
  steps it without ASYNCIFY, and a page with the editor, the board's
  console and an SVG board panel (`docs/playground.md`). `just
  playground` builds `target/playground/` and `just playground-serve`
  serves it on 127.0.0.1; nothing is published (the maintainer's step).
  - Met: `just test-wasm` passes everything but its size checks:
    - spec: 64 of 67 `t/spec` files (the 3 module tests are in
      `wasm-skip.txt`);
    - transcripts: 43 runs typed and pasted, plus `run-blink.txt` with
      blink installed;
    - examples: 3 as on the host;
    - the real-time checks;
    - the Worker checks (20, and the scheduler's 4 again on node's own
      MessageChannel):
      - 100 keys during `sleep 1` cost 101-123 `mr_step` calls (bound
        205);
      - a 5 s toggle loop at a 17,721 B Rust heap peak with GP25's
        median duty 50.0 %;
      - a 1 M-line `say` flood at at most 1,048,576 B unacknowledged,
        and 2,000 lines of 1,000 characters at a 211,186 B Rust heap
        peak;
      - the Stop handshake, Run during a running job (also with a page
        that acknowledges nothing), Stop cancelling a queued Run;
      - the power cycle 1.0 s after a Stop of `BEGIN { loop { } }`;
      - a 600 KB paste, a 360 KB and a 2 MB program: messages, no
        crash;
      - `sleep Inf` not polling, Reset not counted as a paused clock,
        13,600 B of Rust heap at the prompt, fast-forward waiting for a
        button, a crash keeping its output, a blocked page not
        power-cycling, a crash loop halting;
      - an installed program surviving a panic (its message in the
        notice) through the flash mirror and autorunning after Reset;
      - a crash ending the run (the page told, the notice kept), and a
        Stop during a flood reporting the output it dropped.
    - the terminal checks (`web/term.js` on a DOM stub: a 1 M-line
      flood in 79 chunk elements with every line right, empty lines and
      notes across chunks, a half-drawn line ended after a Stop,
      wrapping, at most 128 KiB a frame, the control keys) and the panel
      checks (`web/panel.js`: Hold, presses, switches, the "no pins"
      line and the `[hidden]` rule).
    - The spec and transcript parts are in the gate. The wasm has no
      absolute paths.
  - **The size ceilings of D8, met after a raise.** The wasm is
    1,087,936 B after `wasm-opt` and 438,429 B gzipped, which was
    39,360 B and 28,829 B over the first ceilings (1,048,576 B and
    409,600 B); it grew 22.6 % with M6-M7 against the firmwares'
    11-12 %, and the review fixes added 1,379 B. Leaving the test
    exports out (−18 KB / −6.5 KB) would not have got under either.
    Decided on 2026-12-04 (the lead, under the go-ahead through M10):
    the ceilings are 1,179,648 B (1.125 MiB) and 471,040 B (460 KiB),
    since the growth is the core's, not the playground's (ADR 0017's
    status notes). `[wasm]` in `budgets.toml` holds the size as a
    ratchet (with a 1,024 B / 256 B tolerance: the size depends a
    little on the checkout's path).
  - Decided by the measured rules: the page keeps a 1 MiB Rust heap
    (9 of 68 programs need more than a Pico 2 leaves to compile on the
    board); the spec and transcript parts of `test-wasm` joined
    `just test-host`.
  - **Step 7 in browsers, 2026-12-04**: D9's checklist, scripted, in
    Chromium 158 (headless, over CDP) and Firefox 160 (headless, over
    WebDriver BiDi) against the site at VERSION `2ad3b1a`, served on
    127.0.0.1:
    - Passed in both: blink (toggles 500 ms apart) and mmio-blink
      (250 ms); button presses by mouse on the button and on the SVG
      pad, Space and Enter (one press each), emulated touch, and an
      assistive `click()`; fast-forward waiting for a button; the REPL
      with history, Ctrl-U (no view-source tab), Ctrl-C at both prompts,
      Ctrl-D, Japanese text and synthetic IME composition; a soft
      keyboard's Backspace (`beforeinput`, synthetic) at 390 px width
      with no horizontal scroll; a 600 KiB paste cut to 64 KiB with a
      note; Stop of `loop { }` (25-41 ms to `exit 130`), Ctrl+. , Run
      during a running job, Stop right after a queued Run; Install,
      Reset with autorun, a forced trap (`#debug`) keeping the output
      before it, an installed program surviving the crash (safe boot,
      `:run`, autorun after Reset); 100 × `sleep 0.001` in 0.10-0.12 s;
      `loop { print "x" }` wrapping at 4,096 (60 fps in Firefox, 30 in
      Chromium before the terminal fix below, 60 after); `sleep Inf` with
      no `mr_step` calls and ~1 % CPU in the Worker; tab order with a
      visible focus ring, the editor's Tab capture (Esc then Tab, Ctrl+M,
      Ctrl+Enter), the accessibility tree's roles and names, the LED's
      state as text; no request to another host, no console error, no
      CSP violation.
    - Found and fixed the same day (ADR 0017's status notes, "browser
      findings and fixes", each with a regression test): Hold never
      drove the pin; waits over 1 s overran (`sleep 4` took 10 s) with a
      false "clock paused"; the "No pins configured yet" line stayed
      visible; a crash left the exit label at "running" (and Firefox's
      status line dropped the notice); Chromium ran a 1 M-line `say`
      flood at 10 fps with its main thread ~100 % busy (now 60 fps,
      ~20 % busy, 600-2,200 DOM nodes instead of ~70,000); `^C` overwrote
      a half-drawn line after a Stop. Re-checked in both browsers on
      the fixed site.
    - NOT checked: real touch hardware (touch was emulated), a phone's
      soft keyboard and its layout with the keyboard open (Backspace was
      a synthetic `beforeinput`), a screen reader (only the
      accessibility tree was read), Safari (WebKit), and that a browser
      interleaves the Worker's MessageChannel ticks with the page's
      messages (node does not; the test shim models it, and worker.js's
      zero-timer tick covers a browser that does not).
- **M9-M10:** designed on 2026-12-03 (ADR 0018 for M9, 0019 for M10;
  each accepted after review). M10 not started.
  - Planned: a size pass (`core::fmt` in compiler messages, generic
    sorts/`BTreeMap`s) before M10's USB drive, because the Pico's
    768 KiB slot has ~27 KB spare and the wasm would gain too (ADR
    0017's later work).
- **M9:** in progress. Steps 0, 2-9 of ADR 0018's plan, the fixes of
  their three reviews (USB packets of at most 63 bytes, the loop's jump
  tables in RAM, `esp32c3-qemu` without the hardware backstop, `--board
  auto`'s tty lock, a failed firmware build failing the gate) and step 1
  are done (2026-12-04; each step's measurements and deviations are in
  the ADR's "M9 status notes"). Step 1 ran with the user's go-ahead: the
  esp 1.97.0.0 compiler checks every shared crate for Xtensa, neither
  #283 nor #289 hits our code (no D1 fallback: `opt-level = "s"`, no
  `-mtext-section-literals`, no esp 1.95.0.0), and a smoke firmware ran
  52 of 62 spec files byte-identical to the host on Espressif's QEMU
  `esp32s3` and `esp32c3` (the other 10 hit the smoke firmware's
  limits). Step 5's `esp32c3-qemu` firmware boots on Espressif's QEMU
  into its REPL; that run found espflash writing the partition table at
  `0xf000` (every espflash call now passes `--partition-table-offset
  0x8000`). The same smoke firmware ran on a real ESP32-S3 (the user's
  M5Stack PaperS3) with a transcript identical to QEMU's. Step 6 built
  the S3 firmware (five boards: the DevKitC v1.1 and v1.0, the XIAO, the
  user's PaperS3 and `esp32s3-qemu`; `gc-psram`): its app images
  (about 1,060 KB) outgrew the 960 KiB app partition, so the S3 boards
  use ADR 0018 D6's 8 MiB plan; `esp32s3-qemu` boots on Espressif's QEMU,
  answers `say 6 * 7;` with 42, passes every board transcript through the
  tether, installs and autoruns, and its deliberate overflow is caught
  by DBREAK0; its `gc-psram` build runs with an 8 MB PSRAM GC heap. That
  run found Espressif QEMU's cache going stale after flash writes; the
  firmware now rewrites the written pages' MMU entries (all chips).
  Step 7 scripted the Espressif QEMU lanes (`tools/test-qemu-esp`, at the
  end of `just test-qemu` in the esp shell): the `esp32c3` and `esp32s3`
  firmware run the whole tier-2 runner (`tools/run-hw` with runner
  `none`, a flash hook restarting QEMU), the whole run-hw each (118 tests then, 119 since the hang test), and the S3's
  `gc-psram` build its own check; DBREAK0 stops the S3's deliberate
  overflow, Espressif's `esp32c3` has no guard that can (skipped). The
  lanes found no firmware defect but tests that only a Pico could pass
  (GPIO 25, the Picos' names, a full REPL session); the QEMU boards got
  an `LED`, and `# requires: pads` marks what an unmodelled pad cannot
  run. The Xtensa `sim` lane was not built (it needs our own Xtensa
  assembly, which D1 does not allow); the `esp32s3` firmware lane carries
  the S3's compiler check. Step 10 began on the user's M5Stack
  PaperS3 (2026-12-04; ADR 0018's "Step 10" note): **the S3 firmware
  passes `just test-hw` on silicon**, 118 of 118 in three runs with the
  GC heap in internal RAM (216,656 B, 152,144-152,208 B free after boot),
  with exactly its expected skips; its tethered build passes its tests
  (its expected skips were missing); the deliberate overflow reset the
  board and safe boot reported it. The first run (115 of 118) found
  the banner lost after a reset (fixed by a 3 s console boot grace, ADR
  0018 D5 as amended), `t/spec/board-pull.raku` on the Pico's pin
  numbers and `t/hw/gc-idle.raku` asking too little GC heap (now `gc-free
  200000`). The `gc-psram` build (an 8 MB GC heap on the Octal PSRAM)
  passed 104 of 118: the watchdog reset the board during a `'x' x N` of
  8 MB, a byte-by-byte copy at about 2.7 µs a byte on PSRAM (fixed in
  vm-core: the repetition doubles, log2 n copies), and two tests assumed
  a small heap (fixed); re-run after the fixes, it passed 118 of 118. The
  review moved GPIO16 and GPIO46 (the e-ink panel's clock and power) to
  the PaperS3's refused pins. Then the user made the **Arduino Nano
  ESP32** (`esp32s3-nano`) the S3's gating board for M9b instead of the
  ESP32-S3-DevKitC-1, which the user does not have (ADR 0018 D12 and D14
  as amended, and its note "Step 10, the S3's gating board"): its full
  firmware passed 118 of 118 in three runs, and its tethered and
  `gc-psram` builds 118 of 118, each with exactly its expected skips; a
  capture of its console showed the ASSIST_DEBUG region monitor, not
  DBREAK0, stopping the deliberate overflow on silicon; three overflows
  in a row stopped autorun. Then the user made the **Arduino Nesso N1**
  (`esp32c6-nesso`, ESP32-C6 rev v0.2) the C6's tier-2 board instead of
  the ESP32-C6-DevKitC-1 (ADR 0018 D12 and D14 as amended; its note
  "First C6 silicon"), the first C6 silicon: its first run passed 113 of
  118 (the programs that blink `LED`, which the board lacks, now skipped
  by a `requires: led` tag), then four runs 118 of 119, everything but
  the new deliberate hang: the RTC watchdog resets the chip on time (the
  console leaves USB 8,065-8,075 ms after the request), but the board
  did not come back by itself. Found and fixed the same day (ADR 0018's
  note "The C6 watchdog finding, found and fixed"): the chip boots, but
  that reset leaves the USB-Serial-JTAG's IN endpoint wedged, so no
  reply leaves; the C6's console now re-attaches the USJ when it finds
  it so, and the hang test passes (reset 8,076 ms, answer 8,915 ms).
  **The C3
  firmware has not run on any chip yet**; the rest of step 10 comes per
  board as it arrives.
  The M9a criteria of ADR 0018 D14, as of 2026-12-04:
  1. **Holds.** The repo is on Rust 1.95.0; every re-based budget has a
     dated reason (step 0, 112 keys).
  2. **RISC-V half holds**: `just check` builds and links `ports/esp`
     with its prelude (`tools/build-esp -q`, which also checks each app
     image's fit) for the C6-DevKitC, the C3-RUST (both size profiles)
     and `esp32c3-qemu` on stable 1.95.0, each followed by D8's
     post-link float check and the RAM-placement checks
     (`tools/check-esp-elf`: the loop's calls, no jump table in flash, no
     atomics on the C3). **The Xtensa half holds**: in `nix develop
     .#esp`, `MICRORAKU_REQUIRE_ESP=1 just check` passes with no skip
     line, building the shared crates and every S3 firmware (the five
     boards, the DevKitC also tethered and `gc-psram`) with the Xtensa
     post-link checks (read from `.rwtext`'s literals) and the app
     images' fit; in the default shell it prints D1's skip line.
  3. **Holds.** In `just gate`: the `esp-logic` tests (the three chips'
     tables, board definitions, carve, MMU map, partition table, the
     esp-config key test), the board transcripts on the simulated board
     with each ESP board's REPL and image limits, `tools/test-run-hw`'s
     ESP selection checks and the tether client's line-state tests
     against a fake tty (step 8).
  4. **The rv32imac and rv32imc lanes hold** (`just test-qemu`: every
     lane's tier-1 programs, the 20 tether checks, the transcripts, with
     their expected skips; the deliberate overflow stopped by the PMP
     guard, the software floor by check 17). **The esp-shell half holds
     (step 7)**: with `MICRORAKU_REQUIRE_ESP=1` the `esp32c3` and
     `esp32s3` firmware lanes, driven by `tools/run-hw` with runner
     `none`, pass the tier-1 programs through the tether, the
     transcripts, the install of `examples/blink.raku` and an installed
     program's autorun (run-hw's packages and constant-table tests), with
     the expected skips of `boards/<board>/expected-skips.txt`; the
     software floor
     is the transcripts' on both; the deliberate overflow is stopped by
     DBREAK0 on the `esp32s3` lane and by nothing on the `esp32c3`
     machine (no guard Espressif's QEMU models: recorded, skipped). The
     Xtensa `sim` lane does not run (written down in ADR 0018's Step 7
     note): the `esp32s3` lane carries the compiler check.
  5. **Holds for the RISC-V boards**: the C6, C3-RUST (and its tethered
     profile) and `esp32c3-qemu` app images fit the 960 KiB app partition
     (the C6's with 40,240 B to spare), and their `[flash]`, ELF `[ram]`
     keys (statics, thread stack, GC heap, RAM code) and the RV32 `[qemu]`
     icounts and stack peaks are in `budgets.toml`, and so are the S3
     firmwares' `[flash]` and ELF `[ram]` keys (counted under
     `MICRORAKU_REQUIRE_ESP=1`; app images 1,055,904-1,067,632 B of the
     8 MiB plan's 2,031,616), and the after-boot `[ram]` keys of
     `esp32c3-qemu` and `esp32s3-qemu` (step 7). **Not met as written**:
     the `-xtensa` stack budgets, which only the `sim` lane would
     measure; the S3 firmware's own compile peak (38,341 B, board code
     included) is recorded in `esp_logic::boards::REPL_STACK_PEAK_XTENSA`
     and ADR 0018's Step 7 note, not budgeted.
  6. **Holds** for what is built: the docs of step 9 (AGENTS.md,
     design.md, docs/testing.md, docs/board.md's ESP sections, this
     file, and step 7's docs/testing.md section). M9a is **not yet
     recorded as done**: whether criterion 4's "if it runs" and criterion
     5's `-xtensa` budgets are met by the firmware lane's figures is the
     lead's call.

  **M9b ("on silicon") is open for all three chips, the C6, the S3 and
  the C3.** No C3 board is attached, so none of criteria 7-11 has been
  tried there. **The C6's M9b is open on the watchdog recovery**, on
  its gating board, the Arduino Nesso N1 (ADR 0018 D14 as amended on
  2026-12-04: the user's decision, replacing the ESP32-C6-DevKitC-1):
  7 holds but for its one failing test, the deliberate hang (118 of 119
  in four runs, exactly the expected skips otherwise); 8 cannot be met
  as written, since the board has no `LED` for `examples/blink.raku`
  (an LED-free program installs, and an installed program autoruns
  after a reset); 9 holds in part (the overflow's reset reported by
  safe boot; a crash loop and which backstop fired not shown on the
  C6); 10 **fails on the watchdog recovery** (after a watchdog reset the
  board needs a host line reset; a power cycle untried), while open and close,
  `--reset`, `--hard-reset` and `HELLO` work and D6's re-install cache
  test does not exist as written; 11 holds (`[hw.esp32c6-nesso]`,
  `[gc.esp32c6-nesso]` and the after-boot `[ram]` keys recorded).
  **The S3's M9b is met except three items**, on its
  gating board, the Arduino Nano ESP32 (ADR 0018 D14 as amended on
  2026-12-04: the user's decision, replacing the ESP32-S3-DevKitC-1):
  7 holds (the full firmware 118 of 118 in three runs, the `gc-psram`
  build in one, the tethered build too, each with exactly its expected
  skips); 8 holds on the board's plain GPIO `LED` (blink installs, an
  installed program autoruns after a reset); 9 holds (the overflow's
  reset reported by safe boot, a crash loop stopping autorun, the region
  monitor recorded as the backstop that fired); 10 holds **except D6's
  re-install cache test with the XIP CRC check**, which run-hw does not
  have as written, **and a watchdog reset on the Nano** (open and close, `--reset`, `--hard-reset` and `HELLO`
  work; the crash record survives the overflow's resets; a watchdog
  reset was reported on the PaperS3, the same chip, not on the Nano);
  11 holds **except D7's PSRAM acceptance**, not decided (the `[hw]`,
  `[gc]` and after-boot `[ram]` keys are recorded). Until all three are
  settled the S3's M9b stays open. UNVERIFIED on S3 silicon, outside the
  criteria as amended: the WS2812 `LED` (no gating board has one; the
  DevKitC firmwares use it), the SP-monitor probe, the B1 safe-boot
  gesture, the DevKitC and XIAO boards. The PaperS3's runs gate nothing.
  M10 must not publish an ESP firmware while a chip's M9b is open: so far
  that is every chip, the S3 and the C6 included.
- **M11-M14:** designed on 2026-12-04 (ADR 0020 for M11 and M14, 0021
  for M12, 0022 for M13). Each ADR is accepted as a design after a
  two-critic review and a second review (PR #1); none is started. The
  go-ahead the user gave runs through M10, so **each of M11-M14 starts
  only with the maintainer's go-ahead**, and so does ADR 0020's step 0:
  its measurements and the `Cx` prototype in a native module are M11
  work, not work that may run before it. The go-ahead confirms the
  choices each ADR lists under "Decisions for the maintainer", among
  them:
  - `.WHICH` and `Mu.Str` printing stable ids instead of heap offsets,
    deleting the incremental prototype, every native's signature
    changing, and which boards turn on `compact` and `young`, with
    `young` only on chips whose gate passes: not the Pico, the C6 or
    the C3 until a board of the chip runs tier 2, and the S3 only if
    its PaperS3 timings can resolve the barrier's 2% (ADR 0020);
  - firmware features that make builtins and `t/spec` files
    board-dependent (PROFILE.md's rows then hold per board), per-class
    resource limits, the size classes L/M/S with class S out of reach,
    no fallback for a mismatched boot section, and ESP flashing in two
    writes (ADR 0021);
  - a third port with a sixth target and new dependency crates, a
    tethered-only board, a program slot of 28 or 24 KiB by D4's
    headroom rule (on today's estimate 24 KiB needs credits not yet
    measured, and otherwise one of the fallbacks ADR 0022 lists), and
    drag-and-drop updates that erase the installed program, and ADR
    0022 Decision 8, the RAM split if the stack rule and the 56 KiB
    GC-heap floor do not both hold (a lower floor, smaller Rust-heap or
    image limits, or an earlier "Nesting too deep"), decided at M13a
    step 3 (ADR 0022);
  - how M11 shares the tree with M9b (below);
  - whether the proposed Renesas RA port (ADR 0023, M15) is approved
    and where it goes relative to M11-M14.

  The order, set by the reviews, is the numbers', one milestone at a
  time:
  - M11 comes first because it touches every native, and M12 rewrites
    the same `gc` accessors;
  - M13 needs M12's boot heap in flash, flash cuts and Rust-heap limits:
    without them the micro:bit does not boot. M12 does not need M13:
    the class M lane (`mps2-an386`), class M's budgets and its stack
    are M13a's exit, not M12's (ADR 0021 step 4);
  - M14 builds on M11 and comes after M12, whose flash objects it must
    never move, and after M13.

  **When M11 can start.** ADR 0020 has M11 run with no other milestone
  in flight. Here that means no other code change to the core crates or
  the ports (ADR 0020 step 1). M11 therefore starts after M10's exit
  criteria are met and M9a is recorded done. It does not wait for M9b:
  M9b closes per chip as the C6 and C3 boards arrive, with no date.
  While M11 runs, M9b's runs on silicon go on, since running tier 2 and
  recording its figures changes no code; a fix they show is needed in a
  crate M11 migrates waits for that crate's migration and is made on its
  new API, not in parallel. The alternative, parking M9b's step 10 until
  M11 is done, is the maintainer's choice at the go-ahead. M12-M14
  change every firmware, the ESP ones included, and M9b's runs go on
  beside them in the same way. M10's rule stands: no ESP firmware is
  published for a chip whose M9b is open.
