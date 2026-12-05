# ADR 0022: nRF port: the BBC micro:bit v2

Status: Accepted (2026-12-04) as a design, after two reviews ("Review"
at the end). **M13 starts only with the maintainer's go-ahead.** The
go-ahead given so far runs through M10, and this ADR decides things
that are the maintainer's to decide ("Decisions for the maintainer",
below), which that go-ahead must confirm. Plans milestone M13
"micro:bit" (`docs/milestones.md`), after M12, because the board needs
ADR 0021's D1, D4 and D6 (D5 below). M13 has two stages, as M9 has:

- **M13a "built and emulated":** `just check`, tier 0 and the tier-1
  ARMv7E-M lane. Unlike M9a it needs the board once: step 1's smoke
  firmware answers two questions only silicon can (D7);
- **M13b "on silicon":** tier 2 on the user's micro:bit v2.

It is the ADR AGENTS.md requires for a new port, a new target
(`thumbv7em-none-eabihf`) and new dependency crates (`embassy-nrf`,
`nrf-pac`). When implemented it amends:

- AGENTS.md: the crate table and the targets `just check` builds;
- `rust-toolchain.toml`: one more target;
- `port_common::layout`: a plan whose prelude lives inside the firmware
  (an empty prelude region) and whose last region is a reserved page,
  not littlefs (D4);
- `port_common::board`: a matrix LED, extra pin names, an optional
  prefix scheme, a line speed and a per-board Rust-heap idle figure
  (D3, D5, D6);
- `port_common`: the level rule for edges (`esp_logic::pins::edges_since`)
  moves here, shared by the ESP and nRF ports (D7);
- `tether`'s transport: the line speed (`cfsetspeed`) and the serial
  break (`TIOCSBRK`) for UART boards, and `--board auto` for DAPLink;
- ADR 0010 and ADR 0018 D5: `--board auto`, the line speed and resets
  for a DAPLink board;
- ADR 0019: a ninth board in the releases;
- docs/board.md and docs/testing.md.

### Decisions for the maintainer

The go-ahead for M13 confirms these user-visible choices:

1. **A third firmware port**, with new dependencies (`embassy-nrf`,
   `nrf-pac`) and a sixth target that every `just check` builds from
   then on.
2. **Tethered-only** (D9): on the micro:bit, MicroRaku needs a computer
   to compile and install every program and to run every REPL line,
   where MicroPython does not. An installed program runs on its own.
3. **The installed program's size limit**: the program slot, against
   256-512 KiB on today's boards. Step 2 takes the larger of 28 and
   24 KiB that leaves 8 KiB of headroom (D4). On today's estimate
   neither does: 24 KiB needs ≈ 1-6 KB of credits not yet measured
   (≈ 5-10 KB with a crash-log page). If they do not come, the
   maintainer chooses among smaller slots (20 or 16 KiB), ADR 0021's
   levers (`Test` out of the prelude, more dropped features) and less
   headroom. The slot is fixed before the first release, because
   changing it later moves the program store.
4. **Board-dependent language** (ADR 0021 D5, whose first user this
   board is): `num-math`, `mmio` and `sprintf` dropped here, so a program
   that runs on a Pico throws a stub's message on the micro:bit, a
   `?mmio` image is refused, and PROFILE.md's In/Simplified features
   then hold per board. Keeping `mmio` would cost its ~5.5 KB of flash
   (D4).
5. **Pin numbering** (D6): `Pin.new(n)` is the nRF GPIO, so `Pin.new(0)`
   is the speaker, and the edge connector's pins are reached by name
   (`Pin.new('PIN0')`), unlike MicroPython's `pin0`.
6. **Updates by drag-and-drop erase the installed program** (D3), and
   each release gains a `.hex` for the `MICROBIT` drive (ADR 0019).
7. **Console output with no host reading** is lost inside DAPLink,
   uncounted, and print-heavy programs run at the UART's pace (D3).
8. **The RAM split when the stack and the GC heap do not both fit**
   (D5). On the estimate they do not: the stack rule needs 29 KiB,
   which leaves 53,488 B of GC heap, 3,856 B under class M's 56 KiB
   floor (57,344 B). Step 3 measures the stack peak and the idle
   figure. If the measurements confirm the shortfall, step 3 stops for
   the maintainer's choice:
   - a lower GC-heap floor, so more `gc-free` files are skipped here;
   - a smaller Rust-heap or image limit, so more programs run out of
     memory here (a 12 KiB Rust-heap limit alone gives 57,584 B);
   - a smaller stack, so the deepest programs (`deep-data.raku`) throw
     "Nesting too deep" here;
   - the floor held provisionally until step 4 measures the board's own
     stack term, which is likely smaller than the Pico 2's (no USB
     stack).

## Context

ADR 0021 D7 puts a board in the lowest class that its RAM or its flash
puts it in. Class M is at least 128 KB of RAM and 512 KB of flash, and
not class L (≥ 256 KB of RAM and ≥ 2 MB of flash).
The user has a **BBC micro:bit v2**, which makes class M testable on
silicon. It is also the board MicroPython is best known for in
education.

The board, checked by the reviews against the nRF52833 product
specification v1.3, the micro:bit v2 schematic and pin map
(tech.microbit.org), CODAL's `MicroBitIO.h`, DAPLink's sources and
embassy-nrf 0.11.0's sources:

| Part | micro:bit v2 |
| --- | --- |
| Chip | nRF52833: Cortex-M4F at 64 MHz, single-precision FPU, MPU (8 regions) |
| Memory | 512 KB internal flash (128 pages of 4 KB, NVMC), 128 KB RAM |
| Clocks | a 32 MHz crystal; **no 32.768 kHz crystal** (XL1 is the speaker, XL2 is edge pin 14) |
| USB | none on the nRF52833. An interface MCU runs DAPLink: CMSIS-DAP, a `MICROBIT` drive that takes `.hex` files, and a CDC serial port bridged to the nRF52833's UART (TX P0.06, RX P1.08). The interface MCU varies: a KL27Z (board ID 9904, v2.0), an nRF52833 (9905, v2.2) or an nRF52820 (9906, v2.2). DAPLink reports 9903 (`BOARD_ID_MB_2_DEFAULT`) when it cannot tell the revision (`source/board/microbitv2/board_id.h`, `set_board_id`'s default case) |
| LED | a 5×5 matrix: rows P0.21, P0.22, P0.15, P0.24, P0.19 (driven high); columns P0.28, P0.11, P0.31, P1.05, P0.30 (driven low) |
| Inputs | buttons A (P0.14) and B (P0.23), active low with external pull-ups; the touch logo (P1.04) |
| Other | speaker (P0.00); microphone (P0.05, its power and LED P0.20); internal I2C (P0.08/P0.16), shared by the motion sensor and the interface MCU (0x70-0x72), with a combined interrupt on P0.25 |
| Edge connector | rings 0, 1, 2 = P0.02, P0.03, P0.04; 19 named pins `pin0`-`pin16`, `pin19`, `pin20` (17 and 18 are 3V and GND) |

