# ADR 0022: nRF port: the BBC micro:bit v2

Status: Accepted (2026-12-04) after review ("Review" at the end). Plans
milestone M13 "micro:bit" (`docs/milestones.md`), after M12, because the
board needs ADR 0021's D1, D4 and D6 (D5 below). M13 has two stages, as
M9 has:

- **M13a "built and emulated":** `just check`, tier 0 and the tier-1
  ARMv7E-M lane;
- **M13b "on silicon":** tier 2 on the user's micro:bit v2.

It is the ADR AGENTS.md requires for a new port, a new target
(`thumbv7em-none-eabihf`) and new dependency crates (`embassy-nrf`,
`nrf-pac`). When implemented it amends:

- AGENTS.md: the crate table and the targets `just check` builds;
- `rust-toolchain.toml`: one more target;
- `port_common::board`: a matrix LED and extra pin names;
- ADR 0010 and ADR 0018 D5: `--board auto`, the line speed and resets
  for a DAPLink board;
- ADR 0019: a ninth board in the releases;
- docs/board.md and docs/testing.md.

## Context

ADR 0021 defines size class M (128-255 KB of RAM, 512 KB-1 MB of flash).
The user has a **BBC micro:bit v2**, which makes class M testable on
silicon. It is also the board MicroPython is best known for in
education.

The board, checked by the review against the nRF52833 product
specification v1.3, the micro:bit v2 schematic and pin map
(tech.microbit.org), CODAL's `MicroBitIO.h`, DAPLink's sources and
embassy-nrf 0.11.0's sources:

| Part | micro:bit v2 |
| --- | --- |
| Chip | nRF52833: Cortex-M4F at 64 MHz, single-precision FPU, MPU (8 regions) |
| Memory | 512 KB internal flash (128 pages of 4 KB, NVMC), 128 KB RAM |
| Clocks | a 32 MHz crystal; **no 32.768 kHz crystal** (XL1 is the speaker, XL2 is edge pin 14) |
| USB | none on the nRF52833. An interface MCU runs DAPLink: CMSIS-DAP, a `MICROBIT` drive that takes `.hex` files, and a CDC serial port bridged to the nRF52833's UART (TX P0.06, RX P1.08). The interface MCU varies: a KL27Z (board ID 9904, v2.0), an nRF52833 (9905, v2.2) or an nRF52820 (9906, v2.2) |
| LED | a 5×5 matrix: rows P0.21, P0.22, P0.15, P0.24, P0.19 (driven high); columns P0.28, P0.11, P0.31, P1.05, P0.30 (driven low) |
| Inputs | buttons A (P0.14) and B (P0.23), active low with external pull-ups; the touch logo (P1.04) |
| Other | speaker (P0.00); microphone (P0.05, its power and LED P0.20); internal I2C (P0.08/P0.16), shared by the motion sensor and the interface MCU (0x70-0x72), with a combined interrupt on P0.25 |
| Edge connector | rings 0, 1, 2 = P0.02, P0.03, P0.04; 19 named pins `pin0`-`pin16`, `pin19`, `pin20` (17 and 18 are 3V and GND) |

**What fits today.** The tethered Pico 2 firmware (446,596 B) fits in
512 KB of flash, but RAM does not:

- the Rust-heap contract alone needs ≈ 61 KB (ADR 0021, Context);
- statics take ~26 KB, the stacks ~25 KiB, and boot builds a ~60 KB GC
  heap.

So the port is planned after ADR 0021's D1 (the boot heap in flash), D4
(flash cuts) and D6 (per-board Rust-heap limits).

## Decisions in one table

