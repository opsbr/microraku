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
| M6 RP2040 | `ports/rp2350` becomes `ports/rp2`, one port for the RP2040 and the RP2350 (chip features, board definitions as data, `rp2-logic` with both chips' tables); the Pico 2 still passes `just test-hw` within its M5 budgets, except keys renamed or re-based in M6 with the reason in `budgets.toml` (the per-board `[hw.pico2]`/`[gc.pico2]` tables, `microraku_pico2_bytes`, the icounts and sizes the boot-RAM cuts change, `repl_rust_heap_peak_bytes`, and `edge_gc_latency_median_us`/`edge_gc_idle_pct_min` of `[hw.pico2]`, whose figure is bimodal on the M5 firmware too); `just check` builds the core crates for `thumbv6m-none-eabi` and checks `ports/rp2` for both boards and the Pico's tethered profile; tier 1 runs thumbv6m code on `mps2-an505` with unaligned-access trapping, the Pico's RAM split and its own size, instruction-count and stack budgets; `just test-hw` passes on a Pico 1 (RP2040), chosen by `runners.local.toml` and its USB serial and run under its own lock, with exactly the expected skips of ADR 0014 D8 (18 files tagged `chip rp2350`, `gc-free` or `max-depth 32`); a deliberate stack overflow on the Pico 1 ends in a watchdog reset that safe boot reports; the Pico 1's flash, RAM (`[ram]`: static, thread stack, Rust heap after boot, GC heap free after boot, exact) and GC-pause (`[gc.pico]`) budgets recorded in `budgets.toml`; `examples/blink.raku` installs on the Pico 1 and autoruns after a reset; the Pico's default size profile is chosen by ADR 0014 D3's acceptance (≥ 48 KB of GC heap free after boot, the `t/repl` transcripts on its console including `programs-*.txt` and the depth-20 variants, a program holding 40 KB live, the overflow check): either the standalone REPL runs, or the board ships tethered-only and says so (banner, console, `HELLO`/`--info`, `docs/board.md`); Num is f64 on both chips, and on the Pico 1 `t/spec/num.raku`, `math-exact.raku`, `coercions.raku`, `int64.raku`, `num-edges.raku`, `t/diff/nums.raku` and `t/hw/num-rom.raku` pass, with the Num micro-benchmarks recorded in `[hw.pico]`; images carry `?abi` and, with MMIO, `?mmio`, and `HELLO` reports the chip and the REPL kind, with the bytecode format still 1.2 and the tether protocol still 1 (ADR 0014) |
| M7 Real-time runtime | GC pauses (ADR 0015): the stop-the-world fixes (the `gc` crate at opt-level 3, a table-driven sweep, a resumable mark stack, no allocation per event in the runtime's own path), lazy sweep with bounded allocation, `GC` control from Raku (`collect`, `info`, `threshold`, idle collection, the GC interval log), `--print-allocs`, and boot objects out of the mark, each step within ADR 0015 D10's targets (Pico 2 pause <= 10, then 7, then 5 ms; the Pico 1 and the v6m lane by ratio to their M6 values); incremental SATB marking decided by a tier-1 prototype and its go/no-go gate, not shipped; constant tables (ADR 0016): bytecode format 1.3 with `LIST`, `MAP` and `PAIR` image constants read in place from flash, `constant` evaluated at compile time into the image, `constant @x = <Seq>` a List and `%`/`$` coercions as in Rakudo, immutability errors with Rakudo's messages, compile-time code refused the board's devices; the gate, GC stress, both QEMU lanes and `just test-hw` pass, budgets re-based with reasons |
| M8 Playground | `ports/wasm` (ADR 0017): the board runtime and `hal-fake` built for `wasm32-unknown-unknown` behind a hand-written ABI, run in a Worker (sleep, `react`/`whenever` and timers without ASYNCIFY), a page with the REPL, an editor with run/stop/reset, and a virtual board panel (LED, pins, PWM); within 1 MiB raw and 400 KiB gzip; `just test-wasm` runs the spec suite in the wasm build; the site is built and served locally (`just playground-serve`); publishing it is the maintainer's decision |
| M9 Second port | `ports/esp` (ADR 0018) for the ESP32-C6, the ESP32-S3 and the ESP32-C3, in that order, on Rust 1.95 and esp-hal 1.2.3 (the S3 on Espressif's `esp` toolchain): **M9a "built and emulated"**: `just check` builds every ESP board, tier 0 tests their logic, tier 1 runs the RV32 lanes and Espressif QEMU's `esp32c3`/`esp32s3` firmware lanes (the Xtensa half after the user's toolchain run), budgets recorded; **M9b "on silicon"**, per chip: `just test-hw` on a C6-DevKitC-1, an S3-DevKitC-1 (internal heap and `gc-psram`) and a C3-DevKit-RUST-1 with the expected skips, blink installed and autorun, overflow and crash-loop safe boot, `[hw]`/`[gc]`/`[ram]` recorded (ADR 0018 D14) |
| M10 Distribution | Releases (ADR 0019): per-board builds from the board definitions (8 boards), a flat release directory (UF2s, merged ESP images, prelude blobs, static musl hosts for x86_64 and aarch64 Linux, the playground, `manifest.json`, `SHA256SUMS`, third-party licences), versions `X.Y.Z+g<hash>` with a build id the host checks against the board, `xtask release` reproducible on one machine, a CI workflow committed disabled; `microraku doctor`, `flash`, `console` and `watch`; the USB drive ("save `main.raku` and it runs") on boards that can do it, verified on the Pico 2; signing, tagging and publishing are the maintainer's (ADR 0019 D13); no ESP firmware is published for a chip whose M9b is open |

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
  progress: everything that can be done without a Pico 1 is done and
  verified; the exit criteria that need RP2040 silicon are open. ADR
  0014's "M6 status notes" record each step (1-7) and the review's fixes.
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
  tables, `[ram]`, the expected-skip check (`t/hw/expected-skips.txt`),
  the deliberate-overflow check (a `test-commands` firmware), a
  tethered-only firmware and its self-test `tools/test-run-hw`. The
  Pico 2 still passes `just test-hw` (103 tests: 7 skipped by tag,
  exactly its expected set; the overflow resets in ~1 s with "restarted
  after a fault"; also run in the tethered profile) within its budgets,
  with the Num micro-benchmarks and the 40 KB latency-under-GC figures
  recorded in `[hw.pico2]`. Rejected review finding: a `constant` calling
  `Board::chip()` is not folded, so it already gives the chip the image
  runs on. Open, all needing a Pico 1 (RP2040) on the runner
  (`runners.local.toml`), every one UNVERIFIED until then: `just test-hw`
  on it with exactly D8's 18 expected skips; its `[ram]` `--info`
  figures (GC heap free and Rust heap after boot), `[hw.pico]`/
  `[gc.pico]` (worst of four runs + 25%, the Num micro-benchmarks
  included) and `programs_stack_peak_bytes`/`handler_stack_peak_bytes`;
  ADR 0014 D3's acceptance (>= 48 KB of GC heap free after boot, the
  transcripts including `programs-*.txt` and the d20 variants on its
  console, 40 KB live, the overflow check), which decides the Pico's
  default size profile; the deliberate overflow on silicon (lockup, the
  8 s E1-compensated watchdog, "restarted after a stack overflow
  (likely)"); `t/hw/num-rom.raku` and the Num files on the boot ROM;
  `examples/blink.raku` installed and autorun on a Pico 1; the RP2040
  `chip rp2040` files (`t/hw/mmio-rp2040.raku`, `edge-storm-rp2040.raku`,
  `t/repl/mmio-rp2040.txt`, `examples/mmio-blink-rp2040.raku`); the
  PSM-reset test of safe boot, the stack paint surviving a watchdog
  reset, a UF2 copied onto its BOOTSEL drive, the BOOTSEL serial equal to
  the flash unique ID, and the board's `CHIP_ID` and boot ROM version in
  `docs/board.md`.
  M7 starts with these open: the maintainer's go-ahead (2026-12-03) is
  to work through M10, leaving what needs a Pico 1 UNVERIFIED; ADR
  0015's Pico 1 column is then measured on the v6m tier-1 lane only.

- **M7-M10:** designed on 2026-12-03 (ADRs 0015 and 0016 for M7, 0017
  for M8, 0018 for M9, 0019 for M10; each accepted after review).
  M7 in progress: ADR 0015's first step, "metrics first" (2026-12-03),
  landed: per-phase GC pause counters, net allocation, the `GC` module
  (`collect`, `info`, `trace`) and `VM.request-garbage-collection`,
  `xtask mmu`, `t/qemu/gc-boot.raku`, and the baseline keys on both
  tier-1 lanes and the Pico 2 (ADR 0015, "M7 status notes").
  ADR 0015's "Step 1" (D2, D3, 2026-12-03) landed within D10's targets:
  `gc` at opt-level 3, the table sweep, depth-first (next word, end
  word) mark-stack entries in the heap's region (no overflow left in
  the corpus), and an event path that allocates only the event (16 B per
  `.rising` event, 48 per `.edges` event, 0 per tick); tier 1's
  react-blink pause 1.92M -> 0.57M instructions (v6m 0.36x), the Pico 2's
  19.5 -> 4.6 ms, `.edges` under GC max 24 -> 4.9-7.9 ms.
  ADR 0015's "Step 2" (D4-D6, 2026-12-03) landed: lazy sweep (R1-R3),
  per-size free lists fed by eager frees and a word-at-a-time first fit,
  `Vm::idle` in every wait loop (idle sweep; idle collection, off by
  default after the board A/B), `GC::threshold`, `GC::idle`,
  `--print-allocs` and the locked-heap opcode test; tier 1's react-blink
  pause 0.57M -> 0.54M (mark only), MMU(1M) 44%, gc-idle 100% of its
  collections at idle; the Pico 2's pause 4.3 ms, MMU(10 ms) 51%. Not met:
  the allocation search ESTIMATE on gc-churn (38k, target 20k) and the
  Pico 2's alloc max (279-376 us, target 300); see ADR 0015's notes.
  ADR 0015's "Step 3" (D7, 2026-12-03) landed: the objects live at the
  end of boot (50 KB, 1,825 objects) are sealed after a marking from the
  roots, keep a sticky mark and are never marked or swept again; a store
  check in the heap's `set_word` (frames store through `set_reg`) keeps a
  remembered set, verified exactly after every collection under GC
  stress; the seal sweeps nothing, so boot's garbage is freed by the
  program's first collection, as before. Tier 1's react-blink pause 0.54M
  -> 0.33M instructions, MMU(1M) 65%; the suite -4.4% (v6m -2.5%); the
  Pico 2's pause 4.3 -> 2.7 ms, `.edges` under GC max 6.2 ms, MMU(10 ms)
  64%; v6m pauses 0.20x/0.25x their M6-era values; Rust heap +952 B.
  Not met: gc-churn's pause target (647k against 611k; ADR 0015's
  notes); flash +14 KB for the inlined check.
  ADR 0015's "Step 4" (D8, 2026-12-03) ended M7's GC half with a
  **no-go** on both boards: the incremental SATB prototype (deletion
  barrier on object and frame stores, root snapshot, allocate-black,
  assists and idle increments; `gc`/`vm-core` feature `incremental`,
  never in firmware) passed on tier 1's M33 lane the fast-path cost
  (2.78% of the suite, worst program 4.63%), the slice bound (47k
  instructions), no stop-the-world fallback on react-blink, gc-churn and
  gc-idle, and the spec suite under GC stress with an increment per
  allocation; it failed gc-churn's MMU(1M) (28%, target 70%), the v6m
  lane's fast path (5.8%, react-blink +15%), and no application needing
  it is named. Real time stays soft, with the measured numbers in
  `docs/design.md`.
  ADR 0016's constant tables (steps 1-8 on their own branch, 2026-12-03)
  were merged with the GC half on 2026-12-04, and its step 9 landed:
  `[qemu]` `const-table`/`const-table-heap` (10,000 reads, image and heap;
  an image read 269 instructions on the M33 after `INDEX` got one cold
  call, a heap read 187) with the 256-table program's GC heap ratchet at
  0 B, `[ram] <board>_ram_code_bytes` for the RAM-placed loop, and
  `[hw.pico2]` from `t/hw/install/const-table.raku` installed: GC heap
  unchanged by the 4096-entry table (0 B), first line in 0.6 ms, reads
  11.6 us from flash and RAM alike (XIP cost nil at this size) against
  10.3 us from a heap copy, ten REPL table lines keeping 18.7 KB of Rust
  heap. The Pico column is the v6m tier-1 lane only (UNVERIFIED on an
  RP2040). Not met or found: `.edges` latencies 10-20% above the GC
  half's alone (the image branches' cost in XIP layout; ADR 0015's 10 ms
  bound holds), and the Pico's REPL session holding seven 256-entry
  table lines (ADR 0016's notes).
