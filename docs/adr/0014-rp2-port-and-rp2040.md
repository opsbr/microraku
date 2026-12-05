# ADR 0014: `ports/rp2`: one port for the RP2040 and the RP2350

Status: Accepted (2026-12-03), after review (see "Review"). Plans
milestone M6 "RP2040" (`docs/milestones.md`); the ESP32 port moves from
M6 to M7 (the milestones were renumbered after this ADR: the ESP32
port is M9, ADR 0018, and "M8 Distribution" below is M10, ADR 0019,
which amends D6). Amends ADR 0006 (the port layout: `ports/rp2350` becomes
`ports/rp2`, `rp2350-logic` becomes `rp2-logic`), ADR 0010 (`HELLO`
appends the chip and the REPL kind under protocol 1; mismatch messages
say which side is older), ADR 0012 (the stack floor comes from a linker
symbol; the stack margin, `EVAL_STACK`, `max_depth` and the REPL heap
reserve become per-board values; the VM's own recursion polls the same
floor) and ADR 0013 (two more image metadata globals, `?abi` and
`?mmio`). The bytecode format stays 1.2. Amended by ADR 0018 D3 and D11 (M9 steps 2-5,
2026-12-04): the run-time half of `BoardDef` and the safe-boot policy
(`ResetKind`) move to `port-common`; the LED capability gains a WS2812
and an active-low kind; boards gain the test pins `TEST0`/`TEST1`;
`examples/blink.raku` uses `'LED'`; pin names get a board-defined
prefix; `HELLO`'s chip gains `esp32c6` and `esp32c3`. Amended by ADR 0024
(2026-12-05): each board's definition (D6) is a file of its own,
`ports/rp2/logic/src/boards/<board>.rs`, and its budgets and expected
skips (D8) live in `boards/<board>/`.

## Context