| | Decision |
| --- | --- |
| D1 | A third firmware port, `ports/nrf`, shaped like `ports/rp2`: `embassy-nrf` 0.11 for the drivers, `nrf-logic` for host-tested decisions, the shared board runtime |
| D2 | Target `thumbv7em-none-eabihf`; the core crates build for it in `just check` |
| D3 | The console and the tether run over UARTE0 through DAPLink's CDC port, at a line speed the host sets; flashing by probe-rs; resets by a serial break |
| D4 | A fixed flash plan: 110 firmware pages, 2 header pages, two 32 KiB program slots |
| D5 | The RAM plan: the interpreter loop in flash with the instruction cache on, ADR 0021's boot heap in flash and Rust-heap limits |
| D6 | The board definition: GPIO numbers, MicroPython's edge-connector names, `LED` as the matrix's centre pixel, `TEST0`/`TEST1` on rings 0 and 1, left unconnected |
| D7 | HAL: clocks from the crystal, the port's own GPIOTE interrupt for edges, TIMER1 stamps, RTC1 time, the watchdog, reset reasons and the crash record in retained registers, the MPU stack guard |
| D8 | Tests: tier 0 for `nrf-logic`, tier 1 on QEMU's `mps2-an386` (Cortex-M4) with the micro:bit's split, tier 2 on the user's micro:bit v2 |
| D9 | Tethered-only; the on-board compiler (standalone REPL) is not planned |

## D1. The port