**What fits today.** The tethered Pico 2 firmware (446,596 B, prelude
blob included) fits in 512 KB of flash, but RAM does not:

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
| D3 | The console and the tether run over UARTE0 through DAPLink's CDC port, at a line speed the host sets, always connected and paced by the line; flashing by probe-rs; resets by a serial break |
| D4 | A fixed flash plan: the firmware with its prelude and boot section, two program slots (28 or 24 KiB if the firmware leaves 8 KiB of headroom, else the maintainer's choice), 2 header pages and, if a watchdog reset loses RAM, a crash-log page; the slot size fixed in step 2, before the first release |
| D5 | The RAM plan: the interpreter loop in flash with the instruction cache on, ADR 0021's boot heap in flash and Rust-heap limits, a per-board idle figure, a thread stack set from the measured v7em peak (29 KiB on the estimate, which leaves the GC heap under its 56 KiB floor: Decision 8) |
| D6 | The board definition: GPIO numbers, MicroPython's edge-connector names, `LED` as the matrix's centre pixel, `TEST0`/`TEST1` on rings 0 and 1, left unconnected |
| D7 | HAL: clocks from the crystal, edges by embassy-nrf's PORT event in an edge task per pin (as rp2 and ESP), TIMER1 time, the watchdog, reset reasons and the crash record in retained registers and a flash log, the MPU stack guard |
| D8 | Tests: tier 0 for `nrf-logic`, tier 1 on QEMU's `mps2-an386` (Cortex-M4) with the micro:bit's split, tier 2 on the user's micro:bit v2 |
| D9 | Tethered-only; the on-board compiler (standalone REPL) is not planned |

## D1. The port

- **Crates.**
  - `ports/nrf` (`microraku-nrf`), a separate workspace like
    `ports/rp2`, with one board feature, `board-microbit-v2`. More nRF52
    boards (the nRF52840's Feather and XIAO) are later work.
  - `ports/nrf/logic` (`nrf-logic`, `no_std`, host-tested). It holds:
    - the chip table (RAM, flash, GPIO count, reset reasons; no MMIO
      allow-list while the board drops `mmio`, D7);
    - the board definition;
    - the HAL pin semantics with refused pins;
    - the flash plan, the crash log's rules and the clock choice.

    It depends on `hal`, `port-common` and `rp2-logic` (the edge re-arm
    budget and the byte rings, as `esp-logic` and `ports/esp` do).
- **Dependencies (new):**
  - `embassy-nrf` 0.11.0, features `nrf52833`, `time-driver-rtc1`,
    `gpiote` and `nfc-pins-as-gpio`. With `gpiote`, embassy-nrf owns the
    `GPIOTE` interrupt handler, as embassy-rp owns `IO_IRQ_BANK0` in
    `ports/rp2` (`pins.rs` 13-23) and esp-hal owns the GPIO handler in
    `ports/esp` (`pins.rs` 20-31). Edges are awaited by an Embassy task
    per pin (D7).
  - With it, `embassy-executor` 0.10.0, `embassy-time` 0.5.1 and
    `embassy-sync` 0.8.0: the versions the rp2 port already uses, and
    the ones embassy-nrf 0.11.0 requires.
  - `nrf-pac` 0.4 (already embassy-nrf's dependency) for the registers
    embassy-nrf does not wrap: partial erase, the instruction cache, the
    retained registers and the watchdog's reload registers (D7).
  - `cortex-m`, `cortex-m-rt` and `critical-section`, as today.
- **Shared code:** `port-common` and `board-runtime`. `port-common`
  changes by:
  - D4's flash-plan additions (a prelude inside the firmware, a
    reserved last page) and `SimFlash`'s NVMC mode;
  - D3's and D6's board-model additions (line speed, matrix LED, extra
    names, optional prefix);
  - D5's per-board idle figure and ADR 0021 D6's Rust-heap fields;
  - D7's shared level rule for edges.

  Like `ports/rp2`, the port supplies the platform: transport, flash,
  pins, clock, watchdog, crash record and safe-boot inputs.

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
    that table and measured in step 4.
    - The host sets it: today `stty_raw` (`transport.rs` 437) never
      sets a speed, because USB CDC ignores it. For UART boards the
      transport sets the line speed from the board definition with
      `cfsetspeed`. This ADR defines that field and that transport
      change. ADR 0023's UART console (D7, proposed) picks a rate too
      and can reuse both.
    - At 115,200 baud the link carries ~11 KB/s, which tethered run
      times will show.
  - **Output with no host reading.** A UART always shifts bytes out at
    the line rate, so the transmitter never stalls and `txdrain`'s drop
    mode (which starts only when the transport accepts nothing for
    `STALL_US`, `txdrain.rs` 1-15) would never trigger. So, as on
    `esp32c3-qemu`'s UART0 (`ports/esp/src/console.rs` 43-50) and as
    ADR 0023 D7 decides for its UART:
    - the console is **always connected** and paced at the line rate;
      `txdrain` is used, if at all, only as the TX ring;
    - with no host reading, **DAPLink drops the bytes**, and `INFO`'s
      `console-dropped` cannot count them;
    - print-heavy programs (an autorun program with no host, the
      `t/hw` latency and speed programs) run at the UART's pace, and
      their `[hw.microbit-v2]` figures are read at the chosen rate.
  - **Input.** The UARTE's receive errors (overruns) are counted in
    `INFO`. Tether frames already carry their own CRC and are retried,
    so nothing new is needed for integrity; plain-console type-ahead
    during a flash erase can be lost past the receive buffer (D4), and
    docs/board.md says so.
- **Finding the board.** `--board auto` matches DAPLink's USB id
  (`0d28:0204`) from sysfs. Every DAPLink probe shares it, so the match
  also requires a USB serial number starting with a micro:bit v2 board
  ID: 9904, 9905, 9906, or DAPLink's default 9903. Then it sends
  `HELLO`, as for the ESP boards (ADR 0018 D5), which settles the rest.
- **Reset.** A serial break resets the target: DAPLink holds reset for
  the break and releases it when the break ends. A break over 3 s also
  prints the board's id, and DAPLink ignores breaks while flashing.
  - `--hard-reset` on a DAPLink board sends a short break, through a
    hand-declared `ioctl` (`TIOCSBRK`/`TIOCCBRK`), as the tether already
    does for the modem lines.
  - DAPLink resets the nRF52 through the debug port: a CTRL-AP reset
    or `SYSRESETREQ` (`source/family/nordic/target_reset_nrf52.c`,
    `default_reset_type = kSoftwareReset`). Both are soft resets, which
    matters for the watchdog (D7).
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
- **The prelude blob and ADR 0021's boot section live inside the
  firmware,** in `.rodata`, handed out by the port's `Flash` for the
  plan's prelude, as today's ESP port does (`ports/esp/src/prelude.rs`
  1-9). ADR 0021 D1 moves the ESP boards' blob to their `mr_prelude`
  partition; the micro:bit keeps it inside the firmware, because the
  chip has no 128 KiB to spare for a prelude region as `ESP_4MB` keeps.
  The 446,596 B baseline already includes the 66,320 B blob.
- **A fixed plan,** a `const` in `nrf-logic` built with
  `port_common::layout::FlashPlan::new`, like the other boards. It is
  not computed from the firmware's size at build time: the program
  store must not move when the firmware changes.
  - `FlashPlan` today always lays out firmware, slot A, slot B, two
    header sectors, a prelude region and littlefs, and `validate`
    refuses an empty region before the last (`layout.rs` 97-145,
    186-197). It gains:
    - a plan with an **empty prelude region**, whose blob the port's
      `Flash` hands out from the firmware;
    - a **reserved last region** in place of littlefs (here: the crash
      log, D7, when the board needs it), so that a later littlefs never
      formats it.
  - The plan, in `FlashPlan`'s order (sector = block = 4 KiB, page =
    one 32-bit word), with slots of S KiB:

  | Region | Pages | Bytes |
  | --- | --- | --- |
  | firmware, with the prelude blob (and its boot section) | the rest: 128 − 2·S/4 − 2 − L | below |
  | slot A, slot B (ADR 0010) | 2 × S/4 | 2 × S KiB |
  | the store's two header copies | 2 | 8,192 |
  | prelude region | 0 | 0 (inside the firmware) |
  | crash log (D7), in littlefs's place | L = 1, or 0 if not needed | 4,096 or 0 |

  | Slots (S) | Firmware pages, L = 1 / L = 0 | Firmware bytes | Largest firmware with 8 KiB of headroom |
  | --- | --- | --- | --- |
  | 32 KiB (out) | 109 / 110 | 446,464 / 450,560 | 438,272 / 442,368 |
  | 28 KiB | 111 / 112 | 454,656 / 458,752 | 446,464 / 450,560 |
  | 24 KiB | 113 / 114 | 462,848 / 466,944 | 454,656 / 458,752 |
  | 20 KiB (a lever, below) | 115 / 116 | 471,040 / 475,136 | 462,848 / 466,944 |
  | 16 KiB (a lever, below) | 117 / 118 | 479,232 / 483,328 | 471,040 / 475,136 |

- **The flash budget, ESTIMATE** (ADR 0021 D7): 446.6 KB (today's
  tethered Pico 2, prelude blob included) + ~51.1 KB (boot section)
  + 2-3 KB (its state record) − ~23 KB (ADR 0021 D4's cuts) − ~21 KB
  (`num-math`, `mmio` and `sprintf`, which this board drops):
  446.6 + 51.1 = 497.7; + 2-3 = 499.7-500.7; − 23 = 476.7-477.7;
  − 21 = **455.7-456.7 KB** before new code. With an ESTIMATE of
  4-8 KB of ADR 0021's new code: 459.7-464.7 KB, **≈ 460-465 KB**.
  The second review's "≈ 454-456 KB" (and ≈ 458-464 KB with code) was
  itself mis-added, as the first version's "≈ 452 KB" was.
- **What that means for the slot size,** by the headroom rule below
  (the table's last column):
  - 32 KiB slots are out: even with no headroom the firmware's 110
    pages (450,560 B) are ≈ 5-6 KB short before new code.
  - 28 KiB slots need ≈ 9-14 KB less than the estimate (450,560 B with
    L = 0).
  - 24 KiB slots need ≈ 1-6 KB less with L = 0 (458,752 B), ≈ 5-10 KB
    less with L = 1 (454,656 B). They fit with no headroom (466,944 B,
    L = 0), which is not the rule.
  - 20 KiB slots meet the rule with L = 0 (466,944 B), and with L = 1
    (462,848 B) unless the new code passes ≈ 6-7 KB of its 4-8 KB
    (462.8 − 456.7 = 6.1 KB up to 462.8 − 455.7 = 7.1 KB). 16 KiB slots
    meet it on the whole estimate.
  - The baseline was measured before M10, M11 and M12 add code. The
    credits not yet measured are the absence of embassy-usb and its
    descriptors, embassy-nrf's code size against embassy-rp's, and the
    allocating install and seal a firmware no longer links (ADR 0021
    D1, D2). **So 24 KiB slots need those credits; without them the
    outcome is a maintainer's decision** (below).
- **The slot size is fixed in step 2,** from the first linked
  `ports/nrf` firmware (step 2 starts with it) and step 1's answer on
  the crash-log page (D7): the larger of 28 and 24 KiB that leaves at
  least 8 KiB (two pages) of headroom for growth. It is frozen before
  the board's first release (ADR 0019), because changing it moves the
  program store. If 24 KiB slots do not leave that headroom, step 2
  stops for the maintainer's choice among smaller slots (20 KiB, or
  16 KiB), ADR 0021's levers (`Test` out of the prelude, more dropped
  features) and less headroom.
- **The build fails** when the firmware passes its pages
  (`tools/build-nrf`, as `tools/build-esp -q` checks the app image's
  fit).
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
    At 115,200 baud about 1 KB arrives during one full erase.
  - The port erases with `ERASEPAGEPARTIAL` in chunks of at most 10 ms,
    through `nrf-pac` (embassy-nrf's `Nvmc` has no partial erase).
  - **The receive buffer is sized from the line rate:** embassy-nrf's
    `BufferedUarte` needs the CPU to switch its RX halves, so each half
    holds at least twice what arrives during one chunk:
    `half ≥ 2 × rate / 10 × chunk_ms / 1000` bytes (≈ 230 B at 115,200
    baud, ≈ 2 KB at 1 Mbaud). `nrf-logic` checks it against the board
    definition's rate in a `const`.
  - The watchdog period covers a full page's worth of chunks.
- **No RAM-placed flash functions.** The CPU halts instead of
  faulting, so, unlike the RP2350 and ESP ports, flash writes need
  none.

## D5. RAM plan

ESTIMATE, the same budget as ADR 0021 D7's class M (bytes):

| Part | Bytes |
| --- | --- |
| statics without the RAM-placed loop (the Pico's 25,764 − 15,880 = 9,884 B, rounded up) | 10,000 |
| thread stack, by the stack rule below on the estimate | 29,696 (29 KiB) |
| handler stack and guard | 4,096 + 1,024 |
| Rust heap: an 8 KiB idle (capped caches) + ADR 0021 D6's 16 KiB limit + 8 KiB images | 32,768 |
| GC heap: the rest, nearly all for programs (ADR 0021 D1) | **53,488** |

131,072 − 10,000 − 29,696 − 5,120 − 32,768 = 53,488 B. **That is
3,856 B under the 56 KiB floor below (57,344 B), so on the estimate
the plan does not fit,** and step 3 is expected to stop for Decision 8.
The cases around it, each KiB of stack being a KiB of GC heap:

| Thread stack | GC heap, 8 KiB idle | GC heap, global idle (12,973 B) | Against the floor |
| --- | --- | --- | --- |
| 20 KiB (below the rule on every recorded peak) | 62,704 | 57,923 | over, both |
| 22 KiB (the rule with no extra term) | 60,656 | 55,875 | over; under with the global idle |
| 25 KiB (the largest that keeps the floor) | 57,584 | 52,803 | over by 240 B; under |
| 29 KiB (the rule on the estimate) | 53,488 | 48,707 | under, both |

The floor holds with the stack rule only if the measured
`stack-peak-v7em` is at most 25,600 − 7,211 − 2,048 = 16,341 B, with
the extra term below and an idle of 8 KiB at most. rv32's 16,244 B would
pass; the scaled v6m figure (19,742 B, below) would not.

- **The idle figure is per board.** `check_rust_heap` subtracts the
  global `RUST_HEAP_IDLE` today (`board.rs` 44, 226-236); ADR 0021 D6
  gives each board definition its own idle figure. This board's is
  measured on the v7em lane with capped caches (`--info`'s
  `rust-heap-used` after boot, as `RUST_HEAP_IDLE` is measured) and held
  in `[qemu]` as `rust-heap-idle-v7em`. Until step 3 measures it, the
  board definition uses the global figure, so 48,707 B of GC heap with
  the estimate's 29 KiB stack (the table above).
- **The thread stack is measured, not assumed.**
  - The figures so far: ADR 0014 measured the VM run path at 14,008 B
    on the M33 and 15,648 B as ARMv6-M code (+11.7%). The tier-1 lanes
    now run every `t/qemu`, `t/spec` and `examples` program on the
    tethered run path (`tools/test-qemu-tether` checks 1-7), whose
    deepest is `t/spec/deep-data.raku`'s 64 levels of formatting
    (`budgets.toml`'s note on `stack-peak-v6m`):
    `stack-peak-v6m` 22,052 B and `stack-peak-rv32` 16,244 B. No M33
    or ARMv7E-M figure is recorded.
  - The VM's stack floor is the stack's bottom plus the board's
    `stack_margin` (`board_runtime::stackfloor`), below which deep
    formatting, `eqv`, `cmp` and flattening throw "Nesting too deep for
    the board's stack".
  - A QEMU lane's peak leaves out what a board's own code (the Embassy
    executor, the HAL, the transport) adds under the VM's frames.
    `esp-logic` checks its splits with that term:
    `split.stack >= peak + BOARD_STACK_EXTRA + r.stack_margin`
    (`boards.rs` 952), where `BOARD_STACK_EXTRA` = 7,211 B is the Pico
    2's compile peak on hardware less its QEMU lane's (`boards.rs`
    354-358).

  So:
  - the micro:bit's `stack_margin` is 2 KiB, as the Pico's (the Pico 2's
    is 6 KiB; `rp2-logic` `boards.rs` 233 and 299);
  - step 3 records `stack-peak-v7em` (painted, the lane's whole run
    path, as `stack-peak-v6m`);
  - the port paints its own thread stack and reports its deepest point
    in `INFO` (`stack-peak`, beside the RP2040's `handler-stack-peak`),
    and step 4 records it in `[hw.microbit-v2]`: the board's own run
    path, Embassy, HAL and UART transport included;
  - the thread stack is at least `stack-peak-v7em` + an extra term +
    `stack_margin`, in whole KiB, checked in `nrf-logic` as `esp-logic`
    checks its splits. The extra term is `BOARD_STACK_EXTRA` until
    step 4 measures the board's own peak, then that peak less
    `stack-peak-v7em`;
  - ESTIMATE: v6m's 22,052 B scaled back by ADR 0014's +11.7%
    (22,052 / 1.117) is ≈ 19,742 B for Thumb-2 code;
    19,742 + 7,211 + 2,048 = 29,001 B, so **29 KiB**, the figure the
    budget above uses. With no extra term it would be 21,790 B, 22 KiB.
    The micro:bit has no USB stack, so its own extra term is likely
    smaller, but only step 4 can measure it;
  - 20 KiB is out on every recorded peak: rv32's
    16,244 + 7,211 + 2,048 = 25,503 B and the M33's run path (ADR 0014)
    14,008 + 9,259 = 23,267 B both exceed 20,480 B;
  - the board definition and step 2's firmware use the estimate's
    29 KiB until step 3 measures the peak. If the rule and the GC-heap
    minimum below cannot both hold, as the estimate says (above), step
    3 stops for the maintainer's Decision 8. A smaller stack than the
    rule makes the deepest programs (`deep-data.raku`) throw "Nesting
    too deep" here, a per-board limit listed with its tags (ADR 0021
    D6). The guard below the stack catches what the measurement missed
    (D7).
- **The lane's GC-heap minimum.** The build-time check of at least
  64 KiB of GC heap (`ports/qemu/build.rs` 97-98) becomes a per-board
  minimum (D8). The micro:bit's is 56 KiB (ADR 0021 D7's class M
  floor), checked from step 3, when the stack and the idle figure are
  measured: step 2's firmware links with the estimate's split, whose
  GC heap is under it (above). Below it, step 3 stops for Decision 8
  (the levers there, and ADR 0021 D6's inline-cache cap, which lowers
  the idle figure).
- **The interpreter loop runs from flash** (ADR 0021 D6's knob):
  - The instruction cache is off at reset and embassy-nrf does not turn
    it on, so the port sets `ICACHECNF.CACHEEN`.
  - Flash runs with 2 wait states and RAM with none. Step 4 measures
    both placements with the board's micro-benchmarks
    (`t/hw/num-bench.raku`) and the cache's hit and miss counters.
- **Without ADR 0021 D6** (today's 32 KiB Rust-heap limit and 16 KiB
  `max_ram_image`, the global idle: a 62,125 B Rust heap), the GC heap
  is 24,131 B with the 29 KiB stack; with 8 KiB images and an 8 KiB
  idle (a 49,152 B Rust heap), 37,104 B.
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
  (`&'static [(&str, u8)]`) beside its prefix scheme, and the **prefix
  scheme becomes optional**.
  - Today `RunTime::pin` strips the prefix and parses digits up to
    `pins.last` (`board.rs` 184-195), and `validate` requires a
    non-empty prefix and both `TEST` pins at most `last` (210-214). An
    empty prefix would make the bare numbers `0` to `<last>` pin names.
  - So the scheme is `Option<(prefix, last)>`, `None` on the micro:bit;
    `validate` checks `TEST0` and `TEST1` against GPIOs the chip has
    (the chip table's GPIO count), not against `last`; and a tier-0 test
    checks that bare numbers stay unnamed.
  - The names are checked by `nrf-logic`'s tier-0 tests, as the ESP
    boards' are by `esp-logic`'s. `t/spec/board-names.raku` is gated to
    `chip rp2350|rp2040` and leaves out the ESP boards (its lines 1-9);
    it leaves out the micro:bit too.
- **`LED`** is the matrix's centre pixel: row 3 (P0.15) driven high,
  column 3 (P0.31) driven low.
  - A new `Led::Matrix { row, col }`. A write drives both GPIOs; a read
    returns the last written level. A single pixel needs no
    multiplexing.
  - `Led::gpios()` lists both pins for the refusals below and for
    `validate`'s check that no `TEST` pin is the LED, and `LED` keeps
    its pseudo-pin id.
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
- **Edges,** as the rp2 and ESP ports take them:
  - embassy-nrf's `gpiote` feature owns the `GPIOTE` interrupt. Its PORT
    event serves any number of pins: `Flex::wait_for_any_edge` sets the
    pin's `SENSE` to the level opposite its current one, and the handler
    reads `LATCH` (latched detection), disables that pin's sense and
    wakes its waker (embassy-nrf 0.11.0 `gpiote.rs`).
  - Each claimed pin has an Embassy **edge task** in the interrupt
    executor, as `ports/rp2/src/pins.rs` and `ports/esp/src/pins.rs`
    have. It stamps with the HAL clock (TIMER1) and pushes the listened
    edges into the event ring (ADR 0005). The timestamp is the task's,
    so latency figures compare with the other boards'.
  - **Lost and merged edges.** The latch says only that the pin reached
    the sensed level, one bit per pin as on the ESP chips. So the task
    reports by level, with the rule of `esp_logic::pins::edges_since`
    (moved to `port-common` and shared): a different level is an edge
    towards it, the same level after a wake a pulse (both edges); and
    right after re-arming it compares the level with the one it last
    reported, so the program always ends up with the pin's real level.
  - The tasks share `rp2_logic::edgebudget`'s re-arm budget, so a pin
    driven at MHz rates cannot starve thread mode.
  - Later work: stamping in hardware (GPIOTE `IN` channels with PPI to a
    TIMER capture), for programs that need sub-task latency.
- **Time:** Embassy's RTC1 time driver (32,768 Hz ticks) for sleeping
  and timers; TIMER1 for `now` and stamps, with microsecond resolution
  like the other boards. The UARTE's buffered driver takes TIMER2 and
  its PPI channels, so TIMER1 stays free.
- **Watchdog.**
  - The WDT is fed by the runtime as on the other ports, with
    `HaltConfig::Pause`, so a debugger halt does not reset the chip.
  - A soft reset does not reset the WDT, and every reset DAPLink makes
    is a soft reset (D3). So its configuration is a **constant in
    `nrf-logic`, frozen across releases** (a tier-0 test pins it), and
    the same on every boot.
  - embassy-nrf's `try_new` refuses a configuration different from the
    running one. When it does (a build from before a change, or another
    firmware's watchdog), the port feeds every enabled reload register
    through `nrf-pac` and reports `wdt-inherited` in `INFO`, until a
    watchdog or power-on reset clears the WDT.
  - Firmware flashed after MicroRaku (MicroPython, MakeCode) inherits
    the running WDT and takes one watchdog reset, after which the WDT is
    off. docs/board.md says so. UNVERIFIED until step 4: that DAPLink's
    drag-and-drop (CTRL-AP erase, then a soft reset) leaves the WDT
    running.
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
  - **The watchdog reset is left for hangs,** and safe boot still needs
    its consecutive-crash count across it (`safeboot.rs` 11-33,
    `CRASH_LIMIT` 3). Unless step 1 shows that RAM keeps it (below), the
    count lives in the **crash-log page** at the end of flash (D4), and
    there alone:
    - an append-only log of 32-bit words, each written once (within the
      NVMC's two writes per word). At boot the port maps the reset to
      `safeboot`'s cause: the RAM record's cause after a `GPREGRET`-tagged
      `SYSRESETREQ` (panic, fault, guard), `RESETREAS.DOG` (a hang),
      `RESETREAS.LOCKUP` (an escalated fault). **Every crash** of these
      kinds appends a "crash" word, whichever way it reset. A "clear"
      word is appended when `safeboot` clears a non-zero count (a
      non-crash reset, a requested reset, stable uptime) or restarts it
      at `CRASH_LIMIT`;
    - the count is the number of crash words after the last clear word.
      The RAM record keeps only the cause and its check word; its count
      byte is not used while the page exists, so the two never have to
      be merged (in the loop panic, panic, hang the log counts 3 even if
      the watchdog reset lost RAM). A boot with nothing to change writes
      nothing, so normal boots do not wear the page;
    - when the page is full, the port erases it (partial erase, D4) and
      writes the current count back as crash words. At 1,024 words per
      erase and 10,000 erase cycles, that is ~10 million logged events;
    - its rules and their power-cut cases (a torn word reads as neither
      tag and is skipped) are `nrf-logic`'s, tested under `SimFlash`'s
      NVMC mode.

    **Step 1 decides whether the page is needed,** before the flash
    plan is fixed: a smoke firmware on the user's micro:bit (as M9's
    step 1 ran one on an S3) checks whether no-init RAM with its check
    word survives a watchdog reset on this chip. If it does, the record
    stays in RAM as on the other ports and the plan has no crash-log
    page (D4's L = 0); the product specification promises nothing, so
    the check repeats in step 4's tier-2 run.
  - The `GPREGRET` tag also tells the firmware's own resets apart from
    outside ones. A serial break, the reset button (wired to the
    interface MCU) and probe-rs all reset through the debug port, which
    sets the same `SREQ` flag.
  - The mapping to `port_common::safeboot` is in `nrf-logic`.
- **Stack overflow.**
  - The MPU guard raises a fault, and the handler (on the handler
    stack) records it as above.
  - If the fault escalates, the core locks up. That resets the chip at
    once (`RESETREAS.LOCKUP`), unless the debug interface is on, in
    which case the watchdog ends it.
  - Every reset the harness makes goes through the debug port (D3),
    which may leave the debug interface on. So the port reports
    `DHCSR.C_DEBUGEN` in `INFO`, and step 4's overflow test expects the
    lockup reset when it is off and the watchdog reset when it is on.
    UNVERIFIED: which of the two a break-reset micro:bit shows (step 1's
    smoke firmware, then step 4).
  - All three outcomes map to "crashed" in safe boot.
- **MMIO** (ADR 0011): none while the board drops `mmio` (Decision 4,
  ADR 0021 D5): it refuses a `?mmio` image at load and install, so the
  chip table has no MMIO allow-list. If the maintainer keeps `mmio` here
  (its ~5.5 KB, ADR 0021 D5, comes off D4's credits), `nrf-logic`
  gains an allow-list of the nRF52833's peripherals and `?mmio` names
  the chip `nrf52833`.
- **Num:** `f64` in software, as on the M33 (single-precision FPU);
  `num_*_us` recorded in `[hw.microbit-v2]`.

## D8. Tests

- **Tier 0:** `nrf-logic`'s unit tests in `just test-host`:
  - board definition, pin names (bare numbers stay unnamed) and
    refusals;
  - the flash plan, the store under `SimFlash`'s NVMC rules, and the
    crash log;
  - the receive buffer against the line rate;
  - reset-reason and crash-record mapping;
  - the clock choice and the watchdog constant;
  - the `mmio` refusal: `HELLO`'s feature bits without `mmio`.
- **Tier 1:** QEMU has no nRF52833 machine (its `microbit` is the v1's
  nRF51). `ports/qemu` gains an ARMv7E-M lane on `mps2-an386`
  (Cortex-M4):
  - thumbv7em code with the micro:bit's RAM split and flash limit,
    tethered-only;
  - its memory map and start-up in an `arch` module, as
    `ports/qemu-esp` did for RISC-V; the UART and timers are CMSDK
    devices as on the AN505, at other addresses;
  - the build-time check of at least 64 KiB of GC heap becomes a
    per-board minimum (D5).

  **Why a new machine,** when the v6m lane runs ARMv6-M code on the
  AN505's M33 (`tools/run-qemu` 104-107): the AN505 lane guards its
  stacks with the ARMv8-M stack limits (`MSPLIM`/`PSPLIM`,
  `ports/qemu/src/fault.rs` 11-12) as stand-ins, which an M4 does not
  have. On `mps2-an386` the lane guards its thread stack with a PMSAv7
  MPU region, the micro:bit's own mechanism (the region arithmetic
  shared from `nrf-logic`), and a real M4 core rejects any ARMv8-M-only
  instruction that slips into Thumb-2 code. If the new machine costs
  more than it finds, the fallback is v7em code on the AN505, as the v6m
  lane does, with the stack limits standing in.

  It is ADR 0021 D7's class M lane, built here (step 3), not in M12,
  with `[qemu]` (suffix `-v7em`, including `stack-peak-v7em` and
  `rust-heap-idle-v7em`), `[ram]` and `[flash]` budgets for the v7em
  code. M12 checks class M's limits on the host only (ADR 0021 D6: a
  tier-0 `t/spec` run with class M's Rust-heap and GC-heap limits); this
  lane runs `t/spec` under the same limits on the micro:bit's split, with
  its 8 KiB image limit, and ADR 0021 D3's word-for-word test.
  - **The word-for-word test does not fit the micro:bit's split.** Its
    `boot-check` build builds the boot heap at run time, which needs
    the boot heap in use today, 60,560 B (`budgets.toml`'s ADR 0015
    step 3 note on the v6m lane), against the 53,488 B of GC heap D5
    estimates (62,704 B at most, with a 20 KiB stack the rule rules
    out). So the lane runs it in a separate `boot-check` build of its
    firmware, with the micro:bit's features and v7em code, whose
    run-time build uses a scratch arena in RAM the machine has beyond
    the micro:bit's 128 KiB (QEMU's `mps2-an386` has 4 MiB of SSRAM at
    0x2000_0000, `hw/arm/mps2.c`; step 3 confirms the map). The test
    checks the compiler and the layout, which that build shares; the
    split is what the lane's `t/spec` run checks, and its budgeted
    firmware links neither `boot-check` nor the arena. For the same
    reason tier 2 on the micro:bit skips `tools/run-hw`'s `boot-check`
    step (ADR 0021 D1): its board definition says the step does not
    fit, and the run lists it as an expected skip.
- **Tier 2:** `just test-hw` on the user's micro:bit v2, under a
  per-board lock:
  - board selection by DAPLink's USB serial number in
    `runners.local.toml`;
  - **the expected skips** (`t/hw/expected-skips.txt`): chip-specific
    files and the GC heap thresholds (`gc-free`) the board cannot meet,
    and the files that need a feature this board drops (ADR 0021 D5).
    The board is tethered-only, so no board-compiler transcripts run
    there at all (`expected-skips.txt` 5-7; `tools/run-hw` 1662-1664:
    programs are compiled on the host, so `max-depth` tags do not
    apply);
  - every board definition `tools/run-hw` runs, emulated ones included,
    gets its entries in the step that first runs it, and a new file
    tagged `chip nrf52833` (or with a feature tag) gets entries for
    every other board and variant (`-tethered`, `-psram`, the QEMU
    boards) in the same commit, since a missing entry fails a runner
    check (as the PaperS3's tethered run found, ADR 0018 step 10);
  - `examples/blink.raku` installed and autorun;
  - a deliberate stack overflow and a panic each end in a reset that
    safe boot reports (D7), and a hang in Rust code reaches safe boot
    through the crash log;
  - `now` checked against the host;
  - `[ram]`, `[flash]`, `[hw.microbit-v2]` (with the board's stack
    peak, D5) and `[gc.microbit-v2]` recorded.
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

All of it waits for the maintainer's go-ahead (Status).

M13a ("built and emulated"):

0. **After ADR 0021's D1, D4 and D6** (M12). Without them the board
   does not boot (Context). M12 ends with the host's `t/spec` run under
   class M's limits; it does not need this ADR's lane, which step 3
   builds.
1. **`nrf-logic`, the target in `just check`, the board-model and
   flash-plan additions** (D2, D4, D6), in the root workspace.
   `SimFlash`'s NVMC mode; the crash log's rules; `edges_since` moved to
   `port-common`. A smoke firmware on the micro:bit: whether no-init RAM
   survives a watchdog reset, and the debug interface's state after a
   break reset (D7).
   - Exit: tier 0 green; the core crates build for v7em; the crash-log
     page decided.
2. **`ports/nrf` built and linked:** D1, D4, D5, D7, with
   `tools/build-nrf` and its size check.
   - It starts by linking a minimal firmware (runtime, UART transport,
     prelude, boot section) and fixes the slot size from it (D4).
   - Exit: the firmware fits its pages with D4's headroom, or the
     headroom the maintainer chose; the slot size fixed (by D4's rule,
     or the maintainer's choice when 24 KiB slots miss it); `[flash]`
     and the ELF's `[ram]` keys recorded, with the estimate's 29 KiB
     stack (D5).
3. **The `mps2-an386` lane** (D8), ADR 0021 D7's class M lane.
   - Exit: `just test-qemu` runs it with its budgets (class M's
     `[qemu]`, `[ram]` and `[flash]` keys for v7em code);
     `stack-peak-v7em` and `rust-heap-idle-v7em` measured, and the
     thread stack, the idle figure and the lane's 56 KiB GC-heap
     minimum set from them (D5), or, when the stack rule and the
     minimum do not both hold (as the estimate expects), the
     maintainer's Decision 8 taken and recorded; the lane runs `t/spec`
     under the micro:bit's limits, and the files that need more are
     listed with their tags and expected skips (the first entries for
     a board without a feature, ADR 0021 D5); ADR 0021 D3's
     word-for-word test passes on the lane's `boot-check` build (D8).
     ADR 0021 step 4 moved these here from M12.

M13b ("on silicon"):

4. **On the board:**
   - console and tether at the measured line speed;
   - install and run, flashing through probe-rs, the break reset,
     `--board auto`;
   - the watchdog's survival of a drag-and-drop, and step 1's RAM and
     debug-interface answers again (D7);
   - the board's own stack peak (`INFO` `stack-peak`), and the thread
     stack checked against it (D5);
   - then `just test-hw` with the expected skips, safe boot, the clock
     check, the loop placement and the budgets.
   - Exit: D8's tier-2 list.
5. **Docs:**
   - docs/board.md: the board, the drag-and-drop erase, the inherited
     watchdog, pin numbers against names, output lost with no host;
   - docs/testing.md;
   - AGENTS.md's crate table and targets;
   - ADR 0019's board list;
   - PROFILE.md: no change expected beyond ADR 0021 D5's per-board
     features.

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
- **A port-owned GPIOTE handler that stamps in the interrupt** (this
  ADR's first version): a third edge design beside rp2's and ESP's, with
  no lost-edge rule and latencies that would not compare, and eight
  `IN` channels as a hard limit. See D7.
- **`txdrain`'s drop policy on the UART:** it never triggers there.
  See D3.

## Consequences

- **A third firmware port** and a sixth target in `rust-toolchain.toml`.
  `just check` grows by the v7em builds, and `just test-qemu` by one
  lane.
- **The board model gains** a matrix LED, named extra pins and an
  optional prefix scheme, which later boards with buttons can reuse.
  Boards get a line speed and a per-board Rust-heap idle figure.
- **The flash plan gains** an in-firmware prelude and a reserved last
  page.
- **Class M has a real board,** and tier 2 a non-USB transport (a UART
  behind DAPLink) whose speed shows in tethered run times.
- **A drag-and-drop update erases the installed program,** and other
  firmware flashed after MicroRaku takes one watchdog reset.
- **Programs are small:** 24 KiB slots at most on today's estimate,
  and those only with credits not yet measured; 20 or 16 KiB if the
  maintainer takes that lever (D4).
- **The GC heap is small too:** ≈ 52 KiB on the estimate (53,488 B),
  under class M's 56 KiB floor unless the measured stack peak is lower
  than the estimate's (D5, Decision 8).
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
- The slot size (D4): 24 KiB only if the measured firmware is ≈ 1-6 KB
  under the estimate (without a crash-log page), else the maintainer's
  choice among 20 or 16 KiB slots, ADR 0021's levers and less headroom;
  and how much M10-M12 add to the firmware before M13.
- The thread stack (D5): 29 KiB on the estimate, which leaves the GC
  heap 3,856 B under its 56 KiB minimum; the minimum holds only if
  `stack-peak-v7em` is at most 16,341 B. Step 3 measures it, and
  Decision 8 is the fallback.
- Whether no-init RAM survives a watchdog reset on the nRF52833, which
  would make the crash-log page unnecessary (D7; step 1 answers it).
- Whether a break-reset micro:bit leaves its debug interface on (D7).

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
| c1 H2: two header sectors and the boot section leave tiny slots | high | the fixed plan in D4 with two 32 KiB slots; the build checks the firmware's 110 pages (revised by the second review: 24 or 28 KiB slots, fixed in step 2) |
| c1 H3: `TEST0` and `TEST1` must stay unconnected | high | D6 |
| c0 M1: the `gpiote` feature defines the GPIOTE interrupt | medium | the feature is dropped; the port owns the interrupt (D1, D7) (reversed by the second review: the feature is kept, with an edge task per pin) |
| c0 M2: an erase halts the CPU for up to 87.5 ms | medium | partial erase in ≤ 10 ms chunks; the receive buffer sized for it (D4) |
| c0 M3: whole-word writes, at most two per word | medium | padding; `SimFlash`'s NVMC mode (D4) |
| c0 M4: every outside reset is a soft reset; the WDT survives it | medium | the `GPREGRET` tag; one WDT configuration; `HaltConfig::Pause` (D7) |
| c0 M5: the interface MCU shares the internal I2C | medium | P0.08, P0.16 and P0.25 refused (D6) |
| c1 M1: the host never sets a line speed | medium | the board definition's rate, set with `cfsetspeed` (D3) |
| c1 M2: a tier-1 ARMv7E-M lane and a two-stage exit | medium | the `mps2-an386` lane; M13a and M13b |
| c1 M3: `board-names.raku`, the `gc-free` thresholds, `max-depth 32` | medium | D6 and D8 (corrected by the second review) |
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
| c1 L1: `Led::gpios()`, the pseudo-pin id, an empty prefix | low | D6 (the empty prefix replaced by an optional scheme in the second review) |
| c1 L5: the order is ADR 0020 D1, then ADR 0021, then this port | low | M11, M12, M13 |

### Accepted in part

| Finding | Change |
| --- | --- |
| c0 M1's alternative of stamping by PPI capture, and PORT events past eight channels | kept as later work. ~~The first version stamps in the handler, as every other port does, so latency figures compare~~: wrong, no port stamps in a handler (second review). The PORT event is now the plan (D7); PPI capture stays later work |
| c0 M4's suggestion to keep probe-rs for resets | the serial break replaces it (Rejected). probe-rs stays for flashing in `tools/run-hw` |

### Added by the reviser

- **The firmware limit feeds back into ADR 0021 D7.** Its class M flash
  target is this plan's firmware pages: 110 (450,560 B) in the first
  version; after the second review, 111-114 pages (454,656-466,944 B)
  for 28 or 24 KiB slots, with or without a crash-log page, fixed in
  step 2 (D4). After its second round, the firmware must also leave
  8 KiB of headroom in them, and 20 or 16 KiB slots (115-118 pages)
  are a lever if 24 KiB slots do not.

### Second review (PR #1, 2026-12-04)

The PR's review checked the ADR against the code at current main
(`port_common::layout`, `board`, `safeboot`, `txdrain`, the rp2 and ESP
pin and console modules, `tools/run-hw`, `tools/run-qemu`,
`t/hw/expected-skips.txt`, `budgets.toml`) and against DAPLink's and
embassy-nrf 0.11.0's sources. The reviser re-checked each finding
there, and DAPLink's `board_id.h`, `microbitv2.c` and
`target_reset_nrf52.c` and embassy-nrf's `gpiote.rs` on the web.

| Finding | Severity | Change, or why not |
| --- | --- | --- |
| adr0020-8, adr0021-user-decision (the Status) | major | Status: accepted as a design, M13 starts only with the maintainer's go-ahead; "Decisions for the maintainer" lists the seven user-visible choices |
| adr0022-flash-budget-over | major | D4: the estimate is over 110 pages; with ADR 0021 D7's revised sum (≈ 454-456 KB plus 4-8 KB of new code) 32 KiB slots are out and 24 KiB slots likely; a table of firmware pages per slot size; step 2 links a minimal firmware first and fixes the slot size (32/28/24 KiB) with 8 KiB of headroom before the first release; slot size listed for the maintainer |
| adr0022-flashplan-no-prelude-region | major | D4: the prelude blob and the boot section live inside the firmware, as on ESP; `FlashPlan` gains an empty prelude region and a reserved last region, listed in the header's amendments and D1; the table follows `FlashPlan`'s order |
| adr0022-wdt-crash-word-no-home | major | D7: the count across watchdog resets lives in a crash-log page at the end of flash (D4's table), append-only words with an erase rule; step 1's smoke firmware decides, before the plan is fixed, whether no-init RAM survives a watchdog reset and the page can be left out |
| adr0022-txdrain-not-applicable, INT-6 | major, minor | D3: the UART console is always connected and paced at the line rate, `txdrain` at most a ring, DAPLink's drops uncounted, as `esp32c3-qemu`'s UART0 and ADR 0023 D7; one line-speed field shared with ADR 0023; RX overruns counted; Rejected gains the drop policy |
| adr0022-edge-isr-wrong-precedent | major | D1, D7: the `gpiote` feature is kept, and an edge task per pin awaits embassy-nrf's PORT event, as rp2 and ESP do; the level rule (`edges_since`, moved to `port-common`) and the shared re-arm budget handle lost and merged edges; no eight-channel limit; the port-owned handler rejected |
| adr0022-empty-prefix-names | minor | D6: the prefix scheme becomes `Option<(prefix, last)>`; `TEST` pins checked against the chip's GPIOs; a test keeps bare numbers unnamed |
| adr0022-rust-heap-idle-global | minor | D5: the idle figure is per board (as ADR 0021 D6 now decides), measured on the v7em lane; until then the plan uses 12,973 B (Rust heap 37,549 B, GC heap ≈ 58 KB with a 20 KiB stack); the lane's minimum set from the measured split, never below 56 KiB (ADR 0021 D7's class M floor). Restated in round 3: 48,707 B with the global idle and the 29 KiB stack; the minimum set in step 3 |
| adr0022-thread-stack-thin | minor | D5: 20 KiB (ESTIMATE, as ADR 0021 D6) until step 3 records `stack-peak-v7em`; the thread stack holds that peak plus the board's `stack_margin`, named as 2 KiB (it sets the VM's run-time stack floor, `board_runtime::stackfloor`, so the verifier's note that it is only the compiler's was checked and is wrong); the GC heap restated as ≈ 62 KB. Superseded in round 3: 29 KiB and 53,488 B (D5) |
| adr0022-tier1-machine | minor | D8: the rationale for `mps2-an386` (the M4's PMSAv7 MPU guard instead of the AN505's ARMv8-M stack-limit stand-ins, a core that rejects ARMv8-M instructions), with the AN505 as the fallback |
| adr0022-test-harness-statements | minor | D6: `t/spec/board-names.raku` is rp2-only and stays so; names are tested in `nrf-logic`. D8: tethered-only, so no board-compiler transcripts run and `max-depth` does not apply to programs |
| adr0022-board-id-9903 | minor | Context table and D3: DAPLink's default 9903 accepted too; `HELLO` settles the rest |
| adr0022-wdt-and-daplink-resets | minor | D3: DAPLink resets by CTRL-AP or `SYSRESETREQ`. D7: the WDT configuration a frozen constant, `try_new`'s refusal handled (`wdt-inherited`), other firmware's one watchdog reset in docs/board.md (UNVERIFIED), the lockup test keyed to `DHCSR.C_DEBUGEN` and UNVERIFIED until step 4 |
| adr0022-rx-buffer-vs-rate | minor | D4: each RX half holds twice one chunk's bytes at the board's rate, checked in `nrf-logic` |
| INT-9 | minor | D8: expected-skip entries for the micro:bit, and for every other board and variant when a file gains a `chip nrf52833` or feature tag, in the same commit |
| r2: adr0022 headroom rule (major) | major | D4: a column with the largest firmware that leaves 8 KiB of headroom per slot size, and a 20 KiB row. By that rule 28 KiB needs ≈ 9-14 KB less than the estimate and 24 KiB ≈ 1-6 KB less (≈ 5-10 KB with a crash-log page), so 24 KiB is no longer called "likely": it needs the unmeasured credits, else step 2 stops for the maintainer's choice (20 or 16 KiB slots, ADR 0021's levers, less headroom). Decision 3, the D4 row, step 2's exit, the Open questions, the Consequences and "Added by the reviser" say so; the rule now names 28 and 24 KiB only (32 KiB is out) |
| r2: the flash sum mis-added (adr0022, adr0021) | minor | D4 shows the sum: 446.6 + 51.1 = 497.7; + 2-3 = 499.7-500.7; − 23 = 476.7-477.7; − 21 = 455.7-456.7 KB before new code, ≈ 460-465 KB with 4-8 KB of code (not ≈ 454-456 and ≈ 458-464). The same numbers belong in ADR 0021 D7 |
| r2: `mmio` dropped but still planned | medium | the board drops `mmio` (Decision 4, D4's ~21 KB credit kept): D1's chip table has no MMIO allow-list, D7 says the board refuses a `?mmio` image and names the allow-list only for the case the maintainer keeps `mmio` (its ~5.5 KB, ADR 0021 D5's recheck without `NCOERCE`, off the credit), D8's tier 0 tests the refusal instead of an allow-list |
| r2: `stack_margin` "as the Picos'" | minor | D5: 2 KiB as the Pico's; the Pico 2's is 6 KiB (`rp2-logic` `boards.rs` 233, 299). The row adr0022-thread-stack-thin above said "as the Picos'" too |
| r2: the stack rule leaves out board code | minor | D5: the rule is `stack-peak-v7em` + an extra term + `stack_margin`, as `esp-logic` checks (`boards.rs` 952): `BOARD_STACK_EXTRA` (7,211 B) until step 4 measures the board's own painted run-path peak (a new `INFO` `stack-peak`, in `[hw.microbit-v2]`). The run-path figures restated (ADR 0014's 14,008 B M33 and 15,648 B v6m; today's lanes, every program: `stack-peak-v6m` 22,052 B, `stack-peak-rv32` 16,244 B), with an ESTIMATE of 22-29 KiB (GC heap 60,656-53,488 B), and step 3 stops for the maintainer if the stack and the 56 KiB GC-heap minimum cannot both hold. The 16 KiB case is gone: no lane's peak plus the margin fits it |
| r2: two crash counts | minor | D7: with the crash-log page the count lives in flash alone; every crash (a tagged `SYSRESETREQ`, `DOG`, `LOCKUP`) appends a crash word, and a clear word is written when `safeboot` clears or restarts the count. The RAM record keeps only the cause, so nothing is merged |
| r2: class M's definition, "as on ESP" | minor | Context: ADR 0021 D7's lowest-class rule with contiguous bounds. D4: the blob in `.rodata` as today's ESP port does; ADR 0021 D1 moves ESP's to `mr_prelude` |
| r2: ADR 0023's line-speed field | minor | D3: this ADR defines the field and the `cfsetspeed` change, which ADR 0023 (proposed) can reuse; it no longer says ADR 0023 uses them |
| r2: M12 needs M13's lane (INT, adr0021) | minor | as ADR 0021 D6 decides: M12 runs `t/spec` on the host under class M's limits; the `mps2-an386` lane, its `t/spec` run under the micro:bit's limits, class M's lane budgets, the word-for-word test there and class M's stack and idle figure are this ADR's step 3 (M13a), as ADR 0021 step 4 states. D8, step 0 and step 3's exit say so |
| r2: Decision 2 overstated | nit | a computer is needed to compile and install every program and to run every REPL line; an installed program runs on its own |
| r3: the stack rule and the 56 KiB GC-heap minimum conflict on the ADR's own estimate, unsaid | major | one budget with ADR 0021 D7 (D5's table, in bytes): the thread stack is the rule on the estimate, 19,742 + 7,211 + 2,048 = 29,001 B, so 29 KiB, from the start (`BOARD_STACK_EXTRA` = 7,211 B checked in `esp-logic` `boards.rs` 358, 952; the Pico's `stack_margin` 2 KiB in `rp2-logic` `boards.rs` 299); the GC heap is 131,072 − 10,000 − 29,696 − 5,120 − 32,768 = 53,488 B, 3,856 B under 57,344 B, and the ADR says the plan does not fit on the estimate. A second table gives 20, 22, 25 and 29 KiB with both idle figures (the global idle's 55,875 B and 48,707 B included); the floor holds only with a peak ≤ 25,600 − 9,259 = 16,341 B. The stop is Decision 8 (new), with its options; step 3 sets the minimum (no longer step 2), step 2 records `[ram]` with 29 KiB; the D5 row, the Open questions and the Consequences say so; the "without ADR 0021 D6" figures recomputed at 29 KiB (24,131 B, 37,104 B) |
| r3: the word-for-word test on the class M lane does not fit its RAM | major | the run-time build needs the 60,560 B boot heap in use, against 53,488 B (62,704 B at most). D8: the lane runs the test in a separate `boot-check` build with the micro:bit's features and v7em code and a scratch arena beyond the 128 KiB (`mps2-an386`'s SSRAM, map confirmed in step 3); the budgeted firmware links neither. Step 3's exit says so |
| r3: the options for a slot miss differ by place; step 2's exit cannot be met with less headroom | minor | Decision 3, D4, the Open questions and the Consequences all list 20 or 16 KiB slots, ADR 0021's levers and less headroom; D4's table gains a 16 KiB row (117/118 pages, 471,040/475,136 B with headroom); step 2's exit reads "with D4's headroom, or the headroom the maintainer chose"; `docs/milestones.md`'s M13 row follows |
| r3: "with L = 1 only at the low end" for 20 KiB slots | minor | D4: with L = 1 unless the new code passes ≈ 6-7 KB of its 4-8 KB (462.8 − 456.7 = 6.1 up to 462.8 − 455.7 = 7.1 KB) |
| r3: D5's GC-heap range left out the global-idle cases | minor | D5's second table gives them (57,923, 55,875, 52,803 and 48,707 B) |
| r3: M13a "built and emulated" needs the board for the smoke firmware | minor | the header says M13a needs the board once, for step 1's smoke firmware; the M13 row says so |