The request (verbatim headings, condensed): port `ports/rp2350` to
`ports/rp2` with `rp2040` and `rp235x` chip features; add
`thumbv6m-none-eabi` to `just check`; set the RP2040 memory budget
(options a: tethered-only, b: the Rust allocator borrowing from the GC
heap or one region with a movable boundary, c: a parser without
recursion or a real stack check) and decide whether the standalone REPL
runs on an RP2040; decide Num on the RP2040 by measured speed with Rakudo
compatibility as the default; board definitions as data and how they feed
a later Distribution milestone; image versioning (format version and
target fields, closing design.md's open question); testing tiers with a
Pico 1 on the runner; a milestone for all of it after M5 and before the
ESP32 port.

What the Pico 2 has today (M5, `ports/rp2350`): 520 KiB SRAM split into
a 320 KiB GC heap, a 128 KiB Rust heap (47,129 B in use once a VM has
booted, measured on the QEMU tether firmware, which mirrors the Pico 2's
split), 22,976 B of `.data`/`.bss` and a 50,752 B stack guarded by
`MSPLIM`, its top in the SRAM8/9 scratch banks; 4 MiB flash
(`port_common::layout::RP2350`: 1 MiB firmware, two 512 KiB slots, two
header sectors, a 128 KiB prelude, 1,912 KiB littlefs); the whole
compiler on the board, `max_depth` 32, the deepest on-board compile
34,565 B of stack on the Pico 2 (ADR 0012; milestones.md's M4 entry
records 34,605 B from another run; QEMU's `repl-stack-peak` is 35,701 B,
the "35.4 KB" of the request is an earlier QEMU figure); firmware
640,272 B with its prelude.

What an RP2040 (Raspberry Pi Pico) has: 264 KiB SRAM (256 KiB striped
SRAM0-3 at `0x2000_0000`-`0x2004_0000`, then the 4 KiB banks SRAM4 and
SRAM5 up to `0x2004_2000`), 2 MiB QSPI flash on the Pico with a 256-byte
second stage bootloader (boot2) at the start of flash, a Cortex-M0+
(ARMv6-M: no `MSPLIM`, no atomic read-modify-write, no hardware 64-bit
multiply or divide, strict alignment, an 8-region PMSAv6 MPU, no
MemManage fault, and, as first read here, a fault while stacking for
HardFault locks the core up: amended by "M6 status notes", step 7 on an
RP2040, where a thread-stack overflow reached the HardFault handler) at
125 MHz by embassy-rp's default, no FPU, and float/double routines
in the boot ROM (doubles from ROM v2, i.e. B1 silicon).

**No RP2040 is connected on this machine.** Every runtime number below
comes from the M33 (the Pico 2, or QEMU `mps2-an505`), or from real
`thumbv6m-none-eabi` code run on `mps2-an505`, or from the RP2040
datasheet. Labels as the measurement reports use them: **measured**,
**ESTIMATE** (arithmetic on measured inputs or a stated assumption),
**UNVERIFIED** (could not be checked here).

Evidence (session scratchpad
`/tmp/claude-1000/-home-riywo-riywo-microraku/2d472285-7358-4022-8087-759d205c2eb4/scratchpad/`;
the reports pin every upstream commit they cite):

* Research: `research/rp2-port-brief.md` (the synthesis, cited as
  "brief"), with `research/mpy-rp2-port.md` (MicroPython ports/rp2),
  `research/mpy-compiler-mem.md` (MicroPython's compiler, memory, .mpy),
  `research/cpy-picoruby.md` (CircuitPython, PicoRuby) and
  `research/embassy-emu.md` (embassy-rp on the RP2040, thumbv6m,
  emulators, UF2).
* Measurements, 2026-12-03, at 99d7dd9, each in a throwaway worktree:
  `rp2-design/measure-thumbv6m.md` ("thumbv6m report"),
  `rp2-design/measure-memory.md` ("memory report"),
  `rp2-design/measure-num.md` ("num report"). The memory report's input
  programs are in `rp2-design/memory-tools/` (`w-classes.raku`,
  `w-collections.raku`, `w-exceptions.raku`, `w-subs-closures.raku`,
  `dense.raku`); M6 step 2 commits them (D8), since the scratchpad can be
  cleared.
* Sources read for this ADR: embassy-rp 0.10.0 and cortex-m-rt 0.7.7, the
  versions both port lockfiles resolve (`~/.cargo/registry`), and the
  RP2040 datasheet text in `research/src/embassy-emu/docs/rp2040.txt`.

Constraints: core crates stay `no_std`, target-neutral and free of chip
HALs (AGENTS.md); no new dependency crates without an ADR; every image is
verified before it runs; the host REPL, the board's standalone REPL and
the tethered REPL print the same transcripts (`t/repl`); the Pico 2 must
not regress.

## Measurements this ADR relies on

| Item | Value | Basis |
| --- | --- | --- |
| Core crates on `thumbv6m-none-eabi` | `cargo check` and `cargo build --release` of all 8: 0 warnings, no code change; no `target_has_atomic` (as `riscv32imc`, already checked) | measured, thumbv6m report Q1 |
| Port code that does not build for v6-M | `AtomicBool::swap` / `AtomicUsize::fetch_max` in the ports' `heap.rs`; `MSPLIM` in `fault.rs`/`safeboot.rs` and `Platform::stack_free`; cortex-m-rt's 32-vector limit (only the QEMU tether firmware, whose UART0 RX is IRQ 32); `static_cell`'s `portable_atomic::AtomicBool::swap` (needs portable-atomic's `critical-section` feature on v6-M; `ports/qemu`, the only port the report built, does not use `static_cell`) | measured, thumbv6m report Q4; the last item read from `ports/rp2350/Cargo.toml` and main.rs/usb.rs |
| Flash, v8m → v6m | suite firmware 313,204 → 325,392 B (+3.9%); tether firmware (with compiler) 616,228 → 633,936 B (+2.9%); `.rodata` unchanged; RAM-placed loop 13,488 → 15,368 B | measured (worktree paths inflate absolutes; deltas exact) |
| Stack, v8m → v6m | VM run path 14,008 → 15,648 B (+11.7%); REPL compile at `max_depth` 32: 35,701 → 39,944 B (+11.9%); parser alone ×1.02–1.36, compiler ×1.03–1.15 | measured on QEMU, thumbv6m and memory reports |
| Instructions, v8m → v6m | whole tier-1 suite +20.5% (312.2M → 376.3M); with a hardware-divide stand-in +20.0%; `repl-compile` +12.8%; GC +8–11% | measured (QEMU `-icount`); cycles on an M0+ UNVERIFIED |
| Unaligned accesses | none: 82/82 tier-1 programs and 18/19 tether checks pass on v6m code with CCR.UNALIGN_TRP set, **with the M33 lane's RAM split**; a positive control faults (`CFSR` UNALIGNED) | measured, thumbv6m report Q3 (the 19th check is the stack-headroom check 17, below); with the Pico's split too: 83/83 programs and 20/20 tether checks (measured in M6 step 3) |
| Static RAM, Pico 2 | 22,976 B: `.data` 13,684 (13,128 of it the RAM loop), `.bss` 9,292 (Embassy task storage 4,080, USB rings and descriptors 3,711) | measured; RP2040 value UNVERIFIED (+~1.9 KB for the larger v6m loop, ESTIMATE) |
| Rust heap after VM boot | 47,129 B: root stack 16,384 (4,096 roots; at most 7 ever used over 70 programs and 622 REPL inputs), global-name map 12,757 (359 names), natives table 8,192, inline caches 6,384, globals 2,048; 0 B belong to the compiler | measured on the QEMU tether, memory report 1.2 |
| Rust heap a program may use | the host enforces `rust_heap_limit` = 32,768 B of Rust heap for native temporaries (`justfile` `spec`, `runners.toml [qemu]`, `tools/run-qemu`); on a board, RAM images (`Config::max_ram_image`, 32 KiB by default) also sit in the Rust heap; running out there is a panic (ADR 0010) | read from the repo |
| GC heap at boot | 59,984 B = VM builtin classes 32,304 + Rust builtins 18,048 + prelude images 9,632 | measured, memory report 1.3 (corrects the brief's "60 KB of prelude objects") |
| Stack before the parser runs | 6,744 B (runtime path) | measured |
| Tethered VM run path | 16,448 B stack; Rust heap peak 76,971 B with a 16.6 KB RAM image | measured, 70 programs |
| Largest single frames | `Runtime::new` 4,960 B, `driftsort_main` 4,096 B, `main` 3,008 B | measured (Pico 2 ELF) |
| Worst parse+compile stack by `max_depth` D (M33, whole stack) | D4 11,468 · D8 14,348 · D12 18,052 · D16 22,192 · D20 25,100 · D24 28,804 · D32 35,852 · D48 50,308 B (≈ 7.2 KB + 0.9 KB × D) | measured, memory report 4.1 |
| Depth the corpus needs | REPL transcripts ≤ 15; `t/spec`, `t/qemu`, `examples` ≤ 22 (compiled on the host); 50-line programs 18–20, parsing at 17.3–20.9 KB on the M33 | measured (host; QEMU) |
| Gap between the deepest stack-check poll and the real peak | ≤ 1,223 B (median 727) over 727 inputs | measured (M33) |
| Compile-time code (`BEGIN`/`constant`) | peaks at 16.8 KB of stack in all, i.e. ~10 KB for the VM inside a compile (ADR 0012 reserves 20 KiB) | measured (M33) |
| Rust heap a compile needs above idle | typical line median 3.0 KB, p90 5.6 KB; 50-line programs (1.3–1.5 KB of source) 36–41 KB; dense 645 B class 28 KB; deepest nesting at D32 9.0 KB | measured, memory report 3.1 |
| GC heap's highest live block after collections | 121,936 B of a 121,968 B arena with 58,000 B live | measured: a non-moving GC cannot hand its top back |
| Num `+` on the Pico 2 | 13.4 µs (~2,020 cycles); `*` 14.5, `/` 13.8, `<` 10.5 µs; boxed Int64 `+` 9.1 µs; small Int `+` 0.12–0.16 µs; `sqrt` 275 µs, `sin` 1,028 µs | measured on the board, num report 1 |
| Where a Num `+` goes (M33) | 995 instructions: `__adddf3` 103, a wasted `__aeabi_l2d` 84 (twice per op in `Numeric::f()`), allocation ~230 | measured (QEMU trace) |
| f64 on the M0+ | compiler-builtins soft-float: add 301, mul 877, div 1,948 cycles; RP2040 boot ROM: 91, 155, 183 | ESTIMATE (v6m code priced with the M0+ table) / datasheet §2.8.3.2 |
| One Num op on the RP2040 (l2d removed) | f64 through the ROM ≈ 2,510 / 2,575 / 2,600 cycles (`+ * /`); f32 through the ROM ≈ 2,478–2,491; soft f64 2,701 / 3,277 / 4,348 | ESTIMATE, num report 4 (assumes a 1.3–1.6× VM factor, no XIP stalls, a 15–30 cycle wrapper; plus the per-call ROM lookup, below) |
| ROM conversions | `_double2int64`, `_double2int`, `_float2int` round **towards −∞**; input NaNs are treated as infinities; embassy-rp's `ddiv` wrapper returns NaN for `±Inf / 0` | datasheet §2.8.3.2 (rp2040.txt ~L8793, ~L9155); embassy-rp `float/conv.rs` (`__fixdfdi` is `#[bootrom_v2]`, not `slower_than_default`), `float/div.rs` |

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | Port shape | One Cargo workspace `ports/rp2`, exactly one chip feature per build (`rp2040` or `rp235xa`), one board definition per build, shared code plus small chip modules; `rp2350-logic` → `rp2-logic` holding both chips' tables; on the RP2040 thread mode runs on its own stack at the bottom of SRAM (PSP), handlers on 4 KiB in SRAM5 (MSP), both behind MPU guards; an overflow there is recorded by the HardFault handler (amended in M6 step 7 on an RP2040; first decided as a lockup ended by the watchdog) | embassy-rp builds one chip per build (rp-pac `compile_error!`) |
| D2 | `just check` | Add `thumbv6m-none-eabi` to `rust-toolchain.toml` and `embedded_targets`; check `ports/common` for v6m, `board-runtime` without `standalone-repl`, and `ports/rp2` for both boards and the Pico's tethered profile | ~1 s more; no core change |
| D3 | RP2040 RAM, standalone REPL | **The standalone REPL runs on the RP2040** (option c): a fixed split, per-board `max_depth` 20 with the real stack check as backstop, after three boot-RAM cuts; it stays the Pico's default only if a Pico 1 meets a fixed floor (≥ 48 KB GC heap free after boot, plus named programs); otherwise the `tethered` profile ships and says so everywhere | ~82 KB GC heap free with the REPL, ~94 KB tethered-only, after the cuts (ESTIMATE) |
| D4 | Num on the RP2040 | f64 on every board (there is no f32 build); add/sub/mul/div through the boot ROM via port-local shims that send NaN, ∞ and division by zero to compiler-builtins; conversions never use the ROM; embassy-rp's `intrinsics`/`rom-v2-intrinsics` stay off | f32 would save 1–4% of a Num op and 0 B of GC heap (ESTIMATE) |
| D5 | Flash, 2 MiB | firmware 768 KiB, slots 2 × 256 KiB, headers 2 × 4 KiB, prelude 128 KiB, littlefs 632 KiB | firmware with compiler ≈ 596 KB on v6m, tethered ≈ 355 KB (ESTIMATE) |
| D6 | Board definitions | Rust `const` data (`rp2-logic::boards`), link-time and run-time parts, RAM split per (board, size profile); per-board builds in M6; the run-time part becomes a flash blob in M8 Distribution; every board and the host keep the same global names | 2 boards in M6 |
| D7 | Image versioning | No format bump: images stay chip-neutral; two more `DEFINE`-only metadata globals, `?abi <build id> <prelude CRC>` (messages only) and `?mmio <chip>` (images with MMIO compiled for a known chip, refused on another); `HELLO` appends `chip` and `repl` under protocol 1; closes design.md's question | one image runs on every board of one checkout; older firmwares keep loading new images |
| D8 | Testing | Tier 0 adds both chips' tables, the Pico's simulator config and the tethered profile; tier 1 adds a thumbv6m lane on `mps2-an505` with the Pico's split and per-lane expectations; tier 2 adds a Pico 1 with a defined multi-board `run-hw`; `# requires:` tags (chip, GC heap, `max-depth`) with an expected skip set; a deliberate-overflow check | thumbv6m lane measured 82/82 with the M33 split only |

## D1. One port, `ports/rp2`, with chip features

### Options

| Option | For | Against |
| --- | --- | --- |
| **One workspace, chip features** (chosen) | one copy of the board code (most of the 14 firmware modules need no chip code, below) and of `rp2-logic`; `pico-sdk`, MicroPython (`PICO_PLATFORM`, brief Q1), CircuitPython (`CHIP_VARIANT`) and PicoRuby all keep one rp2 port | Cargo needs the target triple and one chip feature per build; a mistake (two chips, wrong triple) must fail early with a clear message |
| Two workspaces (`ports/rp2040`, `ports/rp2350`), the way embassy splits its examples | plain Cargo, nothing to select | board code, `logic` and the build script duplicated; fixes land twice |
| One crate per board | each board self-contained | N copies again; the per-board part is data, not code (D6) |

A single binary for both chips is impossible: they are different
architectures (`thumbv6m-none-eabi`, `thumbv8m.main-none-eabihf`), and
embassy-rp's PAC refuses two chip features (brief finding 8).

### Decision

```text
ports/rp2/
  Cargo.toml          features: rp2040 | rp235xa (exactly one), board-pico | board-pico2,
                      boot2-w25q080 (forwards to embassy-rp), standalone-repl (default), defmt
  .cargo/config.toml  per-target linker/runner settings and aliases; no [build] target
  build.rs            board definition -> memory.x, boot block check, prelude blob, constants
  src/                the firmware (main, board, picohal, pins, events, timers, usb, flash, heap, vm, prelude)
  src/chip/rp2040.rs  stack split (PSP/MSP) and MPU guards, ROM float shims and the ROM
                      version check, safe-boot reset masks and watchdog (RP2040-E1), clock and time
  src/chip/rp235x.rs  IMAGE_DEF, MSPLIM, XIP speed-up (today's xip.rs), POWMAN
  logic/              rp2-logic: host-tested decisions, both chips' tables, board definitions
  ram-func-allow.txt  per target (the v6m loop calls other helpers)
```

* Features: `rp2040` forwards to `embassy-rp/rp2040` and
  `portable-atomic/critical-section` (v6-M has no RMW atomics;
  portable-atomic is already in the tree through `static_cell`, so no new
  crate); `rp235xa` forwards to `embassy-rp/rp235xa` (the RP2350B,
  `rp235xb`, is later work). embassy-rp's `intrinsics`,
  `rom-v2-intrinsics` and `rom-func-cache` are **not** enabled (D4).
* A board feature implies its chip and its boot block:
  `board-pico = ["rp2040", "boot2-w25q080"]`, `board-pico2 = ["rp235xa"]`,
  where the port's own `boot2-w25q080 = ["embassy-rp/boot2-w25q080"]`.
  A build script cannot enable a dependency's feature, so the boot2 choice
  must be a Cargo feature; `build.rs` sees the port's own
  `CARGO_FEATURE_*` and fails with one sentence when no board, two boards,
  a board whose chip does not match `TARGET` ("board pico is an RP2040:
  build with --target thumbv6m-none-eabi"), or a boot2 feature that is not
  the board definition's `boot` is selected.
* Cargo aliases keep the commands short: `cargo pico2` = `build --release
  --target thumbv8m.main-none-eabihf --features board-pico2`, `cargo pico`
  = the same for `thumbv6m-none-eabi` / `board-pico`. Tools pass
  `--target` explicitly, as the thumbv6m report's `build_port` change
  does. The tethered profile is `--no-default-features` plus the board
  feature (Cargo features are additive, so `standalone-repl` is the
  default-on feature and the profile is its absence).
* One binary name, `microraku-rp2`; the tools copy each build to
  `microraku-<board>[-tethered].elf` / `.uf2` (UF2 family `0xe48bff56`
  for the RP2040 with 256-byte payloads, already in `xtask uf2`; the
  RP2350's as today).
* `budgets.toml`: `microraku_rp2350_bytes` becomes `microraku_pico2_bytes`;
  `microraku_pico_bytes` is new (D8).

### What is shared and what is chip-specific

Read from `ports/rp2350/src` and `logic/src` at 99d7dd9 and the brief's
chip-difference table (Q1):

| Part | Shared | RP2040 | RP2350 |
| --- | --- | --- | --- |
| Board runtime glue (`board.rs` `Platform`), `picohal.rs`, `events.rs`, `prelude.rs`, `usb.rs`, `flash.rs` (embassy-rp's flash driver), `vm.rs` (RAM-placed loop) | yes | USB strings from the board definition; RP2040-E5 (USB enumeration on a busy bus, fixed in B2) has no workaround in embassy-rp (D8: buy B2) | as today |
| `rp2-logic`: `timers`, `pins` semantics, `edgebudget`, `bytering`, `safeboot` policy | yes, unchanged | | |
| `pins.rs` registers | rp-pac accessors (`SIO.gpio_out(0)` etc.) work on both | `FUNCSEL` value `SIO_0`; no pad `ISO` bit | `SIOB_PROC_0`; pad `ISO` cleared on claim |
| MMIO allow-list (`rp2-logic::mmio`) | the rule engine (ranges, access kinds, the `IRQOVER` value rule) | a table: SIO `0xD000_0000` with the RP2040 offsets, `IO_BANK0` `0x4001_4000`, `PADS_BANK0` `0x4001_C000`, `TIMER` `0x4005_4000` (raw count), `PWM` `0x4005_0000` (8 slices) | today's table (`IO_BANK0` `0x4002_8000`, `PADS_BANK0` `0x4003_8000`, `TIMER0` `0x400B_0000`, `PWM` `0x400A_8000`, 12 slices) |
| Flash plan (`port_common::layout`) | `FlashPlan` and its checks | `PICO` (2 MiB, D5) | `RP2350` (4 MiB, unchanged) |
| Boot block | | boot2 from embassy-rp's `boot2-w25q080` feature (the board definition names it, `build.rs` checks the feature), at `0x1000_0000` | `IMAGE_DEF` as today |
| XIP speed | | nothing: boot2 sets the QSPI clock, and embassy-rp's flash driver copies boot2 back from `0x1000_0000` and re-runs it after each write | `xip.rs` (ROM `flash_select_xip_read_mode`, which the RP2040 ROM lacks) |
| Time, timers, PWM | HAL timers through embassy-time | `TIMER` (one alarm block) | `TIMER0` |
| Safe boot | the policy, watchdog scratch 0, `REASON.TIMER` | PSM `WDSEL` mask over 17 stages; chip reset reason in `VREG_AND_CHIP_RESET`; **RP2040-E1**: the watchdog counts down twice per µs tick, so `LOAD` = 2 × the period and the longest period is 0xFF_FFFF / 2 µs ≈ 8.39 s (embassy-rp's own driver compensates, `watchdog.rs`; the port writes `LOAD` itself, so `chip/rp2040.rs` does it); a lockup is classified at boot (below) | 25 stages; `POWMAN` |
| Stacks and guards | the software floor: a linker symbol; margin per board (D3) | thread mode on PSP at the bottom of SRAM, handlers on MSP in SRAM5, MPU no-access regions below each (below) | one MSP stack guarded by `MSPLIM`, as today |
| Heap regions (`heap.rs`) | code; `AtomicBool::swap` and `AtomicUsize::fetch_max` become `critical_section::with` | sizes from the board definition (D3) | sizes from the board definition (unchanged) |
| Interrupts | the Embassy executor in `SWI_IRQ_0` (an `InterruptExecutor`, above thread mode), critical sections without CAS, `reset_to_usb_boot` | 26 IRQs | |
| Cores | core 1 stays off on both chips (as today) | | |

`rp2-logic` holds both chips' tables as `const` values and tests both on
the host in one run; only the firmware crate selects one by feature. So
a mistake in the RP2040 table fails `just gate`, not only a Pico 1 run.
`rp2-logic` gains a dependency on `port-common` (for `layout::PICO` and
`layout::RP2350` in the board definitions; `port-common` has no
dependencies); `xtask` (root workspace) depends on `ports/rp2/logic` by
path for `xtask board`, as `tether` already depends on `ports/common`.
AGENTS.md's crate table records both when they land.

**SIO offsets differ between the chips.** On the RP2040 `GPIO_OUT_SET`,
`_CLR`, `_XOR` are at `0x014`, `0x018`, `0x01C` and `GPIO_OE` at
`0x020`; on the RP2350 the `GPIO_HI_OUT*` registers are interleaved, so
`0x018` is `GPIO_OUT_SET`, `0x020` `GPIO_OUT_CLR` and `0x028`
`GPIO_OUT_XOR` (the repository's `examples/mmio-blink.raku` and the two
datasheets' SIO lists agree; checked against rp-pac when the tables are
written). An RP2350 program run on an RP2040 writes the wrong registers
without any refusal, since both chips allow those offsets. Images stay
chip-neutral where they can (D7), so the guard is threefold:
`Board::chip()` for programs that adapt, `?mmio` refusing an image
compiled for the other chip's registers (D7), and `# requires: chip`
tags on every test and example that uses addresses (D8).

### Stacks and the backstop on ARMv6-M

The M0+ has no `MSPLIM`. embassy-rp's `install_core0_stack_guard` (which
`init` does not call) protects 32 bytes with one MPU subregion (brief
finding 4; embassy-rp `lib.rs`): every frame over 32 B steps over it, and
MicroRaku has frames of 4,960 B (`Runtime::new`), 4,096 B and 3,008 B
(memory report 1.4). Rejected.

Decision for the RP2040:

* **Two stacks.** Thread mode (the runtime, the VM, the compiler) runs on
  the process stack (PSP), at the **bottom** of SRAM: `0x2000_0000` up to
  the board's thread-stack size (D3). Handlers, including the Embassy
  executor in `SWI_IRQ_0`, run on the main stack (MSP), 4 KiB at the top
  of SRAM5 (`0x2004_1000`-`0x2004_2000`), the bank MicroPython also gives
  its stacks (brief Q3). `.data`, `.bss`, the Rust heap and the GC heap
  lie between. cortex-m-rt 0.7.7 boots on `_stack_start` (MSP); a short
  `global_asm!` trampoline in `chip/rp2040.rs` sets PSP to the
  thread-stack top, sets `CONTROL.SPSEL` and calls the real `main`, which
  never returns. The point: handler and executor frames never land on
  the compile stack, so the stack-check margin covers only the poll gap
  (D3) plus the one hardware frame an exception taken from thread mode
  stacks on PSP (8 words and 4 B of alignment, 36 B: ARMv6-M pushes it
  on the stack in use; corrected after the M6 review), and the handler
  stack's peak is measurable on its own (painted, an `INFO` key). The Pico 2 keeps one MSP stack under `MSPLIM` (the same
  split there, with `PSPLIM`, is later work).
* **Linker symbols.** The generated `memory.x` defines
  `_stack_start = 0x2004_2000` and `_stack_end = 0x2004_1000` (the MSP
  stack; cortex-m-rt 0.7.7 takes both with `PROVIDE` and only asserts
  `_stack_start >= _stack_end`, and its `lib.rs` documents placing the
  stack this way), `__microraku_thread_stack_bottom = 0x2000_0000` and
  `__microraku_thread_stack_top`, and a `RAM` region from the thread-stack
  top to `0x2004_0C00`. No flip-link: our `build.rs` writes the layout.
* **MPU guards** (PMSAv6, configured in `chip/rp2040.rs` with
  PRIVDEFENA): an 8 KiB no-access, execute-never region ending at
  `0x2000_0000` (below SRAM; the datasheet's §2.2 says unmapped ranges
  raise a bus error anyway, the region makes it certain) and a 1 KiB
  no-access region at `0x2004_0C00`-`0x2004_1000`, below the MSP stack,
  which costs 1 KiB of GC heap. Both exceed every frame of their stack
  (the thread stack's largest is 4,960 B; handler frames are checked from
  the ELF in D8).
* **What an overflow does on the M0+.** *Amended by "M6 status notes",
  "Step 7 on an RP2040: the deliberate overflow": on silicon the
  HardFault handler runs and records the overflow at fault time, and
  safe boot reports "restarted after a stack overflow" about 1 s after
  it; the lockup below did not happen, and the paint stays only as the
  fallback for one that does.* As first decided: a large frame does `sub sp, #N`
  before its first store, so SP is already inside the guard when the
  store faults; the fault escalates to HardFault, whose entry must push
  8 words at that SP, and a fault while stacking for HardFault **locks
  the core up** (ARMv6-M). The HardFault handler never runs, so nothing
  is recorded at fault time; the RP2040 documents no lockup-to-reset, and
  the watchdog (8 s, E1 compensated) is the recovery. To classify it, the
  firmware paints the lowest 1 KiB of the thread stack and the lowest
  256 B of the MSP stack at boot; on a watchdog boot `__pre_init` reads
  the paint before anything repaints it (SRAM keeps its contents through
  a watchdog reset; that the boot ROM leaves those addresses alone is
  UNVERIFIED) and safe boot records "restarted after a stack overflow
  (likely)" when a paint is disturbed, else "restarted after a hang:
  watchdog" as today. An overflow whose frame jumps the painted bytes and
  faults before writing reads as a hang; the safe-boot policy (no
  autorun after repeated resets) is the same either way. A deliberate
  overflow is an M6 exit check (D8).
* **The software floor** (ADR 0012 R3, `Platform::stack_free`) reads a
  linker symbol on both chips: `_stack_end` on the RP2350 (what `MSPLIM`
  is set to today) and `__microraku_thread_stack_bottom` on the RP2040.
  The thumbv6m report ran exactly this (`SP − _stack_end`) in the tether
  checks.

## D2. `thumbv6m-none-eabi` in `just check`

Measured (thumbv6m report Q1, Q4): the core crates build for it with no
change; it adds no atomics rule beyond `riscv32imc`; it adds strict
alignment and the v6-M libcalls (`__aeabi_lmul`, 32-bit division,
`__clzsi2`). Changes:

1. `rust-toolchain.toml`: `targets` gains `"thumbv6m-none-eabi"`. The
   flake reads that file (`fromRustupToolchainFile`), so `flake.nix` and
   `flake.lock` do not change; each machine's first `nix develop` fetches
   the 11 MB `rust-std` once (rustup users get it from the same file).
2. `justfile` line 7: `embedded_targets := "thumbv8m.main-none-eabihf
   thumbv6m-none-eabi riscv32imac-unknown-none-elf
   riscv32imc-unknown-none-elf"` (about 1 s more).
3. The `check` recipe also checks `ports/common` (`port-common`,
   `board-runtime`) for `thumbv6m-none-eabi`; `board-runtime` once more
   with `--no-default-features` (no `standalone-repl`); and `ports/rp2`
   three times: `board-pico2` for `thumbv8m.main-none-eabihf`,
   `board-pico` for `thumbv6m-none-eabi`, and `board-pico` with
   `--no-default-features` (the tethered profile), all with
   `MICRORAKU_PRELUDE=none` as today. A `cfg` break in the tethered
   profile then fails the gate, not a hardware run.
4. AGENTS.md ("Core crates ... must build for") and design.md
   ("Toolchain swappability") list the new target.

## D3. RAM on the RP2040: the standalone REPL runs

### Options compared (264 KiB = 270,336 B)

These rows are the memory report's (section 5), measured with one stack
and the Pico 2's 22,976 B of static RAM (the RP2040's is UNVERIFIED; its
RAM loop is ~1.9 KB larger, which lowers every GC figure by that). "Free"
is GC heap left for programs after boot (the boot objects are
59,984 B). The decided split is in the next section.

| Profile | Stack | Rust heap | GC heap | Free for programs | What compiles on the board | Basis |
| --- | --- | --- | --- | --- | --- | --- |
| **a** tethered-only | 24.6 KiB | 80 KiB | 137.6 KiB | **78.7 KB** | nothing (no compiler) | validated on QEMU (stack 25,184 B): 63/70 programs as on the host; 7 GC stress programs sized for 320 KiB fail cleanly with "Out of memory"; Rust heap peak 76,971 of 81,920. It breaks the Rust-heap contract: idle 47.1 KB + a 16 KiB image + 32 KiB of temporaries = 96.3 KB |
| a + b′ (boundary chosen per VM) | 24 KiB | ~57 KB median run, 77 KB worst | ~162 KiB median | ~103 KB median, ~80 KB worst | nothing | ESTIMATE; needs an allocator whose ceiling moves |
| **c** compiler, fixed split, stack check decides | 24.6 KiB | 96 KiB | 121.6 KiB | 62.6 KB | every corpus input: typical lines, the 50-line programs (41 KB Rust heap peak), a dense class; nesting ≈ D16–20 on the M33 | validated on QEMU (M33 code, 25,184 B stack): transcripts pass except the two that print "at most 32 levels"; Rust heap peak 90,768 of 98,304 |
| b + c | 24 KiB | 96 KiB in a REPL session, ~57 KB in a tethered run | 121.6 KiB / ~162 KiB | 62.6 KB REPL, ~103 KB tethered | as c | ESTIMATE |
| full (today's M4 split) | 48 KiB | 128 KiB | 65.6 KiB | **6.1 KB** | everything (D32) | validated: a 50-line program dies of GC out-of-memory |
| full at `max_depth` 16 (the brief's option) | 32 KiB | 128 KiB | 81.6 KiB | 22.2 KB | D16 | ESTIMATE |
| b, a live movable boundary | | | | | | ruled out, below |

Prior art: MicroPython compiles in an 8 KB C stack on the RP2040 with a
non-recursive, table-driven parser whose stacks live on the GC heap
(brief Q3); PicoRuby ships no compiler on the RP2040 at all (only
mruby/c); CircuitPython carves the GC heap per VM from one port heap.

* **(b) live boundary: rejected, measured.** After collections the
  highest live GC block sat at 121,936 B of a 121,968 B arena with only
  58,000 B live (memory report 3.3): the first-fit allocator spreads
  objects to the top, and the GC does not move objects (ADR 0003; every
  `Value` is a heap offset), so nothing can be handed back without
  compaction. ADR 0012 rejected lending GC space to the compiler for the
  same reasons. It also does nothing for the stack.
* **(b′) boundary chosen when a VM is created: later work.** The runtime
  re-creates the VM per program run (ADR 0010 "Jobs") and holds only
  ~2.3 KB of Rust heap outside the VM at that moment, so a tethered run
  could take ~+23 KB of GC heap; a REPL session gains nothing (memory
  report 3.2). It needs an allocator ceiling that moves, and it must keep
  the Rust-heap contract below. Decide with Pico 1 data.
* **(c) a non-recursive parser: rejected for M6.** Rewriting a 73 KB
  Pratt parser and a 90 KB compiler (ADR 0012 symbol sizes) is a project
  of its own, and the measurements show it is not needed: the real
  stack check refuses cleanly at every stack size tried ("Nesting too
  deep for the board's stack", never a fault, memory report 4.2), and at
  24–32 KiB the whole corpus compiles. MicroPython itself keeps its
  compiler recursive and unchecked (brief 5.1).
* **(c) the real stack check: chosen**, as the backstop behind a
  per-board `max_depth`. It exists (ADR 0012 R3) and needs only a floor
  that does not come from `MSPLIM` (D1).

### The Rust-heap contract

A program the host accepts may use `rust_heap_limit` (32 KiB) of Rust
heap for native temporaries, and the board holds its RAM image in the
same heap. So every board definition must satisfy, after boot:

`Rust heap − idle − max_ram_image ≥ rust_heap_limit`, and for the REPL
`Rust heap − idle ≥ repl_heap_reserve` (the 50-line programs peak at
36–41 KB above idle, plus the guard's 8 KiB).

`max_ram_image`, `repl_budget` and `install_headroom` are already
per-board `Config` fields (`runtime.rs`); they join the board definition
(D6). Larger programs are installed, as `runtime.rs` already suggests.
The v6m tier-1 lane and `run-hw` check the inequality from the boot
figures (D8).

### Decision

**The standalone REPL runs on the RP2040** ("full" size profile, the
Pico's default, subject to item 5), with:

1. **Split** (board definition `pico`, profile `full`; ESTIMATE until a
   Pico 1 reports static RAM):

   | Region | Before the cuts (step 2) | After the cuts (step 4) |
   | --- | --- | --- |
   | thread stack (PSP, bottom) | 32 KiB | 32 KiB |
   | MSP guard + handler stack (SRAM4 top, SRAM5) | 1 + 4 KiB | 1 + 4 KiB |
   | static (Pico 2 figure) | 22,976 B | 22,976 B |
   | Rust heap | 96 KiB | 64 KiB |
   | GC heap (the rest) | 111,168 B | 143,936 B |
   | **free for programs** | **≈ 51.2 KB** (≈ 49.3 KB with the v6m `.data`) | **≈ 84.0 KB** (≈ 82.1 KB); **79,296 B** on the v6m QEMU lane with this split (measured in M6 step 3: its GC heap 141,488 B, of which the booted VM uses 62,000 B, not 59,984) |

   The thread stack: the worst shape at the Pico's `max_depth` 20 needs
   25,100 B on the M33, ×1.12 (the measured whole-compile ratio) to ×1.20
   on v6m = 28.1–30.1 KB, plus the 2 KiB margin: 32 KiB. Measured in M6
   step 3 on v6m code: 27,924 B painted (27,836 B by the stack check's
   polls), `nesting-d20.txt`'s anonymous class, leaving 4.8 KB. The Rust heap:
   before the cuts 47,129 + 16,384 (image) + 32,768 = 96,281 ≤ 98,304,
   and the REPL's measured peak 90,768; after them ~10.7 KB idle +
   16,384 + 32,768 ≈ 59.9 KB ≤ 65,536.
2. **Boot-RAM cuts** (every board; sizes measured, savings ESTIMATE):
   * the GC root stack on boards from 4,096 to 256 roots (−15.4 KB; the
     most ever used was 7). Overflow must become an error, not a panic:
     callers move from `RootStack::push` (it panics, `gc/src/roots.rs`)
     to `try_push` and throw. The host keeps 4,096 roots, so a missing
     root still shows in GC stress there; the failure mode differs on
     the board (an out-of-roots exception), which a new deep-data spec
     test pins on both (a 300-deep nested structure built and printed).
   * The natives table as a `static` in flash (−8.2 KB).
   * The builtin global names as a sorted `static` table in the firmware
     and the prelude's global names as a sorted table **in the prelude
     blob** (the host builds the blob, so its table is the host's
     output), each read in place from flash, with a RAM overlay map for
     REPL and program definitions (−12.8 KB).

   Idle Rust heap 47.1 → ~10.7 KB. The Pico's Rust heap then shrinks to
   64 KiB (the contract above) and the GC heap grows by 32 KiB. **The
   Pico 2 keeps its 320/128 KiB split in M6**: its freed Rust heap
   becomes REPL and native headroom, and the tier-1 M33 lane keeps
   mirroring it; rebalancing the Pico 2 is later work.
3. **Per-board values** (ADR 0012's constants become `Config` fields
   from the board definition):

   | Value | Pico 2 (unchanged) | Pico |
   | --- | --- | --- |
   | `max_depth` (the language limit, with its message) | 32 | **20** (the 50-line programs need 18–20, transcripts ≤ 15) |
   | stack margin below the floor | 6 KiB | 2 KiB: the measured poll gap (≤ 1,223 B on the M33, ×1.12 ≈ 1.4 KB) with no interrupt term, since handlers have their own stack (D1); re-measured on the v6m lane (M6 step 3): 88 B past the last poll at the deepest compile, ~860 B past the floor when formatting recursion trips the VM's check |
   | `EVAL_STACK` (stack free before compile-time code runs) | 20 KiB | 16 KiB until the v6m lane measures the VM-in-compile path (~10 KB on the M33, ×1.12 ≈ 11.2 KB); then measured + 4 KiB, as ADR 0012 did: **15 KiB** (measured in M6 step 3: compile-time code starts 9.5 KB deep and needs up to 11.2 KB more: recursion, a class, 64-deep `cmp` and flattening) |
   | `repl_heap_reserve` | 48 KiB | 40 KiB (the 50-line programs peak at 36–41 KB) |
   | `max_ram_image` / `repl_budget` / `install_headroom` | 32 / 16 / 16 KiB | 16 / 16 / 16 KiB |

   `max_depth` stays deterministic and keeps ADR 0012's message ("the
   board compiles at most 20 levels ..."); the stack check stays the
   backstop for shapes the depth table does not cover. If the v6m lane
   measures the worst D20 shape above 30 KiB, the Pico's `max_depth`
   drops to what fits (not below 18) or the thread stack grows; decided
   in M6 step 3.
4. **The VM's own recursion polls the floor.** `ops::MAX_NEST` and
   `fmt::MAX_DEPTH` (64 levels of `cmp`, `eqv`, flattening, `say`,
   `.raku`) were "sized so the Rust recursion fits the board's small
   stack", i.e. the Pico 2's ~50 KB; nothing measured them on a 32 KiB
   v6m stack, and the run path has no software check. `vm-core` gets
   the same kind of abort hook the parser and compiler take
   (`ParseOptions::abort`, `CompileOptions::abort`): a plain function the
   port sets, polled at each level of those recursions, which compares
   the address of a local with the floor (target-neutral) and throws "nesting
   too deep for the board's stack" instead of recursing. The 64 limits
   stay the language limit. The v6m lane measures the painted peak of a
   64-deep `say`, `.raku`, `eqv` and `cmp`, also inside `BEGIN`.
   Measured in M6 step 3 (Pico split, tethered run path, painted, of
   32,768): 64-deep `eqv` 14,388 B, `cmp` 17,556 B, flattening 15,112 B;
   inside `BEGIN` 18,796 / 20,716 / 20,580 B. Formatting costs ~368 B per
   level (`.raku` of 20/40/50 levels: 15,820 / 23,180 / 26,860 B), so a
   64-deep `say`, `.raku` or `.Str` does not fit: the check stops it at
   about 55 levels with "Nesting too deep for the board's stack" (painted
   31,584 B, ~860 B past the floor), as decided; see "M6 status notes".
5. **Acceptance on the Pico 1, and the fallback.** The Pico's default
   stays "full" only if, on a Pico 1 running the M6 firmware (after the
   cuts):
   * `--info` reports **≥ 48 KB of GC heap free after boot** and a Rust
     heap satisfying the contract;
   * every `t/repl` transcript passes on its console except the expected
     skips (D8), including the d20 depth variants and
     `t/repl/programs-*.txt` (the four 50-line programs and the dense
     class, committed in step 2 as `programs.txt` and
     `programs-dense.txt`; one session per program since step 3, see
     "M6 status notes");
   * `t/hw/gc-40k.raku` (a program holding 40 KB live) runs;
   * the deliberate-overflow check ends in a reset that safe boot reports
     (D8).

   Otherwise the Pico ships `tethered` by default and
   `docs/milestones.md` records which item failed. This replaces
   comparing the two profiles program by program, which separates
   almost nothing: tier-1 programs are either small or sized for 320 KiB.

### The `tethered` size profile and what it says

`board-runtime` gets a default-on Cargo feature `standalone-repl` that
brings `parser` and `compiler`; the `tethered` profile builds without it
(flash ≈ 355 KB instead of ≈ 596 KB on v6m: the Pico 2's ≈ 579 KB of
code less the compiler's 234,544 B (ADR 0012), +3% on v6m; ESTIMATE). The
RAM split is per (board, profile): the Pico's tethered split is a
20 KiB thread stack (the run path's 16,448 B × 1.12 ≈ 18.4 KB, + margin),
the same 1 + 4 KiB for handlers, a 64 KiB Rust heap (no REPL reserve,
but the image and temporaries need the same) and a GC heap of
156,224 B: **≈ 96.2 KB free** (≈ 94.3 KB with the v6m `.data`, ESTIMATE).
So the REPL costs the Pico ≈ 12 KB of GC heap and ≈ 240 KB of flash.
Any board can be built either way; the board definition names its
default, and a tethered-only board says so wherever someone would look:

* **Banner** (plain console, at boot and on connect), replacing the last
  two lines of today's banner:

  ```text
  microraku 0.1.0 on pico (tethered-only)
  This board has no compiler: run programs and the REPL from your
  computer with `microraku --board PORT` (docs/board.md).
  no program installed
  Commands: :run, :info, :reset, :bootsel, :help.
  ```

* **Typed Raku at the console** gets one line and the prompt back, never
  silence: `This board is tethered-only (no compiler): use microraku
  --board PORT on your computer, or :run for the installed program.`
* **`HELLO`** (D7) carries `repl = tethered-only`, `INFO` a `repl` key;
  `microraku --board PORT --info` prints `repl: tethered-only (no
  compiler on the board)`.
* **Transcripts:** a new `t/repl/tethered-only.txt` with a new target
  `console` pins the banner, the refusal and the commands; it runs on
  the board-runtime simulator built without `standalone-repl` (tier 0)
  and on a tethered-profile board. Of today's `board` transcripts,
  `run-none.txt` and `run-blink.txt` (commands and an installed program)
  also run on a tethered-only console; the others are skipped there with
  the reason.
* **`tools/run-hw`** skips the standalone-REPL steps (4b) with `# SKIP
  board is tethered-only` and runs everything else, including the
  tethered REPL; `MICRORAKU_HW_PROFILE=tethered` builds and runs that
  profile on any board, so it is exercised on hardware at least once in
  M6.
* **`docs/board.md`** gets a per-board table: chip, flash, RAM split,
  `max_depth`, "standalone REPL: yes / no (tethered-only)".

## D4. Num on the RP2040: f64, through the boot ROM

Options (num report; every RP2040 figure is an ESTIMATE, l2d removed in
every row so they compare like for like):

| Option | Speed of a Num op on the RP2040 | Rakudo compatibility | Other |
| --- | --- | --- | --- |
| **f64, add/sub/mul/div through the ROM** (chosen) | `+` ≈ 2,510 cycles (float ≈ 4%), `*` ≈ 2,575 (≈ 7%), `/` ≈ 2,600 (≈ 8%) | as on every other board, except subnormal results flushing to zero | the same images, build id and difftests everywhere |
| f32 through the ROM (would need a real f32 VM, which does not exist) | ≈ 2,478–2,491 cycles: 1–4% faster | breaks: 8 of 31 printed fractions in `t/diff`/`t/spec` change, `math-exact` and `num.raku` fail, `0.1 + 0.2`, Ints above 2^24 and every libm result diverge | `now`/`Instant`/`Duration` lose resolution (61 µs after 13 minutes, 7.8 ms after a day), breaking the `t/hw` µs budgets; `FLAG_NUM32` images split by board; saves 0 B of GC heap (a boxed f32 is still one 16 B block) |
| f64 soft-float (compiler-builtins) | `+` ≈ 2,701 (float 11%), `*` ≈ 3,277 (27%), `/` ≈ 4,348 (45%) | as f64 | no ROM caveats |

A Num op is mostly VM work (dispatch, the slow path out of the RAM
loop, boxing: about 81% on the M33, measured), so the representation
barely matters once the ROM does the arithmetic. MicroPython chose f32
on every rp2 chip; MicroRaku's default is Rakudo compatibility, and
Num is not even rare here (Rat is out of the profile, so every decimal
literal and every `/` is a Num). The decision rests on that and on f32
saving no GC heap; the speed figures are estimates that the `[hw.pico]`
Num metrics confirm or correct.

Decision:

1. **f64 on every board; there is no f32 build.** `vm-core`'s `num32`
   feature only refuses images whose `FLAG_NUM32` differs (num report 0;
   the compiler never sets the flag). design.md and PROFILE.md say "Num
   is a double"; a real f32 VM is later work for a board that needs it.
2. **Port-local ROM shims, not embassy-rp's intrinsics.** embassy-rp's
   `rom-v2-intrinsics` replaces `__aeabi_d2lz` (`f64 as i64`) with the
   ROM's `double_to_int64`, which rounds towards −∞; `vm-core` truncates
   with `as` (`fmath::trunc`, `Vm::f64_to_i64`, `builtins::num::narrow`,
   indexing, `repeat`, range bounds), so `(-3.7e0).Int` would be −4 on a
   Pico 1. The ROM also treats input NaNs as infinities, and embassy's
   `ddiv` returns NaN for `±Inf / 0`. `intrinsics` alone also exports
   f32 ROM conversions with the same rounding. So neither feature is
   enabled; `chip/rp2040.rs` defines strong `__aeabi_dadd`,
   `__aeabi_dsub`, `__aeabi_drsub`, `__aeabi_dmul` and `__aeabi_ddiv`
   that call the ROM's `_dadd`/`_dsub`/`_dmul`/`_ddiv` (91/155/183
   cycles against 301/877/1,948 soft) only when both operands are finite
   and, for division, the divisor is non-zero; anything else goes to
   compiler-builtins' `__adddf3`/`__subdf3`/`__muldf3`/`__divdf3`, which
   are IEEE-exact. `ddiv` saves and restores the SIO divider state around
   the ROM call, as embassy's wrapper does. The ROM function pointers are
   looked up once at boot, after the version check, so no call pays
   embassy's per-call `rom_table_lookup` (what `rom-func-cache` would
   cache). Comparisons and every conversion (`d2lz`, `l2d`, `i2d`, ...)
   stay with compiler-builtins.
3. **Remaining ROM caveats.** The ROM flushes subnormal inputs and
   results to zero: accepted as a documented divergence on the RP2040
   (PROFILE.md's Num row, `docs/board.md`), recorded by a `t/hw` test, not
   a `known-divergences.txt` entry (the host is right); a subnormal check
   around each call would cost cycles on every op for values no test or
   example uses. ROM v1 (B0 silicon, 2020 engineering parts) has no
   doubles: the firmware reads `rom_version_number()` at boot and, on v1,
   starts no VM and says why ("this RP2040 has boot ROM v1 (B0 silicon);
   MicroRaku needs B1 or later"); a soft-float build for B0 is not made.
4. **`vm-core`: drop the wasted conversion in `Numeric::f()`.** `match
   { I(i) => i as f64, F(f) => f }` compiles to an `__aeabi_l2d` on every
   call, twice per `Vm::arith` and `Vm::num_cmp` even for two Nums: 8% of
   a Num op on the Pico 2, ~650 M0+ cycles with soft f64 (num report 2).
   Both chips gain.
5. **Tests.** A new `t/spec/num-edges.raku` (every tier): `(-3.7e0).Int
   == -3`, `(-2.5e0).truncate`, `Int(-0.5e0)`, `(-2.5e0).round`, `%` on
   negative Nums, `Inf/0e0`, `-Inf/0e0`, `0e0/0e0`, NaN in comparisons
   and conversions. Tier 1 never runs the ROM path (QEMU has no RP2040
   ROM), so the Pico 1 runs it in tier 2 with the other Num files
   (`t/spec/num.raku`, `math-exact.raku`, `coercions.raku`,
   `int64.raku`, `t/diff/nums.raku`) and `t/hw/num-rom.raku` (subnormals
   flushed, ROM version, the shims' fallbacks). The Num micro-benchmarks
   of the num report (`+`, `*`, `/`, `<`, `sqrt`, `sin`, `exp`) become
   `[hw.pico]` metrics. `fmath::sqrt` (54,134 M0+ cycles soft) and
   `ddmath` `sin`/`cos` (525,708 cycles soft, 4.2 ms) are the real "Num is
   slow on the M0+" risk and f32 does not fix them; the ROM's `_dsqrt`
   and precomputed coefficients are later work unless the Pico 1 numbers
   demand them in M6.

## D5. Flash layout for the Pico (2 MiB)

`RP2350`'s plan needs 2,184 KiB before littlefs (1,024 + 2 × 512 + 2 × 4
+ 128), so the Pico gets its own `FlashPlan` (`port_common::layout::PICO`,
the same geometry: 4 KiB sectors, 64 KiB blocks, 256-byte pages on the
W25Q16):

| Region | Offset | Size |
| --- | --- | --- |
| firmware (boot2 at 0) | `0x00_0000` | 768 KiB |
| slot A | `0x0C_0000` | 256 KiB |
| slot B | `0x10_0000` | 256 KiB |
| header copies 0, 1 | `0x14_0000` | 2 × 4 KiB |
| prelude | `0x14_2000` | 128 KiB |
| littlefs | `0x16_2000` | 632 KiB |

* Firmware 768 KiB is the design ceiling `budgets.toml` already uses for
  the compiler firmware. Pico 2 firmware 640,272 B less its ~61 KB
  prelude blob is ≈ 579 KB of code; +2.9% on v6m ≈ **596 KB**, ≈ 190 KB
  headroom (ESTIMATE). Tethered profile ≈ 355 KB (D3). MicroPython's
  RPI_PICO gives its firmware 640 KiB (brief Q1).
* 256 KiB slots: the largest program image in the corpus is 16,604 B;
  `HELLO` reports `slot_bytes`, and installs larger than a slot are
  refused as today.
* The prelude images are chip-neutral, so its region and blob are the
  same as the Pico 2's (60–61 KB, plus the prelude's name table, D3).
* `FlashPlan::validate` runs in a `const` as for `RP2350`; a test pins
  the table above.

## D6. Board definitions as data

### What a board definition holds

A `const BoardDef` per board in `rp2-logic::boards` (`pico`, `pico2` in
M6), checked by `const` assertions like `FlashPlan` (including the
Rust-heap contract of D3 against a stated idle figure), read by
`build.rs` (a build-dependency on `rp2-logic`, no parser, no new crate),
by the firmware (`include!` of what `build.rs` generates) and, through
`xtask board <name> [key]`, by the shell tools. Rust, not TOML:
everything that consumes it is Rust except the scripts, a TOML parser
would be a new build dependency, and `layout::RP2350` already set the
pattern. pico-sdk's `<board>.h` that feeds both CMake and C is the same
idea (brief finding 7).

| Field | Pico | Pico 2 | Part |
| --- | --- | --- | --- |
| `name` | `pico` | `pico2` | run time (banner, `HELLO`) |
| `chip` | `Rp2040` (target `thumbv6m-none-eabi`, UF2 family, RAM base/size, MMIO table); reported as `rp2040` | `Rp2350` (package A, `rp235xa`); reported as `rp2350` | link time; run time (`Board::chip()`, `HELLO`) |
| `flash` | `layout::PICO` (2 MiB) | `layout::RP2350` (4 MiB) | link time (firmware and prelude regions), run time (slots, littlefs) |
| `boot` | `Boot2::W25q080`: must match the Cargo feature `boot2-w25q080` the board feature turns on; `build.rs` checks | `ImageDef` | build time |
| `ram[profile]` | full: thread 32 KiB, handlers 4 KiB + 1 KiB guard, Rust 96 → 64 KiB, GC the rest; tethered: thread 20 KiB, Rust 64 KiB | full and tethered: stack the rest (~49.6 KiB), Rust 128 KiB, GC 320 KiB | link time (stack placement and sizes); run time (GC/Rust split of one region) |
| `default_profile` | `Full` (D3 acceptance) | `Full` | build time (Cargo default feature) |
| `repl` | `max_depth` 20, margin 2 KiB, `EVAL_STACK` 16 KiB, reserve 40 KiB (D3) | 32, 6 KiB, 20 KiB, 48 KiB | run time |
| `images` | `max_ram_image` 16 KiB, `repl_budget` 16 KiB, `install_headroom` 16 KiB, `rust_heap_limit` 32 KiB | 32, 16, 16, 32 KiB | run time; `rust_heap_limit` also read by the tools |
| `pins` | named pins: `LED` → 25, `GP0`…`GP28` | the same | run time |
| `led` | `Some(Gpio(25))` | `Some(Gpio(25))` | run time (a capability) |
| `usb` | VID:PID, manufacturer `microraku`, product `microraku-pico`, serial = the flash unique id | product `microraku-pico2`, serial = chip id | run time |
| `clock` | 125 MHz (embassy-rp default) | 150 MHz | run time |

The Pico's USB serial must stay the flash unique id: in BOOTSEL,
`picotool --ser` matches an RP2040 by its picoboot flash id, not by a
USB string (`picotool/picoboot_connection/picoboot_connection.c`), so
the same serial selects the board in both modes (D8).

### The LED as a capability

The Pico's and the Pico 2's LEDs are both GPIO 25, so
`examples/blink.raku` runs unchanged on a Pico 1. The definition still
records the LED, because a Pico W/2 W drives it from the CYW43
(MicroPython resolves `Pin("LED")` through its board's `pins.csv`, brief
finding 7): `Pin.new('LED', :out)` resolves a name through the board's
`pins` table (a new native `__board-pin`), and `Board::name()` and
`Board::chip()` (`our` subs of the `Board` module) give the board and
chip names. On the host `Board::chip()` is `rp2350` and `Board::name()`
`sim`, since `hal-fake` simulates the RP2350's registers; on QEMU they
are `rp2350` and `qemu` for the same reason; the chip name is the
register map a program sees. A board without the pin dies as a bad pin
number does today ("this board (NAME) has no pin named LED"). The name
lookup happens on the board at run time, so images stay board-neutral,
and every board and the host have the same natives (the host's
`hal-fake` board answers `LED` → 25): **one VM build id per checkout**,
whatever the board. This is the rule that keeps D7 simple: capabilities
differ in values, never in global names.

### Per-board builds now, per-chip firmware plus a board blob later

| | Per-board builds (M6) | Per-chip firmware + board blob (M8 Distribution) |
| --- | --- | --- |
| Builds | one per board and size profile (3 in M6: pico2, pico, pico tethered) | one per chip and size profile |
| Link-time parts | baked in | fixed per chip: boot block (the RP2040's boot2 written into the UF2's first 256 bytes per board, with its CRC, datasheet §2.8.1; embassy-rp's flash driver re-runs whatever boot2 is in flash after a write, so a patched boot2 also re-enters XIP), the smallest flash of the chip (2 MiB) for the firmware and prelude regions, the stack sizes and places |
| Run-time parts | constants | read at boot from a small flash region written with the UF2, verified like the prelude blob (magic, format, CRC), refused with a message if wrong |
| New board | a `const` and a feature, a firmware build | a data file turned into a blob, no Rust build |
| Risk | none new | a firmware that boots with the wrong blob; a second artifact to keep in step |

M6 builds per board: two boards do not need the blob, and the
link-time/run-time split in `BoardDef` keeps the later move mechanical.
**What M8 Distribution gets from this** (`docs/milestones.md` lists M8
as not designed yet): the list of `BoardDef`s and their profiles is the
release matrix (one UF2 per board and size profile, named
`microraku-<version>-<board>[-tethered].uf2`); `name`, `chip` and `repl`
in `HELLO` let the host say which firmware a connected board runs and
whether it can compile; the one-build-id-per-checkout rule means one
host release talks to every board firmware of the same release; `?abi`
and `?mmio` (D7) make prebuilt images diagnosable; the run-time part of
`BoardDef` is the board blob's schema when per-chip firmware arrives.
Package metadata that names required capabilities (`led`, `pwm`) is
Distribution's decision, not M6's.

## D7. Image versioning

### What exists (read at 99d7dd9)

* Image header: magic `MRBC`, `version` (`major << 16 | minor`, now 1.2),
  `flags` (`FLAG_NUM32`, `FLAG_LIBRARY`; unknown flags refused), CRC, and
  word 15 reserved (the verifier requires 0). A major mismatch or a newer
  minor fails with "bytecode format version X.Y is not supported by this
  VM (expects A.B); recompile ..." (ADR 0007; "minor bumps only add
  opcodes or flags").
* Image metadata (ADR 0013): `DEFINE`-only globals with reserved `?`
  names (`?dist`, `?use`, `?src`), which every verifier since 1.1
  accepts, which take no name-map entry, and which `program_uses` already
  reads. ADR 0013 chose them so "the format stays".
* `HELLO` (ADR 0010, protocol 1): protocol, image format, **VM build id**
  (CRC over the sorted global names of a bare VM, before the prelude),
  prelude state and CRC, heap and slot sizes, board and firmware names.
  The host refuses another protocol, a newer format, a different build
  id and a bad prelude before it sends anything, always advising "flash
  the firmware built from this checkout". `Hello::decode` reads the
  fields in order and ignores trailing bytes.
* The prelude blob records the image format and build id it was
  compiled against and is refused at boot on a mismatch.
* An installed program records nothing about the builtins or the
  prelude it was compiled against; after a firmware update it loads if
  its imports still link. ADR 0013 records the real failure: a prelude
  rename (`Board::EXPORT::DEFAULT::Pin`) broke an installed program while
  the build id stayed the same.

### What "target" means for an image

Images are chip-neutral by design: little-endian 32-bit value words,
offsets instead of pointers (ADR 0002), no machine code. Tier 1 relies
on it daily (the same image on the host, on QEMU and on the Pico 2), and
D6 keeps board differences in run-time values. What an image depends on
is (1) the format version, (2) the Num width (`FLAG_NUM32`), (3) the
builtin global names (the build id), (4) the prelude's exports and, for
an image that uses MMIO, (5) the register map it was written for.
MicroPython puts the arch in `.mpy` headers because `.mpy` may hold
native code and its qstr indices are an ABI (brief Q6); neither applies.

### Decision

* **No format bump and no chip field in the header.** One compile runs
  on every board of the same checkout, and older firmwares keep loading
  newer images.
* **`?abi <build id> <prelude CRC>`** (8 hex digits each), a `DEFINE`-only
  metadata global in every program image compiled for a run or an
  install (`-e`, `--install`, `-o`; not REPL line images, prelude images
  or module bundles, which never outlive the session or are checked by
  the blob header). `compiler` cannot depend on `vm-core`, so the values
  come in a new `CompileOptions::abi` field set by the caller: `port-host`
  from its own VM and prelude; `tether` from the board's `HELLO` (whose
  build id must equal the host's anyway, and whose prelude CRC is what
  the program will link against). The VM never refuses an image for its
  `?abi`: linking decides, as today, so a program that uses only
  unchanged names survives a firmware update. It is for messages:
  * a failed link adds "(compiled for builtins 5c491a8e and prelude
    77aa0e13; this firmware has 0d1e2f3a and 77aa0e13: recompile it)";
  * at boot, an installed program whose `?abi` differs gets a banner
    line: "installed program blink.raku was compiled for other builtins
    (or another prelude); reinstall it if it misbehaves", saying which of
    the two differs, and an `INFO` key `installed-abi`; it still
    autoruns (safe boot stops a crash loop);
  * an image without `?abi` (every image before M6) gets no line.
* **`?mmio <chip>`**, a `DEFINE`-only metadata global the compiler writes
  only into an image that contains `MMIOREAD`/`MMIOWRITE` **and** whose
  target chip it knows: the tethered host (from `HELLO`), the board's
  own REPL, or `microraku -o --chip NAME`. The VM refuses such an image
  at load on a board whose chip differs: "this program uses the
  registers of the rp2350 (compiled for it); this board is an rp2040".
  Images without MMIO, or compiled without a known chip, stay
  chip-neutral and rely on the allow-list. This makes the SIO-offset
  hazard (D1) loud for prebuilt and moved images.
* **`HELLO` appends `chip: str` and `repl: u8`** (standalone /
  tethered-only) after the protocol-1 fields, **under protocol 1**:
  `Hello::decode` ignores trailing bytes, so an older host still talks to
  a new board, and a new host reads the two fields as optional (absent:
  chip unknown, standalone, i.e. every M5 firmware, all Pico 2s). ADR
  0016 D8 appends `max_ram_image: u32` after them the same way (absent:
  0, unknown). No
  `image_flags` field: no board has an f32 VM (D4), and a field for it
  waits for one, with its own decision. `INFO` adds `repl`, `chip`,
  `max-depth`, `installed-abi`, `heap-free-boot`, `rust-heap-idle` and
  `handler-stack-peak` (RP2040).
* **Messages say which side is older.** Where the host can tell (the
  protocol and the format version are ordered), it says "this microraku
  is older than the board's firmware: update microraku" or "the board's
  firmware is older: flash ..."; for a build-id difference, which has no
  order, "the board's firmware and this microraku come from different
  builds: use the microraku of the board's release, or flash the
  firmware built from this checkout".

| Mismatch | Caught where | Message |
| --- | --- | --- |
| Tether protocol | `HELLO` prefix (fixed forever) | which side is older, and what to update |
| Format major, or one side's minor newer | `HELLO` (host); image load (VM) | the board runs bytecode A.B, this compiler writes X.Y: update microraku / flash ... |
| Num width | image load (flag check); no `HELLO` field until an f32 VM exists | "num32 build mismatch" (today's) |
| Builtin names | `HELLO` build id; link at load; boot for installed programs (`?abi`) | different builds (build ids); the link error names the symbol and both `?abi` halves |
| Prelude | boot (blob header); `HELLO` state and CRC; boot for installed programs (`?abi`) | the board's own message; a warning when only the CRC differs; the installed-program banner line |
| Chip-specific MMIO addresses | load (`?mmio`, when present); run time: the chip's allow-list (`X::MMIO` `BadAddress`) | "this program uses the registers of the rp2350 ..."; for untagged images, the allow-list, `Board::chip()` and the `# requires: chip` tags (D8) |

This closes design.md's open question "Bytecode format versioning, so a
host compiler and a board VM of different versions fail cleanly": ADR
0007 (format rule), ADR 0010 (handshake), ADR 0013 (metadata globals)
and this ADR (`?abi`, `?mmio`, the appended `HELLO` fields, messages by
direction, no chip field in the header).

## D8. Testing tiers for the RP2040

*Since ADR 0024: a board's expected skips are `boards/<board>/expected-skips.txt`, and its budget tables and keys are in `boards/<board>/budgets.toml`.*

### Requirement tags

Programs and transcripts declare what they need in a leading comment;
the runners skip with the reason (`# SKIP needs chip rp2350, this board
is rp2040`) instead of failing, and count skips in the TAP summary:

* `# requires: chip rp2350` (or `rp2040`): the register map, compared
  with `Board::chip()` / `HELLO` `chip`. Host and QEMU answer `rp2350`
  (D6), so the existing coverage and the `icount mmio-sio` ratchet keep
  running there.
* `# requires: gc-free N`: GC heap free after boot (`INFO`
  `heap-free-boot`).
* `# requires: max-depth N`: the board's `max_depth`.

`# targets:` keeps its meaning for transcripts (which REPL kinds:
`host`, `board`, `tethered`, and the new `console`); `# requires:` is the
one syntax for device properties, parsed by `crates/tether/src/transcript.rs`
for transcripts and by `run-hw`/`run-qemu`/`run-host` for programs.
They are separate because they are separate axes: where a transcript
runs, and what the device must have.

Tagged in M6 (from `grep -l "is address\|0x400\|0xD000"` and the memory
report's out-of-memory list; numeric literals in `t/spec/int64.raku` and
`t/qemu/int64.raku`, the host-only `t/spec/mmio-map.raku`, and
`t/qemu/modules.raku`, whose SIO `CPUID` at `0x000` is the same on both
chips, need no tag):

| Tag | Files |
| --- | --- |
| `chip rp2350` | `t/hw/mmio.raku`, `t/hw/mmio-edges.raku`, `t/hw/edge-storm.raku`, `t/spec/mmio.raku`, `t/qemu/mmio-sio.raku`, `t/repl/mmio.txt`, `examples/mmio-blink.raku` |
| `gc-free N` (N measured in step 3) | `t/qemu/gc-churn.raku`, `t/qemu/react-blink.raku`, `t/spec/big-strings.raku`, `t/spec/gather-take.raku`, `t/spec/gc-alloc.raku`, `t/spec/limits.raku`, `t/spec/recursion.raku`, `t/hw/gc.raku`, `t/hw/latency-gc.raku` |
| `max-depth 32` | `t/repl/limits.txt`, `t/repl/nesting.txt` |

New in M6, flat (run-hw globs `t/hw/*.raku`): `t/hw/mmio-rp2040.raku`
(the RP2040 allow-list and its refusals), `t/hw/edge-storm-rp2040.raku`,
`t/repl/mmio-rp2040.txt`, `examples/mmio-blink-rp2040.raku` (all
`chip rp2040`), `t/hw/gc-40k.raku` (a GC pause with 40 KB live, every
board), `t/hw/num-rom.raku` (D4), `t/spec/num-edges.raku` (D4),
`t/repl/limits-d20.txt` and `t/repl/nesting-d20.txt` (`max-depth 20`:
today's two transcripts at depth 20, the deep inputs one level past it),
`t/repl/input-limit.txt` (the 2 KiB-input refusal moved out of
`limits.txt`, every board), `t/repl/programs.txt` (the memory report's
four 50-line programs and the dense class, `# targets: host board
tethered`; `programs-subs.txt`, `-collections`, `-classes`,
`-exceptions` and `-dense` since M6 step 3), `t/repl/tethered-only.txt`
(D3).

**The expected skip set on a Pico 1** is exactly the 18 files of the
table above (7 + 9 + 2). Any other skip fails the M6 exit criterion, so
"passes" cannot be met by skipping.

### Tier 0 (host, `just gate`)

* `rp2-logic` tests both chips' tables (MMIO allow-lists, PSM masks, pin
  registers, watchdog load) and both board definitions in one host run
  (they are values, not features), including the Rust-heap contract.
* `layout::PICO` pinned by a test like `rp2350_matches_the_documented_plan`.
* The board-runtime simulator runs the `board` transcripts once more
  with the Pico's `repl` values (`max_depth` 20: the d20 variants), and
  once without `standalone-repl` (`tethered-only.txt`, the `HELLO`/`INFO`
  fields).
* `?abi`: the compiler writes it from `CompileOptions::abi`; the link
  error and the installed-program banner line name both halves
  (`board-runtime` and `tether` tests); an image without it is silent.
  `?mmio`: written only with MMIO and a known chip, refused on the other
  chip. `HELLO` with and without the appended fields; the messages by
  direction.
* The deep-data spec test for the root stack (D3), `num-edges.raku`
  (D4), the VM's stack-floor hook in the simulator (D3.4).
* Num: the `Numeric::f()` change is covered by the existing spec suite.

### Tier 1 (QEMU)

* **A thumbv6m lane on `mps2-an505`**, as the thumbv6m report ran it:
  the target triple selectable in `tools/run-qemu`,
  `tools/lib/qemu-tether.bash` and `build_port`; `ports/qemu`'s heap
  atomics via critical sections, its `MSPLIM` uses behind
  `cfg(not(target_has_atomic = "32"))`, the v6-M HardFault stub (no
  `msr MSPLIM`, `ldr`/`bx` instead of `b`); the tether firmware links
  with a patched copy of cortex-m-rt's `link.x` without the 32-vector
  assertion (UART0 RX is IRQ 32 on AN505; the RP2040 has 26 IRQs);
  **CCR.UNALIGN_TRP set**, so v6-M's alignment rule is enforced. As built
  in M6 step 3: `MICRORAKU_QEMU_TARGET=thumbv6m-none-eabi`; a build
  script `cfg(v6m)` instead of the atomics `cfg`; the M33's limit
  registers written as `.inst.w` encodings (the v6-M assembler rejects
  their names), so the suite firmware keeps `MSPLIM`; and instead of a
  patched `link.x`, the flash vector table stops at 32 lines and the
  firmware copies it to RAM with line 32 added (VTOR), which keeps
  cortex-m-rt's script unpatched.
* **What each lane runs.** The v6m suite firmware (`tools/run-qemu`)
  keeps the M33 suite firmware's heap, so its icounts compare with the
  M33's and measure code, not RAM. The v6m tether firmware gets the
  **Pico's full split** (RAM 258 KiB, which offsets the QEMU board's
  16,780 B of statics against the Pico's 22,976, as the memory report
  did; thread stack at the bottom on PSP, handlers on MSP at the top,
  with the M33's `PSPLIM`/`MSPLIM` standing in for the RP2040's MPU
  guards at the same addresses). Its expectations, by board definition:
  tether check 2 reads the board's `repl_heap_reserve` (40 KiB fits); check
  17 asks for the board's margin plus `EVAL_STACK` spare at the board's
  `max_depth` instead of "8 KiB at depth 32"; the `gc-free`,
  `max-depth 32` and chip-tagged files are skipped by tag, with counts
  printed; the Rust-heap contract is checked from the boot figures. As
  built in M6 step 3, check 17 asks for the board's stack margin (2 KiB)
  to spare at `max_depth` 20, the M33 lane keeping its 8 KiB: margin plus
  `EVAL_STACK` cannot be spare at the deepest compile on either board
  (27.9 KB + 17 KiB > 32 KiB; 35.8 KB + 26 KiB > 48.5 KiB), and
  compile-time code at that depth is refused by the `EVAL_STACK` check,
  which is its purpose.
* **Measured there in step 3:** the worst D20 shapes, the 64-deep
  structural operations (D3.4), the VM inside a compile (`EVAL_STACK`),
  the poll gap, the `gc-free` values of the tagged programs, and the
  handler frames' size from the ELF. Results in D3 (measured in M6 step
  3); the handler stack (the QEMU board's alarm and UART interrupts,
  painted) peaks at 336 of 4,096 B, the Pico's Embassy executor frames
  are step 5's; the `gc-free` values, each program's need on the host
  (the smallest `--heap-limit` with the same output, less the host VM's
  59,984 B at boot) rounded up to a thousand: `t/qemu/gc-churn.raku`
  177000, `t/qemu/react-blink.raku` 142000, `t/spec/big-strings.raku`
  261000, `t/spec/gather-take.raku` 88000, `t/spec/gc-alloc.raku` 148000,
  `t/spec/limits.raku` 146000, `t/spec/recursion.raku` 247000,
  `t/hw/gc.raku` 134000, `t/hw/latency-gc.raku` 140000 (the Pico 2 has
  ~265 KB free, the Pico split on QEMU 79,296 B).
* **A deliberate overflow** (a `test-commands` firmware feature, never
  in release builds: a tether request that recurses with large frames
  until it faults) on the v6m lane must end in a recorded fault and a
  reset with safe boot's report; on QEMU `PSPLIM` catches it, so this
  checks the layout, the floor symbols and safe boot, not the M0+
  lockup, which only the Pico 1 shows.
* An505 runs v6-M code but does not reject v7/v8-only instructions.
  That is acceptable: rustc's thumbv6m target cannot emit them, and the
  thumbv6m assembler rejects v7 mnemonics in our `asm!` (the report
  needed `.inst.w` to force one). The strict `microbit` machine
  (ARMv6-M, 264 KiB with `-global nrf51-soc.sram-size=0x42000`, no MPU)
  stays optional, not adopted.
* Not adopted: **rp2040js** (the only emulator with RP2040 peripherals
  and USB CDC, but no flash writes, so no installs; embassy-usb in it is
  UNVERIFIED) is later work as a boot smoke test; **Renode** has no
  maintained RP2040 platform. Nobody runs rp2 firmware in CI (brief Q7).
* `budgets.toml` `[qemu]`, following its hyphenated keys: `<prog>-v6m`
  icounts, `repl-stack-peak-v6m`, and the new `stack-peak-v6m` (the
  tether run path); `[flash]` `vm_bytes_v6m_max` /
  `vm_compiler_bytes_v6m_max`, first recorded from the main checkout
  (the report's absolutes carry worktree paths: ESTIMATE 322.8 KB and
  625.3 KB; recorded in M6 step 3: 336,700 and 649,224 B, after step 4's
  boot-RAM cuts added ~11-13 KB to both lanes).

### Tier 2 (a Pico 1 on the runner)

* **Board selection in `tools/run-hw`**, which today pools all
  `[hw.boards.*]` tables, dies when several microraku boards are on USB,
  uses one global probe-rs `chip`, and builds before it selects:
  1. Boards are grouped by their `board` value (the board definition);
     each group is a pool, and a run takes the first free board of the
     pool (as today's single pool).
  2. `just test-hw` runs every group configured, one after the other;
     `MICRORAKU_HW_BOARDS=pico2` (a list of board definitions) limits it,
     `MICRORAKU_BOARD=<name>` pins one physical board.
  3. A configured group with no board attached is a `Bail out!` (exit 2)
     unless `MICRORAKU_HW_BOARDS` excludes it, so a Pico 2-only machine
     sets `MICRORAKU_HW_BOARDS=pico2` and a skipped Pico 1 can never look
     like a pass.
  4. With no tables, run-hw detects each attached board's definition
     from its USB product string (`microraku-pico`, `microraku-pico2`)
     or, in BOOTSEL, from `picotool info` (RP2040 or RP2350), and dies
     only when two boards of one definition are attached.
  5. The probe-rs chip (`RP2040` or `RP235x`) comes from the board
     definition (`xtask board <name> probe_chip`), not `[hw] chip`.
  6. The firmware is built after the group is chosen, once per board
     definition and size profile.
  7. The lock is per physical board as today, and the lock descriptor is
     closed before the next group starts.
  8. Serials are per machine, so they live in an untracked
     `runners.local.toml` (gitignored, read over `runners.toml`):

     ```toml
     [hw.boards.pico2-a]
     board = "pico2"
     usb_serial = "0123456789ABCDEF"
     [hw.boards.pico1-a]
     board = "pico"
     usb_serial = "E6614103E7000000"   # the USB serial (lsusb, picotool info): the flash unique id
     ```

  9. `MICRORAKU_HW_PORT` is accepted only with `MICRORAKU_BOARD`.

  Flashing uses `picotool --ser <usb_serial>` (picotool 2.3.1 has
  `--ser`, brief Q7); the console is found by the board's USB product
  string (`usb-microraku_microraku-pico_*`).
* **What runs on the Pico 1:** the same tier-1 set, the `t/repl`
  transcripts (expected skips above), install and autorun (blink),
  packages, `t/hw`, the Num files (D4), and the deliberate overflow,
  which must end in safe boot's "restarted after a stack overflow" line,
  about 1 s after the request (amended by "M6 status notes", step 7 on
  an RP2040: the HardFault handler records it; first decided as a
  lockup, a watchdog reset and "(likely)", with the watchdog period
  measured (E1), which is left to a check of its own).
* **Budgets for the Pico 1** in per-board tables, the Pico 2's moving
  too so both read the same way: `[hw.pico2]`/`[gc.pico2]` (today's
  `[hw]`/`[gc]`) and `[hw.pico]`/`[gc.pico]`, with `# metric
  hw.pico.KEY` lines (run-hw's metric pattern and `xtask budgets
  --hw-log`'s table list, `crates/xtask/src/hwlog.rs`, learn the
  sub-table); timings there use the worst of four runs plus 25% (the M3
  method). Deterministic RAM figures go to a new exactly-ratcheted
  `[ram]` table: `pico_static_bytes` and `pico_thread_stack_bytes` from
  the ELF (`report_firmware` already prints the sections),
  `pico_gc_free_after_boot_min` and `pico_rust_heap_idle_bytes` from
  `INFO` (`heap-free-boot`, `rust-heap-idle`), and the same four for
  `pico2`. `[flash]` gets `microraku_pico_bytes`. `[hw.pico]` also
  records `repl_stack_peak_bytes` of `programs.txt` (the 50-line
  programs' headroom) and `handler_stack_peak_bytes`. ESTIMATE for the
  GC pause: the heap is ~45% of the Pico 2's and GC code runs +8–11%
  instructions at 125 instead of 150 MHz, so a full collection should
  stay under the Pico 2's 20–23 ms; UNVERIFIED.
* **Buying:** RP2040 B2 parts (any current Pico); on arrival, record
  `CHIP_ID` and the boot ROM version in `docs/board.md`. A B1 board would
  hit RP2040-E5 (USB enumeration on a busy bus), which matters on a
  runner hub shared with the Pico 2 and the Debug Probe; if only B1 is at
  hand, `docs/board.md` records the flakiness risk.

## Implementation plan (M6, in order)

1. `just check` with thumbv6m (D2), `ports/common` on v6m and the
   tethered `board-runtime`.
2. `ports/rp2350` → `ports/rp2` on the Pico 2 only: features, board
   definitions (with the per-board `Config` values), `rp2-logic` with
   the chip tables, the linker-symbol stack floor; commit
   `t/repl/programs.txt`; `just test-hw` on the Pico 2 passes with its M5
   budgets (renamed keys only).
3. Tier-1 thumbv6m lane with the Pico's split, its expectations and
   budgets; the VM's stack-floor hook; the requirement tags and the d20
   transcripts; the measurements listed in D8; the deliberate overflow
   on QEMU.
4. Boot-RAM cuts (root stack, natives table, name tables) and the
   `Numeric::f()` fix, on every board; budgets re-based, with the reason
   in `budgets.toml`: `[qemu]` `vm-boot` and other icounts, `[flash]`
   VM and firmware sizes, `[hw]` `repl_rust_heap_peak_bytes` (81,920
   assumes today's idle heap).
5. RP2040 chip support: boot2 feature, the PSP/MSP stacks and MPU
   guards, paint classification, safe boot with E1, clock and time, the
   MMIO table, the ROM shims and the ROM version check, portable-atomic
   with critical sections, `layout::PICO`.
6. `?abi`, `?mmio`, the appended `HELLO` fields and the `INFO` keys,
   messages by direction, `Pin.new('LED')`, `Board::name()` /
   `Board::chip()`, the `tethered` profile and its messages, the new
   `t/hw` and `t/spec` files.
7. A Pico 1 in tier 2: `run-hw` board selection, per-board budget
   tables and `[ram]`, budgets recorded; the D3 acceptance decides the
   Pico's default size profile.

Docs updated when the code lands (not before, since they describe what
exists): AGENTS.md (the crate table: `rp2-logic` in `ports/rp2/logic`,
may depend on `hal` and `port-common`; `xtask` on `rp2-logic`; the tier-2
line names both boards), design.md (`port-rp2350` at the HAL and crate
sections, the tier table's QEMU and hardware rows, "Several Pico 2
boards serve parallel agents"), `docs/testing.md` (`rp2350-logic`, the
requirement tags, `[ram]`), `docs/board.md` (the per-board table, the
Num divergence, `?abi` messages), README (`ports/rp2`).

## M6 status notes

**Step 3** (2026-12-03, the tier-1 thumbv6m lane; QEMU only, no RP2040
was connected, so every figure is from ARMv6-M code on the AN505's
Cortex-M33 and UNVERIFIED on an RP2040):

* Landed as decided: the lane in `just test-qemu` (both firmwares, the
  tether board with the Pico's split from `rp2_logic::boards::PICO`,
  `PSPLIM`/`MSPLIM` for the MPU guards, unaligned accesses trapped), the
  VM's stack check (`vm_core::StackCheck`, set by the board runtime from
  its floor), the requirement tags honoured by `xtask spec`,
  `tools/run-qemu`, `tools/test-qemu-tether`, `--repl-transcripts` and
  `tools/run-hw`, the `-d20` transcripts and `input-limit.txt`, the
  deliberate overflow (check 20), the `-v6m` budgets.
* Pulled forward from step 6: the `INFO` key `heap-free-boot`, which the
  `gc-free` tags read.
* **Decided by measurement:** `EVAL_STACK` 15 KiB (was 16 KiB until
  measured); the 2 KiB margin and the 32 KiB thread stack at `max_depth`
  20 hold (D3).
* **Found and fixed:** the stack floor (compile and VM) was computed
  from the stack pointer (`stack_free`) and the address of a local in a
  large frame, which put it up to the frame's size (kilobytes in
  `Runtime::new`) above the bottom plus margin; it is now taken in a
  small frame of its own (`stackfloor::floor_of`), on every board.
* **Contradicts a decision, for step 7 to settle:** (1) D3.4's 64 levels
  of formatting do not fit the Pico's 32 KiB thread stack on the run
  path (~368 B per level on v6m, stopped at about 55 levels by the
  check), so `t/spec/deep-data.raku` (60 levels) fails on the Pico split
  and is not in D8's expected skip set: a 40 KiB thread stack (8 KiB
  less GC heap), a smaller formatting frame, or a test at 50 levels.
  (2) D3.3's `repl_heap_reserve` of 40 KiB does not cover one 50-line
  program's compile (up to 41 KB) plus the compile guard's 8 KiB in a
  session that already holds another program: on the v6m lane the third
  program of `programs.txt` ran out of Rust heap while compiling (a clean
  error). The transcript became one file per program (each compiles in
  a fresh session, as the memory report measured them); a larger
  reserve would only make the session "full" earlier. (3) D8's check 17
  ("margin plus `EVAL_STACK` spare at `max_depth`") cannot hold on
  either board; it asks for the margin (see Tier 1).
* Deviations: no patched `link.x`; a RAM copy of the vector table adds
  UART0's line 32 (Tier 1). The VM's recursions poll the stack check
  from their second level on, not at the first: the first level runs on
  the stack its caller left, which the margin covers, and most calls
  (flattening a flat argument list) never recurse; polling every level
  cost ~1% of the CPU in `t/hw/latency-gc.raku` on the Pico 2.
* **The Pico 2's `latency-gc` budgets moved:** `edge_gc_latency_median_us`
  2,140 → 3,950 and `edge_gc_idle_pct_min` 8 → 5.9 (`budgets.toml` has
  the A/B bisection: the ~200 B of boot-time code for `heap-free-boot`
  takes the median from ~1.73 to ~2.95 ms with unchanged instruction
  counts, the XIP layout effect recorded there before; the phase keeps
  the CPU ~90% busy). Every other `[hw]` figure stayed within budget.
* Expected skips on the M33 lane and the Pico 2: `limits-d20.txt` and
  `nesting-d20.txt` (`max-depth 20`).

**Step 5** (2026-12-03, the RP2040 chip support; no RP2040 was
connected, so nothing here ran on silicon: every behaviour on a Pico 1
is UNVERIFIED):

* Landed as decided: `board-pico` builds (`cargo pico`, and the
  tethered profile with `--no-default-features`) with boot2 at
  `0x1000_0000` (a linker check that it is 256 bytes), the vector table
  at `0x1000_0100`; `memory.x` from the board definition
  (`BoardDef::split_map`): thread stack `0x2000_0000`-`0x2000_8000`
  (`0x2000_5000` tethered) on PSP, entered through a `global_asm!`
  trampoline from cortex-m-rt's `main` on MSP, handlers on MSP
  `0x2004_1000`-`0x2004_2000`, `.data`/`.bss`/Rust heap from the thread
  stack's top, the GC heap the rest up to the 1 KiB guard at
  `0x2004_0C00`; the PMSAv6 guards (8 KiB at `0x1FFF_E000`, 1 KiB at
  `0x2004_0C00`, `PRIVDEFENA`); the paint of the lowest 1 KiB of the
  thread stack and 256 B of the handler stack, read before it is
  repainted; the floor `__microraku_thread_stack_bottom`; safe boot with
  the RP2040's `PSM_WDSEL` mask and `LOAD` = 2 × the period (E1); the
  RP2040 MMIO table and pins (`FUNCSEL` 5, no `ISO`); clock and time on
  `TIMER` through embassy-time; strong `__aeabi_dadd`/`dsub`/`drsub`/
  `dmul`/`ddiv` calling the ROM's routines (pointers read once at boot,
  the SIO divider saved around `_ddiv` when dirty) only for operands
  `rp2_logic::romfloat` admits, compiler-builtins otherwise; ROM v1
  answers every console connection with "this RP2040 has boot ROM v1 (B0
  silicon); MicroRaku needs B1 or later" and starts no VM; the USB serial
  from the flash's unique ID; `layout::PICO`. Host tests in `rp2-logic`
  (13 more): the MPU register values (`mpu`), the ROM operand
  classification and version check (`romfloat`), the paint and the
  lockup classification (`stackpaint`, `safeboot`), the split map and the
  GC heap arithmetic (`boards`). `just check` checks `board-pico` in both
  profiles. New: `tools/build-rp2` / `just firmware BOARD [PROFILE]`
  builds any board's ELF and UF2 (`microraku-pico.uf2`,
  `microraku-pico-tethered.uf2`, family `0xe48bff56`) without a board.
* **Measured** (`llvm-size`, release, this checkout): firmware with the
  compiler 619,332 B (ESTIMATE was ≈ 596 KB; the step-4 cuts added
  ~11-13 KB on every lane since), tethered 349,372 B (ESTIMATE ≈ 355 KB),
  plus the 63,440 B prelude blob in its own region; static RAM 25,072 B
  (`.data` 15,744 of which 15,160 the RAM-placed loop, `.bss` 9,316;
  ESTIMATE 22,976 + ~1.9 KB), so the GC heap is 141,840 B full and
  154,144 B tethered (D3's table: 143,936 and 156,224 with the Pico 2's
  statics). The RAM-placed loop calls the same flash functions as the
  Pico 2's (`ram-func-allow.txt` serves both).
* **rp2040js boot smoke test** (offline: rp2040js's sources from the
  research checkout, run by node 26 through TypeScript 5.9.3 from the
  npm cache; the harness stays in the session scratchpad, not in the
  repository): the full and the tethered firmware boot from boot2 on the
  emulated B1 boot ROM, switch to PSP, enumerate USB and print the
  banner; the full firmware runs the standalone REPL (`fib`, a class,
  the depth-20 refusal); `:info` reports `heap-bytes` 141,840 and
  `heap-free-boot` 79,648 B (154,144 and 91,760 tethered), `rust-heap-used`
  ~12.9 KB; the handler stack peaked at ~1,000 of 4,096 B with USB
  traffic. The ROM shims are exercised on the emulated ROM's real code:
  `2.2250738585072014e-308 / 2e0` prints 0 (the ROM's subnormal flush,
  the documented divergence), `Inf - Inf` NaN and `(-3.7e0).Int` -3
  (compiler-builtins), `0.1e0 + 0.2e0` 0.30000000000000004. Two
  emulator gaps needed harness fixes, so this is not yet a tier-1 test:
  rp2040js has no `XIP_CTRL` (embassy-rp's flash routines wait on
  `STREAM_CTR`; the harness answers 0), and its USB model clears an OUT
  buffer's `AVAILABLE` at once, which embassy-usb reads as a zero-length
  packet in a loop that starves thread mode until the watchdog fires
  (patched to keep `AVAILABLE` until data arrives, as on silicon); its
  CDC host sends `SET_CONTROL_LINE_STATE` to the device, not the
  interface, so DTR was sent again by the harness; some 64-byte IN
  packets are lost in its USB model (whole chunks of the output
  missing). No MPU, lockup or watchdog reset is emulated there, so the
  guards, the paint classification and the deliberate overflow stay
  UNVERIFIED.
* Deviations: (1) a subnormal divisor also goes to compiler-builtins
  (the ROM would read it as zero; D4 said "non-zero"); (2) the paint is
  read at the start of `main` (on MSP, before the switch), not in
  `__pre_init`: nothing writes the stack bottoms between reset and
  `main`; (3) the likely overflow is a banner decision
  (`safeboot::likely_stack_overflow`), not a new `LastReset` value, so
  the Pico 2's and the QEMU boards' firmware is unchanged (the Pico 2's
  differs from step 4's in 5 bytes of `.text`, same size and layout);
  (4) `MPU_CTRL.HFNMIENA` stays off, so an overflow of the handler stack
  into its in-SRAM guard may reach the HardFault handler (recorded as a
  fault) instead of locking up; an overflow of the thread stack below
  SRAM still locks up (UNVERIFIED either way); (5) the `INFO` key
  `handler-stack-peak` is step 6's (the handler stack is painted only
  at its bottom).

**Step 6** (2026-12-03, image versioning, the board's identity, the
tethered profile's text, the new spec and hw files; no RP2040 was
connected: `t/hw/num-rom.raku` is written, tagged `chip rp2040`, and
UNVERIFIED):

* Landed as decided: `?abi <build id> <prelude CRC>` from
  `CompileOptions::abi` in program images (`microraku --board` runs and
  installs from the board's `HELLO`, `--compile -o` from the host's own
  build id and prelude blob CRC), never refused, named by a failed link
  and by the banner for an installed program compiled for other builtins
  or another prelude (`INFO` `installed-abi`); `?mmio <chip>` from
  `CompileOptions::chip` (the tethered host from `HELLO`, the board's own
  REPL, `--compile --chip NAME`), refused at load on another chip;
  `HELLO` appends `chip` and `repl` under protocol 1 (both directions
  tested); mismatch messages by direction; `Pin.new('LED')`,
  `Board::name()`, `Board::chip()` (`sim`/`qemu` and `rp2350` on the host
  and QEMU); the tethered profile's banner, console refusal, `:help`,
  `HELLO`/`INFO` `repl` and `--info` text; `t/repl/tethered-only.txt`
  (target `console`), `t/spec/num-edges.raku`, `t/spec/board-names.raku`,
  `t/hw/num-rom.raku`. Format 1.2 and protocol 1 unchanged.
* Deviations: (1) `?mmio` is written for an image that declares a
  `repr('MMIO')` class as well as one with `MMIOREAD`/`MMIOWRITE`: the
  declaration carries the register addresses. (2) `INFO` comes in two
  pages (`cmd::INFO` with payload `1`): page 0 was nearly full (512-byte
  frame), so the M6 keys (`repl`, `chip`, `max-depth`, `installed-abi`,
  `rust-heap-idle`, `handler-stack-peak`) are page 1; an M5 board answers
  page 0 again and the host keeps the first value of each key. (3) The
  board identity is `vm_core::BoardIdentity` (name, chip, a pin-name
  lookup), a `&'static` the port sets on each VM (`Vm::board`), not a HAL
  method: `?mmio` is checked in `Vm::load_image`, which has no HAL. Two
  natives, `__board` (name, chip) and `__board-pin`. (4) The link note is
  `LoadError::render_for(ours, who)`: the runtime and the host pass their
  own `?abi` halves, so the VM holds no copy. (5) The host's in-process
  runs (`microraku FILE`, `-e`) write no `?abi`: their images never
  outlive the process; `-e` with `--board` does. (6) The tethered banner
  keeps the bytecode and protocol versions: `microraku 0.1.0 on pico
  (tethered-only; bytecode 1.2, tether protocol 1)`. (7) Of the `board`
  transcripts only `run-none.txt` also runs on the tethered console:
  `run-blink.txt` types Raku after `:run`. `--repl-transcripts` picks the
  `console` transcripts when the board's `:info` says `repl:
  tethered-only`. (8) `tools/run-hw`'s `MICRORAKU_HW_PROFILE=tethered`
  is not done: that variable already selects run-hw's cargo profile, and
  run-hw's board selection is step 7's.
* Measured (QEMU, both lanes): every program image's `?abi` costs about
  2.0k instructions at load (A/B on `hello`: 28,325 without, 30,332 with;
  for small programs it is the first global they define, which grows the
  VM's globals table once); the `?mmio` scan of an image's globals reads
  flags first (with `ImageView::global`'s UTF-8 re-validation it cost
  vm-boot +59k instead of +35k); the boot heap's two natives and two subs
  cost each collection ~757 instructions; the run path's stack +48 B on
  v6m (the `Runtime` in `main`'s frame and the `Vm` in it grew). Budgets
  in `budgets.toml` with the reasons.

**Step 7, without a Pico 1** (2026-12-03, after merging step 5; only a
Pico 2 was on the runner, so everything that needs RP2040 silicon is
still open and UNVERIFIED):

* Landed as decided: `tools/run-hw` board selection (Tier 2, items 1-8):
  pools per board definition, `MICRORAKU_HW_BOARDS`, `MICRORAKU_BOARD`, a
  configured pool with no board attached is a `Bail out!` (exit 2) before
  anything is built, detection without tables by USB product string or,
  in BOOTSEL, by chip, the probe-rs chip from the board definition (the
  `[hw] chip` setting is gone), the build after the pool is chosen (the
  board definition's default size profile), a lock per physical board
  released before the next pool, `runners.local.toml` (gitignored, read
  over `runners.toml`; `runners.local.toml.example` committed). Several
  pools give one TAP stream, tests numbered on and prefixed `[pico2]`.
  The per-board tables `[hw.pico2]`/`[gc.pico2]` (the former `[hw]`/
  `[gc]`, values unchanged) and `[hw.pico]`/`[gc.pico]` (every key 0, not
  set: "not measured" until a Pico 1 is on the runner); run-hw prints
  `# metric hw.<board>.KEY`, `xtask budgets --hw-log` reads the
  sub-tables and says per key why one is not measured ("no pico board in
  LOG"). The exact `[ram]` table: statics and thread stack from the ELF
  (`xtask budgets` reads `microraku-<board>.elf`, run-hw its size
  report), GC heap free and Rust heap after boot from `--info` (run-hw's
  new test 2); recorded for the Pico 2 (22,680 / 51,040 / 262,592 /
  11,176 B) and the Pico's ELF figures (25,060 / 32,768 B); the Pico's
  `--info` figures stay 0. `[flash] microraku_pico_bytes` recorded from
  the main checkout. `t/hw/gc-40k.raku` (40 KB live, every board,
  `gc-free 68000`) with `gc.<board>.max_pause_40k_us` and
  `hw.<board>.gc_40k_stall_max_us`. `[hw.<board>]
  programs_stack_peak_bytes` (the 50-line programs, run on a board reset
  for them so the peak is theirs) and, where `--info` has it,
  `handler_stack_peak_bytes`.
* `handler-stack-peak` on the RP2040 (left open by steps 5 and 6): the
  firmware now paints the whole handler stack at boot (up to 256 bytes
  below `start`'s frame) and `INFO` reports its top less the lowest
  disturbed word. On rp2040js (an emulator, not evidence for silicon) the
  full firmware boots, runs the REPL and reports 1,000 B, the figure
  step 5 read from the emulator's memory.
* Deviations: (1) `MICRORAKU_HW_PORT` is accepted with `MICRORAKU_BOARD`
  or with a `MICRORAKU_HW_BOARDS` of one definition (the simulated-board
  runs have no board table). (2) BOOTSEL boards are recognised by their
  USB IDs in `/sys/bus/usb/devices` (2e8a:0003 RP2040, 2e8a:000f RP2350,
  what `picotool info` reports), not by parsing `picotool info`. (3) A
  board found without tables locks under its definition's name and also
  takes the M5 lock name `default`, so a run-hw of an older checkout
  waits for it. (4) The thread-stack key is `<board>_thread_stack_min`
  (more is better: on the Pico 2 it is what the statics leave), not
  `_bytes`. (5) The programs' peak is `programs_stack_peak_bytes`, since
  `repl_stack_peak_bytes` is the transcripts'. (6) run-hw runs a board's
  default size profile only; a tethered-profile run (step 6's deviation
  8) is still not done. (7) run-hw's plan was one short since the
  programs check was added (95 tests, plan 94); with the RAM check it is
  `8 + programs`, and the checks are renumbered (the REPL checks are 3-6).
* Still open for M6, all needing a Pico 1: `just test-hw` on it with the
  expected skips, the `[hw.pico]`/`[gc.pico]` and `[ram]` `--info`
  figures, the deliberate overflow and E1, D3's acceptance (and with it
  step 3's open points: `t/spec/deep-data.raku` on the Pico split, the
  REPL heap reserve), the Num micro-benchmarks, and the `chip rp2040`
  files D8 lists (`mmio-rp2040`, `edge-storm-rp2040`, the REPL and
  example variants), which are not written yet.

**The M6 review's fixes** (2026-12-03, three reviews of f15b7c9..98c3449:
embedded, core, process; still no Pico 1, so every RP2040 behaviour
below is UNVERIFIED on silicon):

* **Erratum RP2040-E14:** `xtask uf2` sends every 4 KiB sector an RP2040
  image touches whole (`0xFF` filler) but the last, so a drag-and-drop
  copy cannot be written wrongly (the Pico's firmware ends part-way into
  a sector below the prelude); a unit test checks no other sector is
  partial; `docs/board.md` says why.
* **Safe boot on the M0+:** `crash()` no longer reads `DHCSR`, which M0+
  software cannot read (`chip::debugger_attached()` is false on the
  RP2040: a crash always resets); a core-only reset (probe-rs,
  `SYSRESETREQ`), which keeps `REASON` and scratch 0, no longer counts as
  another watchdog crash: the watchdog counts only when `USBCTRL` is still
  held in reset before `embassy_rp::init`
  (`chip::reset_reached_the_peripherals`,
  `rp2_logic::safeboot::watchdog_fired`, a host test).
* **D1 corrected:** an exception taken from thread mode stacks its
  hardware frame on PSP (36 B with alignment); the stack-check margin
  covers it (the D1 text and `chip/rp2040.rs` said frames never land on
  the thread stack).
* **D4 tightened:** the ROM shims also send subnormal *operands* to
  compiler-builtins (`romfloat::zero_or_normal`): `1e-310 * 1e10` is
  ~1e-300 as on the host; only subnormal results flush.
  `t/hw/num-rom.raku` checks both.
* **The stack paint** reads the handler stack's lowest 1 KiB (was 256 B;
  embassy-executor's poll frame is 784 B).
* **Compile-time code** builds a chip-neutral image (`chip: None`), so a
  `constant` that declares an MMIO class compiles for an RP2040. The core
  review's finding that `Board::chip()` in a constant gives the host's
  chip in an RP2040 image was rejected: such a constant is not folded (it
  calls a module sub), it runs where the image runs, so it gives that
  board's chip (a CLI test). `--chip` takes only the chips `rp2_logic`
  knows and only with `--compile`; the host's refusal says it simulates
  the RP2350.
* **`INFO` in pages, filled in order** (`proto::encode_info_page`): page 0
  silently dropped M5 keys (`repl-heap-peak`, `repl-stack-peak`) once
  step 3 added `heap-free-boot`, and a safe-boot board name of 113 B
  overflows any fixed split; now no pair is dropped, the host asks for
  pages until one is empty or brings no new key (an M5 board answers page
  0 to every page), protocol 1 unchanged. Tether check 1 asserts the keys.
* **The formatter's frame:** `vm_core::fmt` keeps its leaf cases out of
  the recursive frame: 216 B per nesting level on ARMv6-M (was 368), so
  D3.4's 64 levels fit the Pico's 32 KiB thread stack and
  `t/spec/deep-data.raku` passes on the Pico split (step 3's open point
  (1), settled without a 40 KiB stack or a shorter test). Step 3's (2),
  the REPL heap reserve, stays as step 3 left it (one program per
  transcript).
* **`t/spec/natives.raku`** (a 16,648 B image, over the Pico's 16 KiB
  RAM-image limit) became `natives.raku` and `natives-stores.raku`: the
  limit and the Rust-heap contract stay as decided.
* **Tier 1 runs what a Pico runs:** the v6m tether's check 4 runs every
  t/qemu, t/spec and examples program by default (so the two programs
  above would have failed tier 1), `stack-peak-v6m` is their worst
  (24,992 with 36 B for the interrupt frame on PSP), and the v6m boot
  figures are budgets (`heap-free-boot-v6m_min` 79,264,
  `rust-heap-idle-v6m` 11,913; `RUST_HEAP_IDLE` raised to 11,913 and
  checked by tether check 1). The QEMU M33 firmware no longer reports a
  `handler-stack-peak` (the split test compared two extern statics'
  addresses, which the compiler folded to "different").
* **Tier 2 (`tools/run-hw`):** the skips by requirement tag of a default
  run must be exactly `t/hw/expected-skips.txt` (the Pico: D8's 18
  files); programs that need arguments are left out, not skipped;
  transcript skips are listed with their reasons; a deliberate overflow
  (check 9: a `test-commands` build of `ports/rp2`, flashed for that one
  check, then the run's firmware back; on a Pico it must come back as "a
  stack overflow (likely)" no sooner than 6 s, the watchdog's 8 s with
  E1's doubled LOAD); `t/diff/nums.raku` is in the board set
  (`spec-list.txt`); `t/hw/num-bench.raku` records the Num
  micro-benchmarks (`num_*_us`); locks name the physical board
  (definition and USB serial) with tables or without, a worktree reads
  the main checkout's `runners.local.toml`, only an unconfigured Pico 2
  also takes M5's `default` lock; every pool's board is looked for before
  the first build; a tethered-only firmware runs (the `console`
  transcripts, the compiler's checks skipped, `ram.<board>_tethered_*`;
  `MICRORAKU_HW_SIZE_PROFILE`, a new name, since `MICRORAKU_HW_PROFILE`
  is the cargo profile); `tools/test-run-hw` tests the selection with
  fake device directories and `MICRORAKU_HW_DRY_RUN`.
* **D8's `chip rp2040` files** are written (UNVERIFIED):
  `t/hw/mmio-rp2040.raku`, `t/hw/edge-storm-rp2040.raku`,
  `t/repl/mmio-rp2040.txt`, `examples/mmio-blink-rp2040.raku`; and
  `t/hw/latency-gc-40k.raku` (`gc-free 74000`), the latency under GC with
  the 40 KB live set every board holds. `[hw.pico]`/`[gc.pico]` lose the
  keys a Pico can never measure.
* **`xtask budgets`** builds the rp2 firmwares itself (Pico 2, Pico in
  both profiles), so their flash and `[ram]` figures are never a stale
  ELF's.
* **Budgets:** `[hw.pico2]` `edge_gc_latency_median_us`'s raise is
  re-explained (the figure is bimodal on the M5 firmware too) and the
  milestone row names it; the `tether::board_oom` test no longer fails
  under load (a repetition may raise one high-water mark of the
  simulated link's buffers; a leak grows the heap on every one).

**Step 7 on an RP2040: the deliberate overflow** (2026-12-04, the first
RP2040 run, the user's Nano RP2040 Connect, `nano-rp2040`; amends D1's
"What an overflow does on the M0+" and D8's tier-2 overflow check):

* **Found:** run-hw's overflow check (a `test-commands` firmware:
  frames of `push` 20 B, `sub sp` 1,036 B, then `__aeabi_memclr`) came
  back after 1,049 ms as "nano-rp2040 (restarted after a fault)": the
  HardFault handler ran and recorded `Cause::Fault`. There was no lockup
  and no 8 s watchdog: D1's premise, that a fault while stacking the
  HardFault entry at a PSP inside the guard locks the M0+ up, does not
  hold on this core. The probable reason (unconfirmed: no debugger was
  attached) is ARMv6-M's own rule: the core locks up only for a fault
  taken while its execution priority is already -1 or -2, inside
  HardFault or NMI. A fault while stacking an exception entry from
  thread mode (priority above 0) is taken as HardFault, with the stacked
  frame invalid; so the guard most likely did block the entry's stores,
  and D1 over-read the lockup rule. (The other reading, that the entry's
  stores got through below SRAM, with `MPU_CTRL.HFNMIENA` off, step 5's
  deviation 4, is less likely: that bit only matters while HardFault or
  NMI runs, not while a thread-mode fault is being stacked.)
* **Decided:** the overflow is recorded at fault time, as on the ESP
  boards. The RP2040's `HardFault` entry (`chip/rp2040.rs`) passes
  `EXC_RETURN`, MSP and PSP to the handler before it moves SP to a fresh
  MSP; `rp2_logic::safeboot::fault_cause` (a host test) records
  `Cause::Overflow` when the interrupted stack's pointer (PSP from thread
  mode, else MSP) is below that stack's bottom plus 36 B (the entry's
  frame with alignment, also the largest `push`), else `Cause::Fault`.
  Safe boot then says "restarted after a stack overflow" (not "likely"),
  and the reset is the watchdog's forced one, so M6's "a deliberate stack
  overflow on the Pico 1 ends in a watchdog reset that safe boot reports"
  holds. The stack paint and "restarted after a stack overflow (likely)"
  stay as the fallback for an overflow that does lock the core up.
  `tools/run-hw`'s check expects "restarted after a stack overflow" on
  every RP2040 board, with no minimum time (it was 6 s). The Pico 2
  (`MSPLIM`, a recorded fault) and the tier-1 v6m lane (`PSPLIM` on the
  M33, check 20: "restarted after a fault") are unchanged: neither runs
  the M0+'s entry.
* **Consequence:** the overflow check no longer measures the watchdog's
  period, so E1's doubled `LOAD` stays UNVERIFIED on silicon until a
  check lets the watchdog time out (a `test-commands` request that stops
  feeding it: later work). `docs/board.md` (the RP2040's "Stacks" row,
  the "(likely)" banner), `docs/testing.md` (the deliberate overflow on
  a Pico 1) and D1 and D8 above (marked inline) were corrected to match.
  The new handler is built and host-tested only; a run-hw on the Nano is
  still to confirm it. Test request `HANG` added since (`--test-hang`,
  run-hw's test 11: the watchdog's reset timed against its 8 s period on
  every board); E1 stays UNVERIFIED until it has run on an RP2040.
  (Both since confirmed on the Nano: "First RP2040 silicon" below.)

**The Nano RP2040 Connect's first runs: pin edges and the idle share**
(2026-12-04, two run-hw runs on `nano-rp2040`):

* **Pin edges.** `t/hw/edges.raku`'s "alternating rising and falling, in
  order" failed in both runs with the same shape, `...rf` then `fr`
  (`rfrfrfrfrfrfrfrffrfrf...`), and the second run's flood counted 9
  dropped falling edges for 8: one falling edge too many, on a rise.
  Two causes, both fixed:
  * **The decoder.** `rp2_logic::pins::edges_since` and `decode_edges`
    ordered a rise and a fall latched together by the level now alone
    (high: fall, rise). From a reported low with the pad high now that is
    a fall from a level the pin never left: the `ff`. And from a reported
    high, a latched fall with the pad high again lost the rise back,
    leaving the program low. Now `edges_since` counts the shortest run
    that alternates from the level last reported, holds every latched
    kind and ends at the level now (0-3 edges: from low, both latched
    and high now is rise, fall, rise), and `decode_edges` emits it in
    that order; a host test checks all 16 cases. The Pico 2 runs the
    same code: its usual cases (one edge, or a pulse back to the same
    level) decode as before.
  * **The pad.** embassy-rp's `Flex::new` writes the whole pad register
    with only `IE` set, which turns the input's Schmitt trigger off (on
    at reset) on both chips. A pull moves the floating test pin slowly
    through the threshold, and without hysteresis the input can toggle
    more than once there: the likely source of the latched fall on a
    rise. `ports/rp2/src/pins.rs` turns `SCHMITT` back on at a pin's
    first claim (as the chip resets it; a later `Pin.new` leaves it
    alone, as it leaves the drive and slew). UNVERIFIED until run-hw
    runs `t/hw/edges.raku` on the Nano again. (It has since passed in
    three runs: "First RP2040 silicon" below.)
* **`t/hw/gc-idle-40k.raku`'s 90% idle share** failed on the Nano (1% of
  the collections at idle; 1 of 67 on the host at its heap size): with
  about 78 KB free after boot and 40 KB live, nearly every collection is
  an allocation's. ADR 0015's step-2 table records the Pico 1's idle
  share and sets no target for it, so the program asserts the 90% only
  off the RP2040: on `Board::chip() eq 'rp2040'` test 2 passes with
  "recorded, not targeted on the RP2040 (ADR 0015)" and its count, and
  the `gc.idle_share_40k_pct_min` metric is printed as before.

**First RP2040 silicon: the Arduino Nano RP2040 Connect** (2026-12-04;
`just test-hw` through `tools/run-hw`'s picotool runner on the user's
Arduino Nano RP2040 Connect, board `nano-rp2040`: RP2040 rev B2, 16 MB
of flash, the USB serial its flash's unique ID; the full firmware of the
tree as it stands with this note; logs of the runs were kept outside the
repository):

* **The board stands in for the Pico 1** (the user's decision): no Pico 1
  is on this bench, and the Nano is the user's RP2040 board, so M6's
  RP2040 criteria are read on it, an amendment of the criteria's board
  as ADR 0018 made the Arduino Nano ESP32 the S3's gating board. What it
  shares with a Pico 1: the chip, the firmware but for the board
  definition's pins, USB strings and `:bootsel` text
  (`rp2_logic::boards::NANO_RP2040`), the Pico's RAM split, `max_depth`
  20, the W25Q080 boot2, the 2 MiB flash plan (the rest of its 16 MB is
  left alone) and therefore the same `# requires:` tags and expected
  skips. What it does not: the Pico's own definition (`pico`: `LED` and
  `TEST0`/`TEST1` on GPIO 25, 2 and 3, a 2 MiB flash part) has still run
  on no board, and the Nano has no BOOTSEL button (`docs/board.md`).
* **Backup first**: `picotool save -a` of the whole flash as Arduino
  shipped it, in `target/hw-backup/nano-rp2040-factory-<SERIAL>.bin`
  (git-ignored).
* **The first run: 113 of 118.** The five failures and their fixes, each
  re-run since:
  * `t/spec/board-names.raku` asserted a Pico's pins (`LED` GPIO 25,
    `GP29` unnamed). It now reads each board's facts from tables keyed
    by `Board::name()` (the Nano's `LED` is GPIO 6, its `GP` pins end at
    `GP29`, its `TEST0`/`TEST1` are GPIO 25 and 15) and is tagged `led`.
  * `examples/mmio-blink-rp2040.raku` toggled GPIO 25. It now takes the
    board's `LED` and its `Pin.number`; since the host simulates only an
    RP2350's registers, run-hw compares a board's output with
    `examples/mmio-blink-rp2040.out` instead of the host's.
  * `t/hw/edges.raku` ("alternating rising and falling, in order"), in
    this run and the one before: the edge decoder's order and the pad's
    Schmitt trigger ("The Nano RP2040 Connect's first runs" above).
  * `t/hw/gc-idle-40k.raku`: its live set was not 40 KB. `@live[9_999]
    = 0` on an empty Array doubles the capacity to 16,384 slots (64 KiB),
    which with the ticks' arrays ran out of memory with 77,824 B free;
    `(0 xx 625).Array` then index 9,999 makes exactly 10,000 slots
    (40,032 B). Once it ran, its 90% idle share failed (1%), and it is
    now skipped on the RP2040 as "recorded, not targeted" (above).
  * The deliberate overflow came back as "restarted after a fault"
    after 1,049 ms, not as D1's lockup and watchdog reset: the HardFault
    handler now classifies it ("Step 7 on an RP2040: the deliberate
    overflow" above).
  And run-hw's BOOTSEL handling: the RP2040's boot ROM reports a USB
  serial of its own (12 hex digits), not the flash unique ID that
  `picotool --ser` matches and that the firmware's console reports. So
  run-hw passes `--ser` only for a 16-digit flash ID, waits for its own
  board's BOOTSEL by that ID, and after flashing adopts the serial of the
  one console of the definition.
* **Final: three runs, 119 of 119 each**, with exactly the board's 20
  expected skips by tag (D8's 18 and ADR 0015 step 2's `t/qemu/gc-idle.raku`
  and `t/hw/gc-idle.raku`, the Pico's list), under the board's own lock
  (named by the definition and its USB serial). This machine has no
  `runners.local.toml`, so the board was found without a table.
  `t/hw/edges.raku` passed in all three, which confirms the decoder and
  pad fixes above on silicon.
* **The overflow and the watchdog on silicon.** The deliberate overflow
  (run-hw's test 10) came back as "restarted after a stack overflow"
  548-1,050 ms after the request in every run: the new HardFault
  classification works on silicon (the step 7 note's "still to confirm").
  The new deliberate hang (test 11, `--test-hang`: the main loop stops
  feeding the watchdog): the console left USB 8,070-8,073 ms after the
  request, and the board answered again at 8,585-8,595 ms, reporting
  "restarted after a hang: watchdog". So RP2040-E1's doubled `LOAD` gives
  the intended 8 s period, measured on silicon for the first time (E1 is
  no longer UNVERIFIED).
* **After boot**: 77,824 B of the 141,120 B GC heap free (the v6m QEMU
  lane's `heap-free-boot-v6m_min` is 77,472), the Rust heap 12,232 B in
  use idle, `repl: standalone`, `chip: rp2040`, handler stack peak 1,020
  of 4,096 B after a whole run. Budgets (`budgets.toml`): `[ram]`'s
  `nano_rp2040_gc_free_after_boot_min` and `nano_rp2040_rust_heap_idle_bytes`
  exact, and `[gc.nano-rp2040]` and `[hw.nano-rp2040]` from the three
  runs (worst + 25%, as the Pico 2's). Measured: the GC pause with 40 KB
  live 3,049-3,092 us; the edge latency idle median 1,335-1,338 us,
  while under the 40 KB GC load the median is 15,085-15,222 us with the
  CPU idle only 1.9-2.2% (mostly a queue, not the event path; not
  profiled); Num through the boot ROM add 22.69, mul 22.98-22.99, div
  23.48-23.49 us per loop iteration; the REPL's deepest compile 26,560
  B of the 32 KiB thread stack, the 50-line programs' 20,528 B.
* **M6's criteria for the RP2040, on the Nano** (`docs/milestones.md`'s
  M6 row, its RP2040 parts):
  * `just test-hw` passes on the RP2040 board, chosen by its USB serial
    and run under its own lock, with exactly the expected skips:
    **holds** (three runs; 20 skips: D8's 18 and ADR 0015's two, as
    above). It was found without `runners.local.toml`, which this
    machine does not have.
  * A deliberate stack overflow ends in a reset that safe boot reports:
    **holds**, as amended by step 7 (the HardFault handler records it,
    "restarted after a stack overflow", and the reset is the watchdog's
    forced one); the watchdog's own timeout, with E1, holds too (the
    hang check).
  * Flash, RAM and GC-pause budgets recorded: **holds for the Nano's
    tables** (`[flash] microraku_nano_rp2040_bytes`, the five
    `nano_rp2040_*` `[ram]` keys, `[gc.nano-rp2040]`, `[hw.nano-rp2040]`
    with the Num micro-benchmarks, `programs_stack_peak_bytes` and
    `handler_stack_peak_bytes`). `[hw.pico]`, `[gc.pico]` and the
    `pico_*` `--info` keys stay 0: no Pico 1 has run.
  * `examples/blink.raku` installs and autoruns after a reset: it
    installs (run-hw's test 6; the board had nothing installed, so it is
    uninstalled again), and an installed program that blinks `LED`
    (the packages test's `autorun.raku`, through `MicroRaku::Blinky`)
    autoruns after a reset: 36-37 of its 40 blink lines on the console,
    which run-hw opens about 1 s into the test. `examples/blink.raku` itself
    autorunning after a reset is not a check of its own, as on the S3
    boards.
  * D3's acceptance: **holds**: 77,824 B (≥ 48 KB) free after boot, and
    the Rust heap meets the contract from the boot figures (65,536 −
    12,232 idle − 16,384 `max_ram_image` = 36,920 B ≥ the 32 KiB
    `rust_heap_limit`; 53,304 B ≥ the 40 KiB `repl_heap_reserve`); every board transcript of `t/repl`
    on its console, the d20 variants and `programs-*.txt` included
    (run-hw's tests 3 and 4); 40 KB live (`t/hw/gc-40k.raku`, also
    `gc-idle-40k.raku` and `latency-gc-40k.raku`); the overflow check.
    So the RP2040's default size profile stays `full`, the standalone
    REPL. The tethered profile has not run on the Nano (its expected
    skips are written, not exercised).
  * Num is f64, and `t/spec/num.raku`, `math-exact.raku`,
    `coercions.raku`, `int64.raku`, `num-edges.raku`, `t/diff/nums.raku`
    and `t/hw/num-rom.raku` pass, the micro-benchmarks recorded in
    `[hw.nano-rp2040]`: **holds**. The boot ROM's version was not read;
    it is v2 or later, since a v1 ROM starts no VM.
  * `?abi`, `?mmio` and `HELLO`'s chip and REPL kind: **hold** (the
    tether's runs and installs, `chip: rp2040`, `repl: standalone`; the
    `chip rp2040` MMIO files `t/hw/mmio-rp2040.raku`,
    `t/repl/mmio-rp2040.txt` and `examples/mmio-blink-rp2040.raku`
    pass, and `t/hw/edge-storm-rp2040.raku` ends its 0.5 s react after
    554-561 ms). The bytecode format is 1.3 since M7 (ADR 0016), the
    tether protocol still 1.
  * Not checked by these runs (they were listed open in M6's status):
    the PSM-reset test of safe boot, the stack paint surviving a
    watchdog reset (the paint's "(likely)" path, which the HardFault
    classification now pre-empts for the deliberate overflow), a UF2
    copied onto the BOOTSEL drive (run-hw loads the ELF with picotool),
    and the boot ROM version. The BOOTSEL serial is **not** the flash
    unique ID (above); `docs/board.md`'s USB row says what `--ser`
    matches.

## Rejected

* Two workspaces or a crate per board (D1): duplicated board code.
* embassy-rp's `rom-v2-intrinsics` and `intrinsics` (D4): the ROM's
  conversions round towards −∞ and its NaN handling is not IEEE.
* `num32` as the RP2040 default (D4): 1–4% faster for broken Rakudo
  compatibility, coarser time and split images, and no f32 VM exists.
* A live GC/Rust boundary (D3): measured to have nothing to give back.
* A non-recursive parser for M6 (D3): large, and not needed under the
  stack check.
* Today's split on the RP2040, or `max_depth` 16 with a 128 KiB Rust heap
  (D3): 6.1 KB and 22.2 KB free for programs.
* `max_depth` 32 on the Pico with the stack check as the real limit
  (D3): a limit that moves with code generation and loses ADR 0012's
  message; or 16: refuses the 50-line programs.
* Comparing the full and tethered profiles program by program as the
  acceptance bar (D3): it separates almost nothing.
* A chip field in the image header, a format 1.3 or a tether protocol 2
  (D7): metadata globals and appended fields give the same messages
  without making older firmwares refuse newer images.
* `image_flags` in `HELLO` (D7): there is no f32 VM to report.
* Board definitions in TOML (D6): a parser as a new build dependency for
  data only Rust and `xtask` read.
* embassy-rp's 32-byte stack guard (D1): any larger frame jumps it.
* A guard at the bottom of the stack region instead of below SRAM (D1):
  costs 8 KiB of RAM for the same lockup.
* A subnormal check around every ROM call (D4); a soft-float build for
  B0 silicon (D4).
* Stopping autorun on an `?abi` mismatch (D7): linking already refuses
  what cannot run, and a program that links usually works.

## Later work

* M8 Distribution: per-chip firmware plus a board blob, and the release
  matrix (D6).
* b′: the GC/Rust boundary chosen per VM (~+23 KB for tethered runs).
* Builtin classes and method tables in flash (50,352 B of GC heap at
  boot are the VM's own classes, memory report 1.3): the largest lever
  left, a large change.
* The Pico 2: the PSP/MSP split with `PSPLIM`, and rebalancing its
  Rust heap after the cuts.
* `fmath::sqrt` through the ROM's `_dsqrt` and precomputed `ddmath`
  series (D4), unless M6's measurements pull them in; port-local SIO
  divider shims for 32-bit division if measured worthwhile (the VM's
  Int arithmetic is 64-bit, which the divider does not help).
* A real f32 VM behind `num32`, only for a board that needs it, with a
  `HELLO` field for it.
* `hal-fake` with a selectable chip (both `rp2-logic` tables), so RP2040
  MMIO programs run on the host.
* rp2040js as a tier-1 boot smoke test once it emulates flash writes.
* The Pico W / Pico 2 W (CYW43 LED and Wi-Fi), the RP2350B (`rp235xb`,
  48 GPIOs), the RP2040 at 133 or 200 MHz, the second core.
* The RP2350's RISC-V cores: not under embassy-rp (brief Q1 gaps); the
  ESP32-C3/C6 (M7) stays the RISC-V port.
* Dropping the RAM-placed loop on the RP2040 if RAM is short (15.4 KB
  on v6m; the XIP cache is 16 KB).
* Tests across two boards (MicroPython's `run-multitests.py` as a
  template).

## Consequences

* One port serves two chips; a fix to board code lands once. The Pico 2
  keeps its split, behaviour and budgets (renamed keys, and those the
  cuts re-base); its stack floor reads a linker symbol instead of the
  `MSPLIM` value, which is the same address.
* The RP2040 gets the standalone REPL, at the price of ≈ 12 KB of GC
  heap and ≈ 240 KB of flash against tethered-only (ESTIMATE ≈ 82 vs
  ≈ 94 KB free after the cuts), and a `max_depth` of 20 instead of 32. If
  the Pico 1 says otherwise, the `tethered` profile is already built,
  tested and self-describing.
* The boot-RAM cuts give the Pico 32 KiB more GC heap; the Pico 2 keeps
  the freed Rust heap as headroom.
* An overflow on the RP2040 is a lockup and an 8 s watchdog reset, not a
  recorded fault; safe boot reports it as "likely" from the stack paint.
* Programs written against raw register addresses are chip-specific;
  `Board::chip()`, `?mmio` and requirement tags make that explicit.
* `just check` costs ~1 s more, `just test-qemu` gains a v6m lane, and
  `just test-hw` runs once per board definition configured.
* The image format stays 1.2 and the tether protocol 1: M5 firmwares
  load M6 images and talk to an M6 host (without the new fields);
  nothing forces a reflash.

## Open questions

None block M6. What only a Pico 1 can settle is listed as UNVERIFIED
above and decided by the D3 acceptance and the D8 measurements.

## Review

Three critics (hardware, process, language) reviewed the proposed
version on 2026-12-03. What changed:

* **ROM conversions (critical, both hardware and language):** embassy-rp's
  `rom-v2-intrinsics` maps `f64 as i64` to a ROM routine that rounds
  towards −∞, so negative truncation would have been wrong on a Pico 1;
  D4 now uses port-local add/sub/mul/div shims with IEEE fallbacks,
  leaves conversions to compiler-builtins, caches the ROM pointers, and
  adds `num-edges.raku` and `num-rom.raku`.
* **Overflow on the M0+ is a lockup** (stacking for HardFault faults):
  D1 says so, classifies it from a stack paint on the watchdog boot,
  and adds a deliberate-overflow check to tiers 1 and 2 and to the exit
  criteria. RP2040-E1 (watchdog ×2) is in the safe-boot row.
* **Stacks:** thread mode on PSP at the bottom of SRAM and handlers on
  MSP in SRAM5, so interrupt nesting leaves the compile stack's margin;
  the cortex-m-rt version is 0.7.7 and the layout uses its
  `_stack_start`/`_stack_end` (open question 1 closed).
* **Rust-heap contract:** idle + `max_ram_image` + 32 KiB must fit; the
  Pico takes 16 KiB RAM images, and `max_ram_image`, `repl_budget`,
  `install_headroom` and `rust_heap_limit` join the board definition.
  The estimates were re-derived (≈ 82 KB full, ≈ 94 KB tethered).
* **Depth:** a per-board `max_depth` 20 with a 32 KiB thread stack
  replaces "32 with the stack check deciding"; d20 transcript variants
  and a separate 2 KiB-input transcript replace skipping `limits.txt` and
  `nesting.txt` (open question 3 closed); `EVAL_STACK` stays 16 KiB until
  measured; the VM's 64-level recursions poll the stack floor.
* **Acceptance:** a fixed floor (≥ 48 KB GC free, committed programs, a
  40 KB-live program, the overflow check) instead of comparing profiles
  (open question 2 closed); the RAM split is per (board, profile).
* **Image versioning:** no format 1.3 and no protocol 2. `?abi` (build id
  and prelude CRC) and `?mmio` are metadata globals as in ADR 0013, the
  `HELLO` fields are appended under protocol 1, `image_flags` is dropped
  (no f32 VM exists), and messages say which side is older.
* **boot2** is a Cargo feature checked by `build.rs`, not data read by
  it; `portable-atomic`'s `critical-section` feature is needed for
  `static_cell` on v6-M.
* **Testing:** the complete list of chip- and heap-dependent files with
  an expected skip set of 18 on a Pico 1; `# requires:` with chip names
  that are register maps (host and QEMU are `rp2350`); multi-board
  `run-hw` specified (pools per board definition, absent boards bail
  out unless excluded, detection, probe chip, build order, locks,
  `runners.local.toml`); per-lane tier-1 expectations; exact `[ram]`
  budgets; flat `t/hw` names; `[qemu]` key style; the tethered profile in
  `just check`.
* **Milestones and docs:** the M6 exit criteria name the acceptance, the
  skips, the Num files and the re-based Pico 2 keys; M8 Distribution is
  listed (not designed); PROFILE.md's Num and on-board compiler rows are
  updated; the docs to change at implementation are listed.
* **Numbers corrected:** 2,184 KiB (not 2,176), tethered flash ≈ 355 KB
  (not 330), the validated stack 25,184 B (not 24 KiB), the 47,129 B
  idle Rust heap is a QEMU figure, the deepest Pico 2 compile is
  34,565 B (ADR 0012), the D4 table compares like for like.
* **The proposed version's open questions 4-6** are decided: subnormal
  flush-to-zero is a documented RP2040 divergence (D4.3), ROM v1 (B0)
  is refused with a message (D4.3), and an `?abi` mismatch does not stop
  autorun (D7, Rejected).

Rejected or changed from the critics' suggestions:

* Extending `# targets:` for device requirements (process 2): kept
  `# targets:` for REPL kinds and added one `# requires:` for device
  properties, used by programs and transcripts alike, since the two are
  separate axes; the critic's goal (one mechanism per axis, no clash
  with chip names) is met.
* Using `_stack_end` as the RP2040's floor (hardware m3): with the
  PSP/MSP split `_stack_end` belongs to the handler stack, so the thread
  stack has its own symbol.
* A canary in the lowest 32 B (hardware M1): widened to a 1 KiB paint
  and labelled "likely", since a frame can jump 32 B and fault before
  writing.
* A `MICRORAKU_HW_PROFILE` comparison of the two profiles (process 6):
  the variable is kept so the tethered profile runs on hardware, but the
  acceptance is the fixed floor, not a comparison.