- **Crates.**
  - `ports/nrf` (`microraku-nrf`), a separate workspace like
    `ports/rp2`, with one board feature, `board-microbit-v2`. More nRF52
    boards (the nRF52840's Feather and XIAO) are later work.
  - `ports/nrf/logic` (`nrf-logic`, `no_std`, host-tested). It holds:
    - the chip table (RAM, flash, MMIO allow-list, reset reasons);
    - the board definition;
    - the HAL pin semantics with refused pins;
    - the flash plan and the clock choice.
- **Dependencies (new):**
  - `embassy-nrf` 0.11.0, features `nrf52833`, `time-driver-rtc1` and
    `nfc-pins-as-gpio`. Not `gpiote`: that feature defines the GPIOTE
    interrupt handler itself (`gpiote.rs` 152), and the port owns it
    (D7), as `ports/rp2` owns the GPIO interrupt (`pins.rs` 13).
  - With it, `embassy-executor` 0.10.0, `embassy-time` 0.5.1 and
    `embassy-sync` 0.8.0: the versions the rp2 port already uses, and
    the ones embassy-nrf 0.11.0 requires.
  - `nrf-pac` 0.4 (already embassy-nrf's dependency) for the registers
    embassy-nrf does not wrap: partial erase, the instruction cache and
    the retained registers.
  - `cortex-m`, `cortex-m-rt` and `critical-section`, as today.
- **Shared code:** `port-common` and `board-runtime`, changed only by
  D6's board-model additions and ADR 0021's Rust-heap fields. Like
  `ports/rp2`, the port supplies the platform: transport, flash, pins,
  clock, watchdog, crash record and safe-boot inputs.

## D2. Target

- `thumbv7em-none-eabihf` joins `rust-toolchain.toml`'s targets.
- `just check` builds for it:
  - the core crates;
  - `port-common` and `board-runtime` (without `standalone-repl`);
  - `ports/nrf` for its board, linked, with D4's size check.
- It is Thumb-2 like the M33's target, so no core-crate change is
  expected. AGENTS.md rules out any target `cfg` in the core crates
  anyway.

## D3. Console, tether, flashing and reset

- **Transport.** The console and the tether protocol run over UARTE0
  (P0.06/P1.08) through DAPLink's CDC port.
  - **Line speed.** DAPLink starts at 115,200 baud. The nRF's UARTE
    has a fixed table of rates up to 1 Mbaud, and the bridge has no
    flow-control lines. The board definition names the rate, taken from
    that table and measured in step 3.
    - The host sets it: today `stty_raw` (`transport.rs` 437) never
      sets a speed, because USB CDC ignores it. For UART boards the
      transport sets the line speed from the board definition with
      `cfsetspeed`.
    - At 115,200 baud the link carries ~11 KB/s, which tethered run
      times will show.
  - **Dropped output.** DAPLink drops output silently when no host
    reads, and the UART cannot tell whether one is listening. The
    console uses `board-runtime`'s drop policy for such transports
    (`txdrain`, as on `esp32c3-qemu`).
  - The tether's frames already carry their own CRC, so nothing new is
    needed for integrity.
- **Finding the board.** `--board auto` matches DAPLink's USB id
  (`0d28:0204`) from sysfs. Every DAPLink probe shares it, so the match
  also requires a USB serial number starting with a micro:bit v2 board
  ID (9904, 9905, 9906). Then it sends `HELLO`, as for the ESP boards
  (ADR 0018 D5).
- **Reset.** A serial break resets the target: DAPLink holds reset for
  the break and releases it when the break ends. A break over 3 s also
  prints the board's id, and DAPLink ignores breaks while flashing.
  - `--hard-reset` on a DAPLink board sends a short break, through a
    hand-declared `ioctl` (`TIOCSBRK`/`TIOCCBRK`), as the tether already
    does for the modem lines.
  - No probe-rs in the host binary.
- **Flashing.**
  - `tools/run-hw` and `just firmware-nrf microbit-v2` use probe-rs (in
    the flake), whose download erases only the sectors it writes.
  - Releases (ADR 0019) add a `.hex` for the `MICROBIT` drive.
    docs/board.md says that the drive's DAPLink erases the whole chip,
    including the program store, so a drag-and-drop update loses the
    installed program.

## D4. Flash plan

- **No bootloader and no SoftDevice:** the firmware starts at
  0x0000_0000.
- **A fixed plan,** a `const` in `nrf-logic` built with
  `port_common::layout::FlashPlan::new`, like the other boards. It is
  not computed from the firmware's size at build time: the program
  store must not move when the firmware changes.

  | Region | Pages | Bytes |
  | --- | --- | --- |
  | firmware with ADR 0021's boot section | 110 | 450,560 |
  | the store's two header copies | 2 | 8,192 |
  | two program slots (ADR 0010) | 2 × 8 | 2 × 32,768 |

- **The build fails** when the firmware passes its 110 pages
  (`tools/build-nrf`, as `tools/build-esp -q` checks the app image's
  fit). ADR 0021 D7 estimates the class M firmware at ≈ 452 KB, at this
  limit. If it is over, the slots shrink to 28 or 24 KiB before
  anything else changes.
- **NVMC write rules.**
  - The NVMC writes whole, aligned 32-bit words. A byte write
    hard-faults, and each word may be written at most twice between
    erases.
  - The nRF `Flash` implementation pads partial words with 0xFF.
  - `port_common`'s `SimFlash` gains a mode with these rules, and the
    store's tier-0 tests run under it.
- **Erase stalls.**
  - While the NVMC programs or erases, the CPU halts and no interrupt
    runs. A page erase takes up to 87.5 ms; a word write takes 42.5 µs.
    At 115,200 baud about 1 KB arrives during one erase.
  - The port erases with `ERASEPAGEPARTIAL` in chunks of at most 10 ms,
    through `nrf-pac` (embassy-nrf's `Nvmc` has no partial erase). The
    UART's receive buffer holds what arrives during one chunk with
    margin.
  - The watchdog period covers a full page's worth of chunks.
- **No RAM-placed flash functions.** The CPU halts instead of
  faulting, so, unlike the RP2350 and ESP ports, flash writes need
  none.

## D5. RAM plan

ESTIMATE, from ADR 0021 D7:

| Part | Bytes |
| --- | --- |
| statics without the RAM-placed loop | ~10 KB |
| thread stack, handler stack, guard | 16 KiB + 4 KiB + 1 KiB |
| Rust heap: idle with capped caches, ADR 0021 D6's limits | ~8 KB + 16 KiB + 8 KiB images |
| GC heap | the rest, ~65 KB, nearly all for programs (ADR 0021 D1) |

- **The interpreter loop runs from flash** (ADR 0021 D6's knob):
  - The instruction cache is off at reset and embassy-nrf does not turn
    it on, so the port sets `ICACHECNF.CACHEEN`.
  - Flash runs with 2 wait states and RAM with none. Step 4 measures
    both placements with the board's micro-benchmarks
    (`t/hw/num-bench.raku`) and the cache's hit and miss counters.
- **Without ADR 0021 D6** (today's 32 KiB Rust-heap limit), the GC heap
  is ≈ 41-49 KB.
- **The MPU guard** is a no-access region under the thread stack, as on
  the RP2040 (ADR 0014).

## D6. Board definition

- **Pin numbers** are nRF GPIO numbers: P0.n is n, P1.n is 32 + n
  (`Pin.new(34)` is P1.02), as in `embassy-nrf`.
  - So `Pin.new(0)` is the speaker (P0.00), not edge pin 0, which is
    `Pin.new('PIN0')` (P0.02). docs/board.md says so.
- **Names:**
  - `PIN0`-`PIN16`, `PIN19`, `PIN20`: the edge connector, in
    MicroPython's numbering, 19 names.
    - `PIN8` and `PIN9` are the NFC pins. embassy-nrf's
      `nfc-pins-as-gpio` writes the UICR and resets once on the first
      boot, and again after a drag-and-drop flash erases the UICR.
    - `PIN12` is reserved for the micro:bit's accessibility mode; it
      stays a usable name.
  - `BUTTON_A`, `BUTTON_B`, `LOGO`, `SPEAKER`;
  - `LED`;
  - `TEST0` = ring 0 (P0.02) and `TEST1` = ring 1 (P0.03), **left
    unconnected**. `t/hw`'s edge and latency programs drive each one
    through its own pulls and expect a quiet pulled-up `TEST1`
    (`t/hw/edges.raku` 60-66). Joining the two would break that, as on
    every board (ADR 0018 D11).
    - UNVERIFIED: that the rings have no external pulls strong enough
      to defeat the internal ones. Step 4's first run checks it.
- **`port_common::board::Pins` gains a table of extra names**
  (`&'static [(&str, u8)]`) beside its prefix scheme.
  - The micro:bit has no prefix names (no `GP<n>`); the board's
    validation accepts an empty prefix.
  - `t/hw/board-names.raku`, which hard-codes the Pico's names, reads
    the expected names from the board definition through `--info`.
- **`LED`** is the matrix's centre pixel: row 3 (P0.15) driven high,
  column 3 (P0.31) driven low.
  - A new `Led::Matrix { row, col }`. A write drives both GPIOs; a read
    returns the last written level. A single pixel needs no
    multiplexing.
  - `Led::gpios()` lists both pins for the refusals below, and `LED`
    keeps its pseudo-pin id.
  - The whole matrix (`Display`) is later work, in a Raku module.
- **Refused pins:**
  - the UART pins (P0.06, P1.08);
  - the internal I2C and its interrupt (P0.08, P0.16, P0.25): the
    interface MCU answers on that bus;
  - the matrix pins while `LED` is in use.

  The speaker (P0.00) and the microphone (P0.05, P0.20) are not refused;
  they are ordinary GPIOs with a load attached.

## D7. HAL

- **Clocks.** The board has no 32.768 kHz crystal, and embassy-nrf
  defaults to the internal oscillators: HFINT is ±1.5% typical and ±8%
  at worst, and the uncalibrated LFRC is ±5%. So `now`, stamps and
  sleeps could each be off by percents, and by different amounts. The
  port therefore:
  - starts the 32 MHz crystal (HFXO);
  - takes the low-frequency clock as `Synthesized` from it, so RTC1 and
    TIMER1 share one crystal;
  - never selects `ExternalXtal` for it.

  The choice is in `nrf-logic`. Tier 2 checks `now` against the host's
  clock over a minute.
- **Edges.**
  - GPIOTE `IN` channels, eight in all. An `.edges`/`.rising`
    subscription takes one; the ninth throws a clear error ("this board
    has 8 edge channels").
  - The port owns the GPIOTE interrupt (D1). Its handler stamps each
    event from TIMER1 (1 MHz, free-running) and pushes it into the event
    ring (ADR 0005).
  - Later work: stamping in hardware (PPI from `GPIOTE.IN[n]` to a
    TIMER capture), and the PORT event for subscriptions past eight.
- **Time:** Embassy's RTC1 time driver (32,768 Hz ticks) for sleeping
  and timers; TIMER1 for `now` and stamps, with microsecond resolution
  like the other boards. The UARTE's buffered driver takes TIMER2 and
  its PPI channels, so TIMER1 stays free.
- **Watchdog.**
  - The WDT is fed by the runtime as on the other ports, with
    `HaltConfig::Pause`, so a debugger halt does not reset the chip.
  - Its configuration is the same on every boot: a soft reset does not
    reset the WDT, and embassy-nrf's `try_new` refuses a different
    configuration while it runs.
- **Reset reasons and the crash record.**
  - `POWER.RESETREAS` only holds flags.
  - A watchdog reset clears the retained registers (`GPREGRET`,
    `GPREGRET2`) and may corrupt RAM.
  - A soft reset (`SYSRESETREQ`) and a lockup reset keep both.
  - So when the firmware itself detects a fault (a panic, a hard fault,
    the MPU guard):
    1. it writes the crash record into no-init RAM, with ADR 0018's
       check word;
    2. it writes a tag into `GPREGRET`;
    3. it resets with `SYSRESETREQ`.
  - The watchdog reset is left for hangs. It is recorded as
    `RESETREAS.DOG` plus one flash word.
  - The `GPREGRET` tag also tells the firmware's own resets apart from
    outside ones. A serial break, the reset button (wired to the
    interface MCU) and probe-rs all reset through the debug port, which
    sets the same `SREQ` flag.
  - The mapping to `port_common::safeboot` is in `nrf-logic`.
- **Stack overflow.**
  - The MPU guard raises a fault, and the handler (on the handler
    stack) records it as above.
  - If the fault escalates, the core locks up. That resets the chip at
    once (`RESETREAS.LOCKUP`), unless a debugger left the debug
    interface on, in which case the watchdog ends it.
  - All three outcomes map to "crashed" in safe boot, and step 4 tests
    the first two.
- **MMIO** (ADR 0011): an allow-list of the nRF52833's peripherals in
  `nrf-logic`; `?mmio` names the chip `nrf52833`.
- **Num:** `f64` in software, as on the M33 (single-precision FPU);
  `num_*_us` recorded in `[hw.microbit-v2]`.

## D8. Tests

- **Tier 0:** `nrf-logic`'s unit tests in `just test-host`:
  - board definition, pin names and refusals;
  - the flash plan and the store under `SimFlash`'s NVMC rules;
  - reset-reason and crash-record mapping;
  - the clock choice and the MMIO allow-list.
- **Tier 1:** QEMU has no nRF52833 machine (its `microbit` is the v1's
  nRF51). `ports/qemu` gains an ARMv7E-M lane on `mps2-an386`
  (Cortex-M4):
  - thumbv7em code with the micro:bit's RAM split and flash limit,
    tethered-only;
  - its memory map and start-up in an `arch` module, as
    `ports/qemu-esp` did for RISC-V;
  - the build-time check of at least 64 KiB of GC heap becomes a
    per-board minimum.

  It is ADR 0021 D7's class M lane, with `[qemu]`, `[ram]` and `[flash]`
  budgets for the v7em code.
- **Tier 2:** `just test-hw` on the user's micro:bit v2, under a
  per-board lock:
  - board selection by DAPLink's USB serial number in
    `runners.local.toml`;
  - the expected skips: chip-specific files and the GC heap thresholds
    (`gc-free`) the board cannot meet. `max-depth 32` does not apply:
    the micro:bit keeps the global depth;
  - `examples/blink.raku` installed and autorun;
  - a deliberate stack overflow and a panic each end in a reset that
    safe boot reports (D7);
  - `now` checked against the host;
  - `[ram]`, `[flash]`, `[hw.microbit-v2]` and `[gc.microbit-v2]`
    recorded.
- **Host tooling:**
  - `tools/run-hw` learns probe-rs and DAPLink's serial numbers;
  - `xtask board --port nrf` and `xtask budgets` learn the board;
  - `--compile --chip nrf52833` gets the chip's limits.

## D9. Tethered-only

The standalone REPL needs the on-board compiler (281,572 B on the Pico
2) and a Rust heap for compiling (36-41 KB for a 50-line program, ADR
0014). Neither fits in class M. The micro:bit runs programs and REPL
lines compiled by the host. MicroPython compiles on the micro:bit
itself, so here MicroRaku needs a computer where MicroPython does not.
That gap is recorded, not closed.

## Implementation plan

M13a ("built and emulated"):

0. **After ADR 0021's D1, D4 and D6** (M12). Without them the board
   does not boot (Context).
1. **`nrf-logic`, the target in `just check`, the board-model
   additions** (D2, D6), in the root workspace. `SimFlash`'s NVMC mode.
   - Exit: tier 0 green; the core crates build for v7em.
2. **`ports/nrf` built and linked:** D1, D4, D5, D7, with
   `tools/build-nrf` and its size check.
   - Exit: the firmware fits its 110 pages; `[flash]` and the ELF's
     `[ram]` keys recorded.
3. **The `mps2-an386` lane** (D8).
   - Exit: `just test-qemu` runs it with its budgets.

M13b ("on silicon"):

4. **On the board:**
   - console and tether at the measured line speed;
   - install and run, flashing through probe-rs, the break reset,
     `--board auto`;
   - then `just test-hw` with the expected skips, safe boot, the clock
     check, the loop placement and the budgets.
   - Exit: D8's tier-2 list.
5. **Docs:**
   - docs/board.md: the board, the drag-and-drop erase, pin numbers
     against names;
   - docs/testing.md;
   - AGENTS.md's crate table and targets;
   - ADR 0019's board list;
   - PROFILE.md: no change expected.

## Rejected

- **The nRF52833's own USB.** It is not wired to the connector; the
  interface MCU owns USB.
- **Replacing DAPLink with our own interface firmware.** That would
  lose the drag-and-drop drive and CMSIS-DAP that every micro:bit user
  has.
- **The v1 (nRF51822: 16 KB RAM, 256 KB flash).** It is below class S.
- **A HAL other than Embassy** (`nrf-hal`). The rp2 port's Embassy
  structure carries over, and one async framework across ports keeps
  the platform code alike.
- **Resets through probe-rs from the host.** A serial break does it
  without a debug-probe library in the host.
- **A flash plan computed from the firmware's size:** see D4.
- **Joining `TEST0` and `TEST1`:** see D6.
- **The standalone REPL:** see D9.

## Consequences

- **A third firmware port** and a sixth target in `rust-toolchain.toml`.
  `just check` grows by the v7em builds, and `just test-qemu` by one
  lane.
- **The board model gains** a matrix LED and named extra pins, which
  later boards with buttons can reuse. Boards get a line speed.
- **Class M has a real board,** and tier 2 a non-USB transport (a UART
  behind DAPLink) whose speed shows in tethered run times.
- **A drag-and-drop update erases the installed program.**
- **MicroRaku runs on the same hardware as MicroPython's flagship
  board,** which makes direct measurements possible (the size, latency
  and speed comparisons of 2026-12-04).

## Open questions

- The fastest reliable line speed through each interface MCU (KL27Z,
  nRF52833, nRF52820).
- Whether the instruction cache makes the flash-resident loop fast
  enough (D5).
- Whether the edge rings' pulls let `TEST0`/`TEST1` work as on other
  boards (D6).

## Review

Two critics reviewed the proposed version on 2026-12-04:

- **critic 0** on the hardware and embassy-nrf facts, against the
  nRF52833 product specification v1.3, embassy-nrf 0.11.0's source,
  DAPLink, CODAL, tech.microbit.org and probe-rs's target list;
- **critic 1** on fit with the repo: the board model, the Rust-heap
  contract, the flash plan, the tests and the host tools.

The reviser re-read `t/hw/edges.raku` 60-66, `Pins`'s `TEST0`/`TEST1`
contract (`ports/common/src/board.rs` 136-139), `FlashPlan::new` and
the transport's `stty_raw`, and checked that QEMU has `mps2-an386`.

### Accepted

| Finding | Severity | Change |
| --- | --- | --- |
| c0 H1: no 32.768 kHz crystal; embassy-nrf defaults to uncalibrated internal clocks | high | HFXO and a synthesized low-frequency clock; a tier-2 clock check (D7) |
| c0 H2, c1 L4: `RESETREAS` cannot hold a record; a watchdog reset clears the retained registers | high | the record in no-init RAM and `GPREGRET`, then `SYSRESETREQ`; the watchdog for hangs (D7) |
| c0 H3: a stack overflow ends in a lockup reset, or the watchdog with a debugger | high | all outcomes mapped and tested (D7, D8) |
| c1 H1: the Rust-heap contract leaves ≈ 41.6 KB at best; without ADR 0021 D1 the board does not boot | high | D5 uses ADR 0021 D6's per-board limits; the plan depends on D1, D4 and D6 |
| c1 H2: two header sectors and the boot section leave tiny slots | high | the fixed plan in D4 with two 32 KiB slots; the build checks the firmware's 110 pages |
| c1 H3: `TEST0` and `TEST1` must stay unconnected | high | D6 |
| c0 M1: the `gpiote` feature defines the GPIOTE interrupt | medium | the feature is dropped; the port owns the interrupt (D1, D7) |
| c0 M2: an erase halts the CPU for up to 87.5 ms | medium | partial erase in ≤ 10 ms chunks; the receive buffer sized for it (D4) |
| c0 M3: whole-word writes, at most two per word | medium | padding; `SimFlash`'s NVMC mode (D4) |
| c0 M4: every outside reset is a soft reset; the WDT survives it | medium | the `GPREGRET` tag; one WDT configuration; `HaltConfig::Pause` (D7) |
| c0 M5: the interface MCU shares the internal I2C | medium | P0.08, P0.16 and P0.25 refused (D6) |
| c1 M1: the host never sets a line speed | medium | the board definition's rate, set with `cfsetspeed` (D3) |
| c1 M2: a tier-1 ARMv7E-M lane and a two-stage exit | medium | the `mps2-an386` lane; M13a and M13b |
| c1 M3: `board-names.raku`, the `gc-free` thresholds, `max-depth 32` | medium | D6 and D8 |
| c1 M4: `run-hw`, `xtask board`/`budgets` and `--compile --chip` | medium | D8's host tooling |
| c1 M5: the DAPLink USB id is shared; the break needs an `ioctl` | medium | match by board ID in the serial number; `TIOCSBRK` (D3) |
| c1 M6: a computed flash plan would move the store | medium | a `const` plan (D4) |
| c0 L1, c1 L2: NFC pins, `PIN12`, no pins 17 and 18; `Pin.new(0)` is the speaker | low | D6 |
| c0 L2: the `MICROBIT` drive erases the whole chip | low | D3, docs/board.md, the Consequences |
| c0 L3: three interface MCUs | low | the Context table; D3's match |
| c0 L4: the instruction cache is off at reset | low | D5 |
| c0 L5: two header sectors | low | D4's table |
| c0 L6: `nrf-pac` is a new crate | low | D1 and the header |
| c0 L7: the refused-pins list contradicted itself | low | D6 |
| c0 L8, c1 L3: rates from the UARTE table; no flow control; silent drops; ~11 KB/s | low | D3 |
| c1 L1: `Led::gpios()`, the pseudo-pin id, an empty prefix | low | D6 |
| c1 L5: the order is ADR 0020 D1, then ADR 0021, then this port | low | M11, M12, M13 |

### Accepted in part

| Finding | Change |
| --- | --- |
| c0 M1's alternative of stamping by PPI capture, and PORT events past eight channels | kept as later work. The first version stamps in the handler, as every other port does, so latency figures compare |
| c0 M4's suggestion to keep probe-rs for resets | the serial break replaces it (Rejected). probe-rs stays for flashing in `tools/run-hw` |

### Added by the reviser

- **The firmware limit feeds back into ADR 0021 D7.** Its class M flash
  target is this plan's 110 pages (450,560 B).
