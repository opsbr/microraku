# ADR 0023: a Renesas RA port

Status: Proposed (2026-12-04; revised after review the same day;
renumbered the same day from ADR 0020 and M11, which PR #1's ADRs
0020-0022 and milestones M11-M14 had taken). It
**proposes** a milestone **M15 "Renesas RA"**. Whether M15 is approved
and where it goes (after M10 Distribution, ADR 0019, after or among PR
#1's M11-M14, or interleaved with M10) is the user's decision (open
question 7): the standing go-ahead
covers the approved plan only up to M10. Until that decision, nothing
here starts except, if the user allows it, step 1 of the plan (a
measurement in a throwaway worktree with its own toolchain, no
repository change). It does not change M9 (ADR 0018) or M10. When
accepted and implemented it amends the following. These are proposals
made here and edited in when the code lands, not before:

* **ADR 0006** (ports and runners): a new port workspace `ports/ra` with
  its logic crate `ports/ra/logic` (`ra-logic`); a `probe-rs` runner
  for RA boards in `tools/run-hw` (the runner exists; the chip comes
  from the board definition, as ADR 0014 D8 item 5 made it). An RA
  board is identified by **two** USB serials: the J-Link OB's for
  probe-rs and the external USB-UART's for the console tty (D7). **No
  new tier-1 lane** (D14).
* **AGENTS.md**, in step 2 with the crates: two crate-table rows
  (`ra-logic`, may depend on `hal`, `port-common` and `rp2-logic`, the
  last for the MMIO rule engine, D13; `microraku-ra`, may depend on
  `board-runtime`, `port-common`, `ra-logic`, `rp2-logic` (the
  chip-free timer table, edge budget and byte rings, as `ports/esp`),
  `hal`, `vm-core`, and the Cortex-M and Embassy crates already in the
  tree); `just check`'s line for `ports/ra`; `xtask` and `port-host`
  gain `ra-logic` by path, as they have `rp2-logic` and `esp-logic`.
  The `ports/qemu` row does not change (D14 adds no lane).
* **`rust-toolchain.toml` targets and the core crates' target list**
  (AGENTS.md "must build for", the justfile's `embedded_targets`): **no
  change for M15's boards**. They use `thumbv8m.main-none-eabihf`, a
  target already pinned and checked. `thumbv7em-none-eabihf` joins both
  lists only if a `thumbv7em` firmware enters the repository (D5: the
  optional RA4M1 smoke firmware of D2, or a later Cortex-M4 RA board),
  and then in the same change as that firmware (step 3 lists it).
* **`HELLO`'s chip names** (ADR 0014 D7, ADR 0018): `ra6m5` (and
  `ra6e1` if that board is bought, D3), in `tether::front`'s list and
  `port-host`'s `--compile --chip`, in step 2. Never `ra4m1`: no VM
  runs there (D1).
* **`port_common::layout`**: a flash plan for 2 MiB RA6 code flash
  (D8).
* **`port_common::board`** (ADR 0018 D3's run-time `BoardDef`; D13):
  `Led`'s `gpio`, `PinName::Gpio`, `Pins::last` and `Pins::test` widen
  from `u8` to `u16` (`hal::PinId`). `RunTime::pin` gains a second
  naming rule for RA boards: `P` + a port character (`0`-`9`, `A`, `B`)
  + a two-digit bit, leading zero required (`P006`, `P411`, `PA08`).
  The header-name alias table ADR 0018 step 6 left open is settled here
  too: a `&'static [(&str, u16)]` of board names (`D0`-`D13`, `A0`-`A5`).
  ADR 0019 deferred the board blob whose schema `RunTime` is, so no
  shipped format changes.
* **`port_common::flash` and ADR 0010's program store** (D8): the
  `Flash` trait gains a **minimum program unit** (`program_unit()`, 1
  on NOR) and, for units above 1, the rule "each aligned unit is
  programmed at most once per erase, and whole". The store pads its
  header record to the unit, and its slot writer combines chunks into
  whole units (a buffer of at most 128 B). The store's power-cut tests
  run again on a `SimFlash` with 128-byte ECC units.
* **`port_common::safeboot`**: no change. D12 maps every RA reset flag
  onto an existing `ResetKind`.
* **ADR 0019**: **no change by M15.** RA boards do not join its release
  matrix until a later amendment of ADR 0019, triggered by M15b closing.
  That amendment needs, at least: an artifact format (ELF or Intel hex
  plus the prelude region), `microraku flash` through probe-rs (an
  external tool, like espflash), `doctor` and udev entries for the
  J-Link OB (`1366:xxxx`) and the USB-UART, the manifest's `usb` section
  for a console that is not ours, `--board auto` probing (D7), and a
  row in D13's "who verifies what".

The bytecode format, the value tags, the tether protocol (1),
PROFILE.md and the one-VM-build-id-per-checkout rule (ADR 0014 D6) do
not change. Num stays f64. **No new crates.io dependency** (D6). One
new host tool outside the flake, Renesas Flash Programmer's `rfp-cli`
(D5), for the RA6M5's initial setup and recovery, as SEGGER's tools are
for probes.

## Context

The user asked: "plan to support renesas". The board the user owns is
an **Arduino Uno R4 WiFi** (ABX00087). It has a Renesas **RA4M1**
(R7FA4M1AB3CFM: Arm Cortex-M4F at 48 MHz, 256 KB code flash, 8 KB data
flash, 32 KB SRAM) and an **ESP32-S3-MINI-1-N8**, which is the board's
USB bridge, CMSIS-DAP probe and Wi-Fi module.

This ADR first has to answer, with numbers: **can today's MicroRaku run
on the RA4M1's 32 KB of SRAM and 256 KB of code flash at all?** If not,
which plan applies:

* (a) a large-RAM RA part (such as the RA6M5) as the primary target,
  with the RA4M1 later or never;
* (b) a redesign that makes 32 KB viable, and what that costs;
* (c) both, staged.

D1 answers: **(a)**, and the RA4M1 never under this design. The rest of
the ADR plans the port that follows from that answer, in the shape of
ADR 0014 (`ports/rp2`) and ADR 0018 (`ports/esp`).

**The Uno R4 WiFi is the only Renesas board owned, and nothing in this
ADR ran on any Renesas chip.** No code was written or built for a
Renesas part. Labels, as in ADRs 0014-0018:

* **measured**: built, run or read out of a tool, here or in the
  research notes, with the date;
* **read**: from a source named in the row;
* **ESTIMATE**: arithmetic on measured or read inputs, or a stated
  assumption;
* **UNVERIFIED**: not checked; a fact from memory or one secondary
  source, or behaviour no one has run.

Evidence:

* Four research notes, 2026-12-04, handed to this ADR's author and not
  in the repository. Each row below names the note and its primary
  source.
  * The **chip note**: the RA4M1 and the Uno R4 boards. Sources: the
    RA4M1 hardware manual R01UH0887EJ0110 Rev.1.10, the datasheet
    R01DS0355, the FSP's `bsp_feature.h`, ArduinoCore-renesas at
    41f6ac1, `arduino-renesas-bootloader`, `uno-r4-wifi-usb-bridge`,
    the ABX00087 datasheet and schematic.
  * The **Rust note**: toolchain, PACs, HALs, Embassy, MicroPython's
    `renesas-ra` port, QEMU.
  * The **fit note**: MicroRaku's flash and RAM against the RA4M1, from
    the repo's ELFs and `budgets.toml`.
  * The **family note**: the RA family, Rust targets, flash
    controllers, boards and prices.
* Measured for this ADR, 2026-12-04, in the default dev shell, with no
  build:
  * `probe-rs chip info` (probe-rs 0.32.0, the flake's);
  * `qemu-system-arm -M help` (QEMU 11.1.2, the flake's);
  * the host VM's boot heap (`target/debug/microraku --stats -e 'say 1'`).
* Read in review (2026-12-04, see Review):
  * the FSP's `ra/fsp/src/bsp/mcu/ra6m5/bsp_feature.h` (master);
  * Zephyr's `boards/renesas/ek_ra6m5/` (`ek_ra6m5.dts`, its pinctrl
    file, `doc/index.rst`);
  * the crates.io API for `ra-hal`;
  * critic c0 read the EK-RA6M5 v1 User's Manual R20UT4829EG0100
    Rev.1.00 (cited as **EK UM**, not re-read by the reviser).

Constraints, as in ADRs 0014 and 0018:

* Core crates stay `no_std`, stable, target-neutral and free of chip
  HALs.
* No new dependency crate without an ADR.
* Every image is verified before it runs.
* The host REPL, the board's standalone REPL and the tethered REPL
  print the same transcripts (`t/repl`).
* Boards differ in values, never in global names (one VM build id per
  checkout).
* The Picos and the ESP boards must not regress.

## Measurements this ADR relies on

| Item | Value | Basis |
| --- | --- | --- |
| RA4M1 memory | Code flash 262,144 B at `0x0`. SRAM 32,768 B at `0x2000_0000`-`0x2000_8000`, one block: the lower 16 KB has ECC (off after reset), the upper 16 KB has parity. Data flash 8 KiB at `0x4010_0000`. Config area `0x0101_0000`-`0x0101_0034`. Core Armv7E-M | measured here: `probe-rs chip info R7FA4M1AB`, which lists NVM `0x0`-`0x40000` as one region; read: UM Table 43.1 p.1234, §43.2.3 (chip note) |
| RA4M1 core | Cortex-M4 with FPv4-SP (single precision only), 48 MHz. Arduino builds with `-mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard` and `F_CPU=48000000`. Rust target `thumbv7em-none-eabihf` | read: UM Features p.49, Table 1.14 p.59; ArduinoCore-renesas `boards.txt` (chip note) |
| RA4M1 flash | Code flash: 2 KB erase blocks, 8-byte program unit, **1,000 P/E cycles** minimum. It cannot be read while it is being programmed or erased, so the writer runs from SRAM, with the vectors off code flash and no NMI. Data flash: 1 KB blocks, 1-byte unit, 100,000 cycles, background operation; Arduino's EEPROM emulation lives there | read: UM Table 44.1 p.1245, §44.13 Table 44.12; datasheet R01DS0355 Tables 2.69/2.70 (chip note) |
| RA4M1 option-setting memory | `OFS0` at `0x400`, `OFS1` at `0x404`, the security MPU at `0x408`-`0x43B`, all **inside code flash**. Both shipped Uno R4 bootloaders set `OFS0 = 0xFFFF_FFFF` (IWDT off, WDT in register-start mode) and `OFS1 = 0xFFFF_CEDF` (HOCO 48 MHz, LVD0 reset off). No ID-code protection | read: UM §6.1-6.2.2; measured by the chip note: a hexdump of `dfu_wifi.hex` and `dfu_minima.hex` |
| Uno R4 flash layout | Arduino bootloader at `0x0000`-`0x3FFF` (16 KiB). A sketch's vector table at `0x4000`. That leaves 245,760 B for an app (ESTIMATE: arithmetic). The bootloader waits ≈ 500 ms for a double tap, then starts the app if the word at `0x4000` looks like an SRAM stack pointer. Its bossa path adds the sketch offset to every write | read: ArduinoCore-renesas `variants/UNOWIFIR4/memory_regions.ld`, `arduino-renesas-bootloader` `src/main.c`, `bossa.c` (chip note, critic c0) |
| Uno R4 WiFi USB path | The USB-C goes to the ESP32-S3's native USB by default. The bridge firmware enumerates as `2341:1002` "UNO WiFi R4 CMSIS-DAP" with two functions: one CDC port, bridged to the RA4M1's SCI9 (P109/P110) at the host's baud rate; and a CMSIS-DAP v2 SWD probe with the RA4M1's RES and MD lines. Opening the port at 1200 baud double-resets the RA4M1 into the Arduino bootloader; **at 2400 baud it holds MD low** (ROM serial boot mode). DTR/RTS are not forwarded | read: `uno-r4-wifi-usb-bridge` `UNOR4USBBridge.ino`, `dap_config.h`; ABX00087 §6.2 (chip note) |
| Smallest MicroRaku firmware | Pico 2 tethered-only, Thumb-2 (`thumbv8m.main`, the nearest built target to the M4F): **446,596 B** with the prelude (the budget key). Its parts: `.text` 313,152 + `.rodata` 52,180 + `.data` 14,648 = 379,980 B of code, plus a 66,320 B prelude blob, which sums to 446,300 B. The 296 B between that sum and the key is not explained here (UNVERIFIED: alignment or section padding). It still contains RP2-only code (embassy-rp, the embassy-usb CDC stack, the Pico's USB descriptors) | measured by the fit note (`llvm-size -A`); budgets.toml `microraku_pico2_tethered_bytes`, `microraku_qemu_prelude_bytes` |
| Other firmware sizes | Pico tethered (`thumbv6m`) 463,540 B; VM-only suite firmware (M33: VM, builtins, HAL; no board runtime, tether or prelude) 365,836 B; Pico 2 full profile 728,168 B | read: budgets.toml `microraku_pico_tethered_bytes`, `vm_bytes_max`, `microraku_pico2_bytes` |
| Code by crate (Pico 2 tethered ELF) | `vm_core` 110,470 B, `builtins` 70,990, `board_runtime` 40,354, `core` 25,996, `embassy_executor` 10,862, `gc` 10,302, `bytecode` 7,942, `compiler_builtins` 7,098, `alloc` 6,338. The VM and its runtime support come to ≈ 239 KB of named symbols, plus ≈ 31 KB of anonymous `.rodata` | measured by the fit note (`llvm-nm -S`, summed by crate prefix) |
| Gateable features (lower bounds) | math 15.6 KB, coroutines/`react`/events 18.0 KB, MMIO 7.0 KB, `sprintf` 5.0 KB, GC telemetry 3.7 KB, constant natives 2.7 KB, f64 parsing 2.8 KB + a 10.4 KB table. Inlined costs from budgets.toml's comments: immortal store check +14.0 KB, image containers +9.0 KB, boxed Int64 ≈ 5 KB, lazy sweep +6.9 KB. Total: **≈ 90-120 KB at most** | measured by the fit note (symbol sums; inlined code not counted); budgets.toml `vm_bytes_max` comments |
| Firmware build settings | Already `lto = true`, `opt-level = "z"`, `codegen-units = 1`, `panic = "abort"` (the GC at 3, the port crate at `"s"`): no compiler flag has any saving left to give | read: `ports/rp2/Cargo.toml` `[profile.release]` |
| GC heap in use after boot | Host: **60,592 B** (2,150 allocations) after `say 1`. Without the prelude: 50,560 B (fit note). So the prelude's objects are ≈ 10 KB, and ≈ 50.5 KB are the VM's own classes and natives. Pico 2 `--info`: 62,384 B | measured here (`target/debug/microraku --stats -e 'say 1'`); fit note; task brief |
| The boot set | 1,801 objects, 49,808 B live after the prelude, plus 10,256 B of boot garbage below `boot_top`. In effect immortal, but **written to** (`Test`'s array; `add_method` on a builtin class is possible) | read: ADR 0015 (boot probe), ADR 0016 "Boot objects in flash (not decided here)" |
| Static RAM | Pico tethered 25,764 B, of which **15,880 B is the RAM-placed interpreter loop**. Pico 2 23,956 B (loop 14,072). The rest is mostly port buffers (Embassy task pools, USB rings) | read: budgets.toml `[ram]` `pico_tethered_static_bytes`, `pico_ram_code_bytes`, `pico2_static_bytes`; fit note (`llvm-nm`) |
| Rust heap | Idle after boot: 12,232 B (Pico 2, hardware); `RUST_HEAP_IDLE` = 12,973 B (contract figure). The contract is `Rust heap − idle − max_ram_image ≥ rust_heap_limit`, with `RUST_HEAP_LIMIT` = 32 KiB, a single global value that `validate()` requires every board to use. So the smallest Rust heap is 45,741 B with no RAM images, and 62,125 B with the Pico's 16 KiB | read: budgets.toml `pico2_rust_heap_idle_bytes`; `ports/common/src/board.rs` (`validate`, `check_rust_heap`); arithmetic |
| Stacks | Tethered run path peak: 16,448 B (M33, 70 programs). The Pico's tethered thread stack is 20 KiB, its full stack 32 KiB. The Pico 2's compile peak at `max_depth` 32 on hardware: 42,544 B | read: ADR 0014 Measurements and D3; ADR 0018 step 4 note |
| Prior art on the RA4M1 | MicroPython's `EK_RA4M1` board: 208 KB firmware, 12 KB ROMFS, 36 KB FAT. The `math` module, complex numbers and frozen modules are off ("MCU is tight on flash space"). The GC heap is what SRAM leaves over, ≈ 14-20 KB (ESTIMATE from its linker script). There is no Uno R4 board, and Arduino does not support MicroPython on the R4 | read: micropython `ports/renesas-ra/boards/EK_RA4M1/` (Rust note) |
| RA6M5 memory | Code flash 2 MiB at `0x0`. **SRAM 512 KiB contiguous at `0x2000_0000`-`0x2008_0000`**. Data flash 8 KiB at `0x0800_0000`. Option-setting memory `0x0100_A100`-`0x0100_A300` (**outside** code flash; probe-rs lists it as a "Generic" region with no flash algorithm). Core Armv8-M. Also a 1 KB standby SRAM, separate from SRAM0 (read, secondary: Renesas and DigiKey RA6M5 summaries) | measured here: `probe-rs chip info R7FA6M5BH`; read (critic c0) |
| RA6M5 core | Cortex-M33 with TrustZone, 200 MHz, single-precision FPU: the Pico 2's `thumbv8m.main-none-eabihf`. Device lifecycle management (DLM) and TrustZone are present | read: Renesas RA6M5 page, Zephyr's Portenta C33 page (family note, secondary); FSP `bsp_feature.h`: `BSP_FEATURE_TZ_HAS_DLM`, `_HAS_TRUSTZONE` (1) |
| RA6M5 flash geometry | Code flash: region 0 is 64 KiB of 8 KiB blocks (eight), then 32 KiB blocks; 128-byte program unit. Data flash: 64-byte blocks, 4-byte unit. FACI ("flash_hp") controller. Code-flash background operation exists **only in dual-bank mode**; in linear mode (the default, which `ports/ra` keeps) code flash cannot be read during program or erase. Endurance not read | read: FSP `bsp_feature.h` (`FLASH_HP_CF_REGION0_BLOCK_SIZE` 0x2000, `_REGION0_SIZE` 0x10000, `_REGION1_BLOCK_SIZE` 0x8000, `_CF_WRITE_SIZE` 128, `_DF_BLOCK_SIZE` 64, `_DF_WRITE_SIZE` 4); Mouser product summary (dual-bank BGO, critic c0) |
| RA6M5 timers and clocks | GPT channels 0-3 are 32-bit. The GPT prescaler (`GTCR.TPCS`) offers /1, /4, /16, /64, /256, /1024 only. SCI runs on **PCLKA**. 16 external `IRQn` channels. The IWDT runs at 15 kHz and has no register-start mode | read: FSP `bsp_feature.h` (`GPT_32BIT_CHANNEL_MASK` 0x0F, `GPT_CLOCK_DIVIDER_STEP_SIZE` 2 with values 7 and 9 invalid, `SCI_CLOCK` PCLKA, `ICU_IRQ_CHANNELS_MASK` 0xFFFF, `IWDT_CLOCK_FREQUENCY` 15000) |
| EK-RA6M5 | Part R7FA6M5BH3CFC; 24 MHz main crystal, PLL /3 ×25 = 200 MHz. On-board debugger: an S124 running SEGGER J-Link firmware, reaching the target **over SWD only; no virtual COM port is mentioned**. UARTs on headers: Pmod 2 J25-2/3 = P411 TXD0 / P410 RXD0 (SCI0); Arduino header J22-3/4 = P614 RXD7 / P613 TXD7 (SCI7). Zephyr's console: SCI0 at 115200 on P411/P410, which Renesas's notes reach through an external USB-UART. LED1 blue P006, LED2 green P007, LED3 red P008, active high. S1 on P005 (IRQ10-DS), S2 on P004 (IRQ9-DS), active low with pull-ups. Zephyr's `rfp` runner sets the TrustZone boundaries ("partition memory") before flashing, with jumper J6 fitted | read: EK UM §5.2.1 and its pin tables (critic c0); Zephyr `ek_ra6m5.dts`, `ek_ra6m5-pinctrl.dtsi` (`RA_PSEL_SCI_0, 4, 11` / `4, 10`), `doc/index.rst` (reviser) |
| probe-rs 0.32.0 RA targets | 80 `R7FA` chips, among them `R7FA4M1AB` (RA4M1 series) and `R7FA6M5AG/AH/BF/BG/BH` (RA6M5 series). RA6E1, RA6M4, RA8M1 and RA8E1 series are present, some with `_dual` bank-mode variants | measured here: `probe-rs chip list` |
| RA6E1 memory | `R7FA6E10F`: NVM 1 MiB, RAM 256 KiB, data flash 8 KiB at `0x0800_0000`, option-setting memory as the RA6M5's | measured in review: `probe-rs chip info R7FA6E10F` |
| QEMU and RA | No RA machine (upstream Renesas support is RX and SH4). Cortex-M machines here: `mps2-an386` (M4), `mps2-an500` (M7), `mps2-an505` (M33, `ports/qemu`), `mps3-an547` (M55) | measured here: `qemu-system-arm -M help`; family note |
| Rust targets | `thumbv7em-none-eabihf` is not in the pinned toolchain's sysroot (which has only the five targets of `rust-toolchain.toml`), though rustc 1.95.0 knows it. `thumbv8m.main-none-eabihf` enables only `+fp-armv8d16sp` | measured by the Rust and family notes (`rustc --print sysroot`, `--print target-spec-json`) |
| Rust RA HALs and PACs | ra-hal 0.3.0 and 0.3.1: Embassy, a USBFS `embassy-usb-driver`, GPT/AGT time drivers, no flash module; chips ra2a1/ra4l1/ra4m1/ra6m5/ra8m1; one maintainer; **LGPL-3.0-or-later**. ra-metapac 0.3.4-0.3.6: LGPL-3.0-or-later. ra-rs svd2rust PACs: MIT/Apache, but the generated SVD content carries Renesas terms that limit its use to Renesas products. No `embassy-ra` | read: crates.io API (ra-hal by the reviser; ra-metapac by critic c0); docs.rs, `github.com/ra-rs/ra` (Rust and family notes) |
| Embassy crates in the tree | `embassy-executor` 0.10.0 (`platform-cortex-m`, `executor-interrupt`), `embassy-time` 0.5.1, `embassy-sync` 0.8.0, `static_cell` 2.1.1, `portable-atomic` 1.11; `embassy-time-driver` only in `ports/rp2`'s and `ports/esp`'s lockfiles. `ports/qemu` has no Embassy | read: `ports/rp2/Cargo.toml`, lockfile scan |

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | Can today's design run on the RA4M1? (a), (b) or (c)? | **No, and (a).** The RA4M1 misses on flash and on RAM, each independently. Flash is the binding limit, and the RAM cuts cost flash. The primary target is the **RA6M5** (Cortex-M33, the Pico 2's target triple). The RA4M1 is **never** a MicroRaku board under this design; only a separate ADR with a measured trigger could reopen it | smallest firmware 446,596 B vs 245,760 B usable (1.82×; an upper bound for an RA build, step 1 measures); boot GC set 60,592 B vs 32,768 B SRAM (1.85×) |
| D2 | What the Uno R4 WiFi gets | Not a MicroRaku board. **Optional** (the user's call): a peripheral smoke firmware with no VM, linked at `0x4000` behind the Arduino bootloader. It brings up code the RA6 parts share (SCI, ICU, GPT, pins) and the probe-rs path before an RA6M5 arrives, under a probe-rs command allow-list and a backup of both flashes. The board's ESP32-S3 is not repurposed by default | 0 B written at `0x0`-`0x3FFF` |
| D3 | Chips and boards in M15 | **RA6M5 on the EK-RA6M5** (primary; a purchase, with a USB-UART adapter). FPB-RA6E1 (RA6E1, 256 KiB SRAM) is an optional second board. RA8 and the M4 parts come later | 512 KiB SRAM, 2 MiB flash |
| D4 | Port shape | One workspace `ports/ra` with one chip feature and one board definition per build. `ra-logic` holds every chip's tables and is host-tested. The shapes of ADR 0014 D1 and ADR 0018 D3 | |
| D5 | Toolchain, targets, TrustZone | The repo's stable Rust; no nightly. M15's boards use `thumbv8m.main-none-eabihf`, already pinned. One flat secure image. `rfp-cli` (outside the flake) does the kit's one-time boundary setup and its recovery, under a written procedure that never requests a DLM transition | +0 targets for M15 |
| D6 | Dependencies | **No new crate.** No PAC and no HAL: register addresses are `const` tables in `ra-logic` (tier-0 tested); the device vector table is the port's own; the Embassy crates are those of `ports/rp2`. The time driver runs a GPT32 at PCLKD/64 and converts exactly to embassy-time's 1 MHz | 1.5625 MHz counter, µs = ticks × 16 / 25 |
| D7 | Console | **SCI0 on Pmod 2 (P411 TX, P410 RX) through an external USB-UART**: the Raspberry Pi Debug Probe's UART that `docs/board.md` already lists. 921,600 baud if the adapter sustains it, else 115,200. `txdrain` used as a ring only. RX overruns counted. `--board PORT` | ≈ 90 KB/s or ≈ 11.5 KB/s (ESTIMATE) |
| D8 | Flash | `layout::RA6_2MB`: 32 KiB sectors (the large block), firmware 1 MiB, slots 2 × 256 KiB, headers 2 × 32 KiB, prelude 128 KiB, littlefs 320 KiB. A 128-byte program unit through the amended `Flash` trait. Writes run from RAM with interrupts off. The writer has an **address fence** (nothing outside slots, headers and littlefs) and a **FACI command allow-list**. FCACHE is invalidated, then the XIP CRC check (ADR 0018 D6). No image touches the option-setting memory. Linear bank mode, checked at boot | 128 B unit (read); endurance not read |
| D9 | RAM | One contiguous 512 KiB: GC heap 312 KiB, Rust heap 128 KiB, statics, then the stack (the rest, ≈ 51 KB) at the top under `MSPLIM`. All of SRAM is written once at boot by an assembly reset prologue that touches no stack | GC free after boot ≈ 253 KB (ESTIMATE) |
| D10 | Num | f64 through compiler-builtins, as on the Pico 2: the same target, the same code | no divergence |
| D11 | Stack check | ADR 0012's software floor, with `MSPLIM` as the backstop, exactly as in `ports/rp2`'s RP2350 code. **A crash never halts for a debugger** on RA (unlike `ports/rp2`) | |
| D12 | Watchdog, resets, safe boot | WDT in register-start mode, with its period chosen from a **measured** longest unfed interval. PCLKB is set for that period. `RSTSR0/1/2` (with `CWSF`) mapped onto existing `ResetKind`s. Crash record in the 1 KB standby SRAM (first candidate) | ≈ 10.7 s at PCLKB 12.5 MHz (ESTIMATE, tentative) |
| D13 | Pins, MMIO, LED, edges | `ra-logic` tables: pins (`P006`, `u16` numbers, `port_common::board` widened), IRQ channels (one pin per channel), IELSR slots assigned at boot, an MMIO allow-list (PORT/PFS of free pins, GPT for PWM) on `rp2-logic`'s rule engine; `LED` (P006) and `TEST0`/`TEST1` per board | |
| D14 | Tiers | Tier 0: `ra-logic`, including a `const` stack assertion for the EK's split, and the simulator with the board's limits; `cargo check` for every profile plus one linked build with the post-link checks. Tier 1: **no new lane**: no QEMU runs RA code, and the Pico 2's M33 lane already runs the RA6M5's VM code. Tier 2: `run-hw` with probe-rs (`R7FA6M5BH`) plus the adapter's tty | |
| D15 | Budgets | `[flash] microraku_ek_ra6m5_bytes`, `[ram] ek_ra6m5_*`, `[hw.ek-ra6m5]`, `[gc.ek-ra6m5]`; no `[qemu]` keys | |
| D16 | Exit criteria | Two stages, as M9: **M15a "built"** (no hardware) and **M15b "on silicon"** (an EK-RA6M5). The kit's TrustZone/DLM state is M15b's entry risk | |

## D1. Can today's design run on the RA4M1?

### Flash: no

| | Bytes | Against 245,760 B (behind the Arduino bootloader) | Against 262,144 B (all of code flash) | Basis |
| --- | --- | --- | --- | --- |
| Smallest real firmware (Pico 2 tethered, Thumb-2, with prelude) | 446,596 | **1.82×** | 1.70× | measured (budgets.toml) |
| The same without the prelude | 379,980 | 1.55× | 1.45× | measured (fit note) |
| VM-only suite firmware (no board runtime, no tether, no prelude) | 365,836 | 1.49× | 1.40× | measured (`vm_bytes_max`) |
| The VM crates and their support alone | ≈ 270,000 | 1.10× | 1.03× | measured symbol sums + anonymous `.rodata` (fit note) |
| Tethered code with every gateable feature removed | ≤ ≈ 260,000-290,000 (**upper bound**) | ≤ 1.06-1.18× | ≤ 0.99-1.11× | ESTIMATE: 380 KB − 90-120 KB; the 380 KB still contains RP2-only code (embassy-rp, the embassy-usb CDC stack, USB descriptors) that a UART-only RA4M1 build would not carry, by an unmeasured amount |

Every row is Thumb-2 built for the M33. The M4F has the same Thumb-2
base and a single-precision FPU, so it runs the same f64 soft-float
code, and an M4F build should come within a few percent of these sizes
(ESTIMATE). Nothing was built for `thumbv7em`; step 1 measures it.

The firmware is already built at `opt-level = "z"` with LTO, so no
build setting closes the gap. The last two rows set the margin
honestly: the VM crates alone are ≈ 270 KB against ≈ 200 KB of room
(245,760 B less a program store). Even the bounded last row leaves no
room for:

* the prelude (66,320 B today);
* a program store;
* the 16 KiB Arduino bootloader, if it is kept.

### RAM: no

| | Bytes | Basis |
| --- | --- | --- |
| The chip's SRAM | 32,768 (Arduino keeps the last 256 B for a RAM vector table) | measured (`probe-rs chip info`); read (ArduinoCore-renesas) |
| GC heap in use after boot | 60,592 (host) / 62,384 (Pico 2): **1.85-1.90× the whole SRAM** | measured here; task brief |
| Floor with no room for any program: statics without the RAM loop (25,764 − 15,880 = 9,884) + the run path's stack peak (16,448) + idle Rust heap (12,973) + boot set (60,592) | 99,897: **3.05×** | ESTIMATE from measured terms |
| The same with today's contracts: 20,480 (20 KiB thread stack) + 65,536 (64 KiB Rust heap: idle + 16 KiB RAM image + 32 KiB limit, rounded up) + 25,764 (statics with the loop) + 60,592 (boot set) | 172,372: **5.26×** | ESTIMATE from measured terms |
| The same with a 48 KiB stack in place of 20 KiB | 201,044: 6.14× | ESTIMATE (arithmetic) |

The draft's "≈ 177,000 (5.4×)" and "≈ 225,000" did not reproduce from
their stated terms. The rows above show the terms behind each figure.

### What (b), a redesign for 32 KB, would take

Each lever, its saving, and what it costs (ESTIMATEs from the fit note
unless marked):

| Lever | RAM saved | Flash cost or saving | What changes |
| --- | --- | --- | --- |
| 1. Boot objects in flash (a heap snapshot read in place) | up to ≈ 50-60 KB of GC heap; 952 B of seal bitmaps | **+≈ 50-60 KB of flash** (the snapshot) | ADR 0002/0003: a heap with flash and RAM parts (ADR 0016 D3 reserved I=1, C=0 for it). A read-only/RAM split of every builtin class. A second method-table reader on every method call (ADR 0016's analysis). The mutable remainder (≈ 2-8 KB) stays in RAM |
| 2. A per-board Rust-heap contract, programs run only after install | 64 KiB → ≈ 16-20 KiB | none | `RUST_HEAP_LIMIT` becomes per board, enforced by the host per board at compile and run time; no RAM images |
| 3. An 8 KiB thread stack | −12 KiB | none | nesting cut to ≈ 10-15 formatting levels (216 B per level on v6m after M6's fix, more on the run path's base, unmeasured) |
| 4. The interpreter loop in flash | −15.9 KB | +0 | speed (flash wait states at 48 MHz, unmeasured) |
| 5. A UART-only, smaller board runtime | −3-6 KB of `.bss` | −some | a second board runtime shape |
| 6. A reduced language (no `react`/Supplies/coroutines, no trig/exp, no MMIO, no Int64, no constant tables, no `sprintf`) | small | **−90-120 KB at most** | A second PROFILE.md column and a second builtin set, so **a second VM build id and a second set of transcripts**. The "boards differ in values, never in global names" rule (ADR 0014 D6) breaks, and the host must compile for two languages |

With levers 1-5, the 32 KB would be spent roughly as follows (ESTIMATE,
every term):

* statics ≈ 4-6 KB;
* stack 8 KiB, plus a 1 KiB handler stack;
* Rust heap ≈ 10-14 KB;
* the snapshot's RAM remainder ≈ 2-8 KB;
* leaving **≈ 0-8 KB of GC heap for programs**.

And flash goes the wrong way. The snapshot adds 50-60 KB to a firmware
that is already 1.8× too large, so lever 6 becomes mandatory. Even its
90-120 KB leaves the code at up to ≈ 260-290 KB against ≈ 200 KB of
room.

Making the RA4M1 viable would therefore take a **second, smaller VM and
language ("MicroRaku Lite")**, which is not a port. Two outside data
points agree (Rust note):

* MicroPython reaches the same chip only by dropping `math`, complex
  numbers and frozen modules, with a heap of roughly 14-20 KB
  (ESTIMATE).
* Arduino itself calls the free RAM "very little".

### Options

| Option | For | Against |
| --- | --- | --- |
| **(a) A large-RAM RA part first; the RA4M1 out of this design** (chosen) | The RA6M5 runs today's design unchanged in its terms: the Pico 2's target triple (already pinned, already in tier 1), the Pico 2's RAM class (512 KiB vs 520 KiB), and 2 MiB of flash for the full profile with the compiler. The port is work ADR 0014 and 0018 already know how to do | Needs a board purchase. The board the user owns gets no MicroRaku (D2 says what it gets instead) |
| (b) Redesign for 32 KB | Uses the board the user owns | Flash cannot fit even after every listed cut; RAM leaves 0-8 KB for programs. Needs a second language profile, builtin set, build id and transcript set. Months of work with no proof at the end that it fits: every figure above is an ESTIMATE pointing the wrong way |
| (c) Both, staged: (a) now, (b) later | Keeps the door open | Staging (b) commits the project to "MicroRaku Lite" while the measurements say it does not close. The one lever worth doing anyway, boot objects in flash, is valuable for every board without the RA4M1 (below), so it does not need the RA4M1 as its reason |

### Decision

1. **Today's design cannot run on the RA4M1**, in either size profile,
   by 1.7-1.8× on flash (an upper bound for an RA build) and ≈ 3× on
   RAM, even with no room for a program. Both limits are hard and
   independent.
2. **(a): the RA6M5 is the primary Renesas target** (D3), as M15.
3. **The RA4M1 is never a MicroRaku board under this design.** It is
   recorded in `docs/board.md` as "not supported, and why", with the two
   tables above. A future ADR may reopen it only with a measured
   trigger:
   * a **UART-only `thumbv7em` tethered firmware without USB**, with its
     prelude, at or below ≈ 200 KB (measured by step 1 on the artifact
     step 1 names, never inferred from the Pico 2 ELF);
   * and a booted VM in at most ≈ 16 KB of RAM.

   Neither is in sight.
4. **Boot objects in flash** (lever 1) stays later work for its own ADR,
   as ADR 0015 and 0016 left it, for its value on every board (≈ 50 KB
   more GC heap on each). It is not an RA4M1 enabler: on the RA4M1 it
   costs flash that is already missing.

   For the 128 KB M33 class (RA4M2/RA4M3/RA4E1), it is **one of two
   needed levers**. The second is lever 2, a per-board Rust-heap limit.
   The figures (ESTIMATE):

   | Rust heap | GC heap: ≈ 131 KB − 24 KB statics − 20 KiB stack − Rust heap | Free after an ≈ 8 KB boot remainder |
   | --- | --- | --- |
   | today's contract, no RAM images (45,741 B) | 40,851 B | ≈ 33 KB |
   | today's contract, 16 KiB RAM images (62,125 B) | 24,467 B | ≈ 16 KB |
   | a 24 KiB per-board limit (lever 2) | ≈ 62 KB | ≈ 54 KB |

   Boot objects in flash alone therefore do not make that class boot
   as the draft claimed.
5. If "support Renesas" means *this* board to the user, D2 and the open
   questions give the two honest paths: the board's ESP32-S3, or the
   "Lite" research ADR. Neither is M15.

## D2. What the Uno R4 WiFi gets

### The board's ESP32-S3

The ESP32-S3-MINI-1-N8 has 8 MB of flash and, by its `N8` suffix, no
PSRAM (UNVERIFIED against Espressif's module datasheet). ADR 0018
already supports the chip, and `layout::ESP_S3_8MB` (ADR 0018 step 6)
is exactly an 8 MiB plan, so a `board-esp32s3-unor4wifi` definition is
technically small. But:

* It **replaces the Arduino bridge firmware**, which is the RA4M1's
  console, its CMSIS-DAP probe and its upload path. Until the bridge is
  restored, the RA4M1 is unreachable from USB. Restoring it: ESP header
  J6's `ESP_DOWNLOAD` to GND at power-up, then esptool or espflash at
  `0x0` (read, chip note).
* Almost all of the S3's GPIOs are wired to the RA4M1 through a TXB0108
  level shifter (UARTs, SWD, RES, MD). J6 exposes only IO41, IO42,
  TXD0, RXD0 and DOWNLOAD (read, chip note): two test pins, and no LED
  of the S3's own (UNVERIFIED).
* It adds **no new chip coverage**: the S3 is already covered by the
  PaperS3 that ran ADR 0018's smoke firmware, and by the S3 boards ADR
  0018 D12 plans.

So the S3 is **not repurposed by default**. That is an open question
for the user (OQ 3); if the user wants it, it becomes an ADR 0018 board
definition, not part of this ADR.

### An optional RA4M1 peripheral smoke firmware (no VM)

The RA4M1 shares with the RA6 parts the IP blocks the port's own code
drives: SCI (UART), ICU with run-time `IELSR` event links and `IRQn`
pins, GPT timers, the `PORT`/`PFS` pin registers, the WDT, and the
`RSTSR` reset flags. These recur on RA2/RA4/RA6/RA8 (family note); the
RA4M1's flash (`flash_lp`) and its clock tree differ. A firmware that
runs **no VM** but exercises those blocks through `ra-logic`'s tables
could be brought up on the board the user owns before any purchase.

**Where it lives.** It is linked at **`0x4000`**, so the Arduino
bootloader at `0x0`-`0x3FFF`, and the option-setting words at
`0x400`-`0x43B` that the bootloader owns, are never written. A
post-link check refuses any section below `0x4000`. The firmware
re-enables interrupts at entry and sets `VTOR` itself, because the
bootloader leaves IRQs off (read, chip note).

**The ELF check does not protect the board from the tools**, so step 3
fixes the procedure. The order is:

1. **Back up both flashes first**: read back all 256 KB of code flash
   and the 8 KiB of data flash with `probe-rs read`. Check that the
   read-back's `0x0`-`0x3FFF` matches `dfu_wifi.hex`.
2. **Dry-run the flasher**: flash a trivial ELF at `0x4000` and
   compare `0x0`-`0x3FFF` before and after. This settles whether
   probe-rs erases only the 2 KB blocks it writes on this target; until
   it does, that is UNVERIFIED. probe-rs lists the RA4M1's NVM as one
   region `0x0`-`0x40000`, so a chip erase would wipe the bootloader
   and `OFS0`/`OFS1`.
3. Only then, any real firmware.

**Which commands may run.** Only `probe-rs download`/`run`/`read`/
`reset` with `--chip R7FA4M1AB`, through a wrapper script that refuses
`erase`, `--chip-erase` and any address below `0x4000`.

**The first upload uses Arduino's `bossac`** through the bridge (the
1200-baud touch), because its bossa path offsets every write by
`0x4000` (read). This is a **documented exception** to D7's
reserved-baud rule: the user runs it by hand, as an Arduino tool;
MicroRaku's own tools never open a port at 1200 or 2400 baud.

**What it checks.** By hand or by a small script, recorded in the
status notes:

* the `L` LED (D13, P102) blinking;
* an SCI9 echo through the bridge's CDC port at 115,200 baud (never
  1200 or 2400, D7);
* a GPT32 monotonic clock extended to 64 bits;
* an `IRQ` edge on D2 (P104, IRQ1);
* `RSTSR` after a software reset;
* a data-flash write and read-back, **only on the last 1 KiB block,
  restored from the backup afterwards**. Arduino's EEPROM library keeps
  a sketch's stored data in data flash, and the user is told that
  before step 3 (OQ 4);
* last, **an Arduino sketch uploads and runs**, which proves the
  bootloader intact.

It would also answer several of D12's open questions on a real RA part:
WDT write-once after a software reset, SRAM retention across resets,
and probe-rs's flash algorithm through the bridge (one report of a
verify failure there, Rust note).

**Cost and status.** It costs `thumbv7em-none-eabihf` in the toolchain
(D5; step 3 lists the changes) and a non-VM board kind in `ports/ra`.
It also carries the risk of touching a board the user may want to keep
stock. It is **optional and the user's call** (OQ 4), and M15's exit
criteria do not need it.

## D3. Chips and boards

| | RA4M1 (owned) | **RA6M5** (primary) | RA6E1 (optional) | RA8E1 / RA8M1 (later) | Pico 2, for reference |
| --- | --- | --- | --- | --- | --- |
| Core, Rust target | M4F 48 MHz, `thumbv7em-none-eabihf` (not pinned) | M33 200 MHz, `thumbv8m.main-none-eabihf` | M33 200 MHz, same | M85 360-480 MHz, `thumbv8m.main-none-eabihf` (+`fp64` for hardware f64) | M33 150 MHz, same |
| SRAM | 32 KB | 512 KiB (measured) | 256 KiB (measured, probe-rs target) | 512 KB-1 MB (UNVERIFIED) | 520 KiB |
| Code flash | 256 KB, `flash_lp` | 2 MiB, FACI (measured size) | 1 MiB, FACI (measured size; dual-bank variants exist) | 1-2 MB, FACI | 4 MiB QSPI |
| Today's design | no (D1) | both profiles | Pico-1 class: tethered or tight full (ESTIMATE) | both | both |
| probe-rs 0.32 | `R7FA4M1AB` | `R7FA6M5BH` and others | `R7FA6E10F` (and `_dual`) | RA8E1, RA8M1 series | `RP235x` |
| Board | Uno R4 WiFi | **EK-RA6M5** | FPB-RA6E1 | FPB-RA8E1 | Pico 2 |

* **The RA6M5 first.** It is the Pico 2 again in every way the VM sees:
  the target triple, the soft-float f64, `MSPLIM`, and a 512 KiB
  contiguous SRAM (measured here) against 520 KiB. So the first board
  run tests the port (clocks, SCI, ICU, FACI, WDT, safe boot), not a
  budget, as ADR 0018 D2 put the C6 first. ra-hal, MicroPython
  (`VK_RA6M5`, `ARDUINO_PORTENTA_C33`), Zephyr and CircuitPython
  (alpha) all run on it (Rust and family notes), which says the chip is
  well understood.
* **The EK-RA6M5** (Renesas's evaluation kit, R7FA6M5BH3CFC; read, EK
  UM and Zephyr) is preferred over the other RA6M5 boards:
  * **What it has:** an on-board J-Link OB (SWD, no wiring, the reset
    line), three user LEDs and two buttons on documented pins, Pmod
    and Arduino headers with SCI0 and SCI7 broken out, and USB FS and
    HS ports.
  * **What it lacks: a virtual COM port.** The debugger reaches the
    target over SWD only (EK UM §5.2.1), so the console needs **an
    external USB-UART on Pmod 2** (D7), bought with the kit (OQ 1).
  * **The Arduino Portenta C33** (R7FA6M5BH2CBG, ≈ $64 at launch;
    read, family note) has SWD only through its high-density connectors
    and a carrier, and an Arduino bootloader of unverified size.
  * **The SparkFun Thing Plus RA6M5** ($49.95, read) has SWD access and
    a UART path that are both UNVERIFIED.
  * **Price:** ≈ $57 (Future Electronics) or ≈ €51 (DigiKey EU) (read
    by critic c0, not re-read).
* **The FPB-RA6E1** (≈ £22, read, family note; J-Link OB, VCOM
  UNVERIFIED as on the EK) is optional. It is a second chip feature
  with the Pico 1's RAM class, which proves the per-board split as the
  Pico did for `ports/rp2`. Its plan and split are decided when it is
  bought (D8 and D9 give the method). probe-rs has single- and
  dual-bank targets for it, so the board definition names the
  linear-mode one.
* **Later, not M15:**
  * RA8 (M85): SCI_B and ULPT variants of the IP, and hardware f64
    with `-C target-cpu=cortex-m85` in the port only; a tier-1
    stand-in would be `mps3-an547`'s M55.
  * The M4 RA6 parts (RA6M1-M3) on `thumbv7em`, with an `mps2-an386`
    lane.
  * The 128 KB M33 parts, after boot objects in flash **and** a
    per-board Rust-heap limit (D1.4).
  * The MRAM-based RA8M2/RA8D2/RA8P1, which need a different store
    driver.

## D4. Port structure

```text
ports/ra/                  own workspace, resolver 3, rust-version = "1.95"; no rust-toolchain.toml
  Cargo.toml               features: ra6m5 | ra6e1 (exactly one); board-ek-ra6m5 | board-fpb-ra6e1 (implies
                           its chip); standalone-repl (default); test-commands; and, only if D2's smoke firmware
                           is chosen, ra4m1 + board-unor4wifi-smoke (no VM: no board-runtime, no prelude)
  .cargo/config.toml       no rustflags (as ports/rp2 and ports/esp); aliases cargo ek-ra6m5 ...; probe-rs runners
  build.rs                 board definition -> memory.x (RAM split, stack, flash regions), device.x and the
                           IELSR slot table, prelude blob at the plan's prelude region, constants; one-sentence
                           checks (no board, two boards, a board whose chip does not match TARGET)
  src/                     reset.rs (global_asm reset prologue: SRAM write, then cortex-m-rt's Reset), main
                           (cortex-m-rt entry, InterruptExecutor on a spare NVIC slot), board (Platform),
                           sci.rs (Transport on an SCI UART, txdrain ring, overrun count), flash.rs (FACI from
                           RAM, address fence, command allow-list, FCACHE, XIP CRC), heap.rs, vm.rs (RAM-placed
                           run_slice, .data.ram_func.*), pins.rs, events.rs (ICU), timers.rs, clock.rs (GPT32
                           time driver, D6), safeboot.rs (WDT, RSTSR, crash record), regs.rs (volatile
                           accessors over ra-logic's addresses)
  src/chip/ra6m5.rs        clock tree to 200 MHz, MSPLIM, FACI/FCACHE specifics, bank-mode check
  logic/                   ra-logic: host-tested register maps, chip tables, board definitions, flash plans,
                           IELSR allocation, pin-IRQ table, MMIO allow-lists, RSTSR mapping, FACI command
                           allow-list and sequence model, GPT tick conversion, WDT arithmetic, stack assertion
  ram-func-allow.txt       shared with ports/rp2's thumbv8m list where the loop's callees are the same
```

* **Shared and reused as is:**
  * `port-common`: the tether protocol, `FlashPlan`, the program
    store, the prelude blob, `board::RunTime` and `safeboot` with
    `ResetKind` (with the `board` and `flash` amendments of the
    header);
  * `board-runtime`: the VM lifecycle, console and standalone REPL,
    tether server, installs, `txdrain` and `GuardedHeap`;
  * from `ports/rp2/logic` by path: the chip-free timer table, edge
    budget and byte rings (as `ports/esp` and `ports/qemu-esp` use
    them), and the MMIO rule engine (D13).

  The RP2350's `MSPLIM` code in `ports/rp2` and
  `ports/common/src/stack.rs` is the M33 backstop here too.
* **`ra-logic`** holds every RA chip's tables as `const` values and
  tests them in one host run, so a wrong table fails `just gate`, not a
  board run (ADR 0014 D1's reason). It depends on `hal`, `port-common`
  and `rp2-logic`. `xtask` (`xtask board --port ra`) and `port-host`
  (`--chip`) depend on it by path.
* **Board definitions** follow ADR 0014 D6 and ADR 0018 D3. The
  run-time half is `port_common::board::RunTime`. `ra-logic` keeps the
  `Chip` and the link-time half: RAM split, flash plan, clock source,
  console SCI and its pins, and the probe-rs chip name.

| Field | `ek-ra6m5` | `fpb-ra6e1` (optional) |
| --- | --- | --- |
| `chip` | `Ra6m5`, reported as `ra6m5` | `Ra6e1`, `ra6e1` |
| flash plan | `layout::RA6_2MB` (D8) | its own 1 MiB plan, decided when bought |
| `ram` | D9 | Pico-1 class, decided when bought |
| console | SCI0, P411 TX / P410 RX on Pmod 2 (read: EK UM, Zephyr pinctrl), through an external USB-UART | decided when bought |
| `led` | LED1 (blue) on P006, `Gpio { active_low: false }` (read: EK UM, Zephyr dts) | likewise |
| safe-boot button | S1 on P005 (IRQ10), active low | likewise |
| `TEST0`, `TEST1` | two free Pmod/Arduino header pins on distinct IRQ channels, not IRQ9/IRQ10 (step 2, from the EK UM's pin tables) | likewise |
| `probe_chip` | `R7FA6M5BH` (part R7FA6M5BH3CFC, read) | `R7FA6E10F` (linear mode) |
| `clock` | 200 MHz (24 MHz crystal, PLL /3 ×25) | 200 MHz |
| `repl`, `images` | Pico 2's: `max_depth` 32, margin 6 KiB, `EVAL_STACK` 20 KiB, reserve 48 KiB; images 32/16/16/32 KiB | Pico's (`max_depth` 20 ...), if its stack is the Pico's |

## D5. Toolchain, targets and TrustZone

* The RA6 boards build with the repo's pinned stable Rust 1.95.0 for
  `thumbv8m.main-none-eabihf`. That target is already in
  `rust-toolchain.toml`, already in `just check`, and already run on
  `mps2-an505` and on the Pico 2. **No target, toolchain or flake
  change** for M15's boards, and no nightly feature anywhere in
  `ports/ra`.
* **TrustZone: one flat secure image**, as the Pico 2's. No
  non-secure partition, and no TrustZone configuration written by the
  firmware.

  The kit's state is not the firmware's to fix. Renesas's tools set
  the IDAU boundaries and handle device-lifecycle (DLM) transitions in
  the background; probe-rs does neither. probe-rs 0.32 lists the
  option-setting area only as a "Generic" region with no flash
  algorithm (measured by critic c0). A kit left in a partitioned state
  by a TrustZone demo, or still in its factory state, may refuse to
  run or debug a flat secure image, and probe-rs cannot repair that.

  So **Renesas Flash Programmer's `rfp-cli`** is the RA6M5's setup
  and recovery tool. It sits outside the flake, as SEGGER's tools do:
  a Renesas account download, with Linux support since RFP 3.08
  (Rust note); whether it runs from Nix is UNVERIFIED. Step 5a starts
  with a written procedure:
  1. **Read** the DLM state and the boundary settings over the ROM
     boot mode (jumper J6, as Zephyr's page uses for `rfp-cli -device
     ra -tool jlink`).
  2. Record them in the status notes.
  3. If the boundaries are not all-secure, **set them to all-secure
     (flat) once**.
  4. **Never request a DLM transition** to NSECSD, DPL, LCK_DBG or
     LCK_BOOT, which can lock debug or boot permanently. MicroRaku's
     tools never issue boundary or DLM commands at all; only this
     manual procedure does, and only the boundary command.

  "A flat secure image boots and debugs under probe-rs on this kit" is
  **M15b's entry risk** (D16), checked first in step 5a, not a closing
  UNVERIFIED line.
* **`thumbv7em-none-eabihf`** (Cortex-M4F) is added to
  `rust-toolchain.toml`'s `targets` and to `embedded_targets` **only
  when a `thumbv7em` firmware enters the tree**: D2's smoke firmware or
  a later M4 RA6 board. The core crates then build for it, as for
  `thumbv6m` in ADR 0014 D2. They are expected to need no code change,
  since Armv7E-M has native 32-bit CAS, unaligned access and Thumb-2
  (inference, Rust note). That change also amends AGENTS.md's target
  list, the justfile and ADR 0019's toolchain manifest (step 3), unless
  the user decides OQ 6 differently. Until then, step 1 measures
  `thumbv7em` sizes in a throwaway worktree with its own toolchain, and
  nothing in the repository or the user's global toolchain state
  changes.
* The root pin's rule of ADR 0018 D1 (never past the esp channel's
  upstream base) is untouched: `ports/ra` needs nothing newer.

## D6. Dependencies: none new

### Options

| Option | For | Against |
| --- | --- | --- |
| **No PAC, no HAL: register addresses as tested `const` tables in `ra-logic`** (chosen) | No new crate, so no licence question. The tables are host-testable values, as the MMIO allow-lists in `rp2-logic` and `esp-logic` already are. `ports/qemu` already provides its own device vector table (`__INTERRUPTS`, `device.x`) without a PAC, so cortex-m-rt needs nothing more. The port touches about a dozen blocks: SYSTEM clocks and `PRCR`, `MSTP`, `PORT`/`PFS` and `PWPR`, ICU, SCI, GPT, WDT, FACI and FCACHE, `RSTSR`, and the retained memory | Hand transcription from the hardware manual can be wrong. Each block's offsets are checked against the manual's tables by hand once, and a wrong bit shows only on silicon (as with `esp-logic`'s tables) |
| An svd2rust or svd2pac PAC (ra-rs `ra6m5`, nguyentri `ra6m5-pac`) | Generated register names and fields | A new crate per chip and its dependencies, each needing an ADR. ra-rs's README says the generated SVD content carries Renesas terms that limit its use to Renesas products: a notice M10's releases would have to carry, and its reading for redistributed source is UNVERIFIED. ra-rs's crates were released once, in 2022 |
| ra-hal 0.3.1 with ra-metapac | Embassy integration, an embassy-usb driver for USBFS, GPT/AGT time drivers, ra6m5 and ra4m1 features | **LGPL-3.0-or-later** (read: crates.io API, every version of both crates). A statically linked LGPL library in Artistic-2.0 firmware that M10 ships as binaries brings relinking obligations. One maintainer, 0.3.x, docs.rs failed to build 0.3.0, no flash module, exact-pinned ra-metapac and Embassy versions |
| Renesas FSP in C (`ra-fsp-sys`) | Renesas's own drivers, every chip | A C toolchain and bindgen in the flake; FreeRTOS-shaped APIs around our Embassy runtime. ADR 0018 D1 rejected esp-idf-hal for the same reasons |

### Decision

* **`ports/ra` uses only crates already in the repository's lockfiles**,
  at `ports/rp2`'s versions (read: `ports/rp2/Cargo.toml` and its lock):
  * `cortex-m` (with `critical-section-single-core`);
  * `cortex-m-rt` 0.7.5 (with `device`);
  * `embedded-alloc` (LLFF) and `critical-section`;
  * `embassy-executor` 0.10.0 (`platform-cortex-m`,
    `executor-interrupt`), `embassy-time` 0.5.1 and
    `embassy-time-driver`;
  * `embassy-sync` 0.8.0, if the SCI tasks need it;
  * `static_cell` 2.1.1 and `portable-atomic` 1.11.

  Step 2 checks with `cargo tree -e normal,build`, minus every
  lockfile, that the list of new crates is empty, as ADR 0018 D4 did.
  A crate that appears is added to this section in the same change.
* **Register access** goes through `ra-logic`'s `const` addresses and
  bit positions, plus a few volatile accessors in `src/regs.rs`. Every
  table carries the manual's section and page in a comment, and tier 0
  tests the arithmetic: offsets, bit fields, the PFS layout, the IELSR
  event numbers.
* **The time driver** is the port's own `embassy-time-driver`
  implementation on a 32-bit GPT channel, extended to 64 bits by its
  overflow interrupt. The RA parts have no free-running 64-bit µs timer
  like the RP2's (read, chip note).

  **The GPT cannot count at 1 MHz from a 200 MHz system clock.** It
  counts PCLKD through a /1, /4, /16, /64, /256 or /1024 prescaler
  (read: FSP), and 200 MHz is 2^8·5^8, so no setting divides to exactly
  1 MHz. The chosen scheme is **option A**:
  * PCLKD = 100 MHz (ICLK/2; ESTIMATE, set in step 5b) and GPT
    prescaler /64 give a counter at **1.5625 MHz**. The 32-bit counter
    wraps every ≈ 2,749 s.
  * The driver converts exactly to the 1 MHz tick that embassy-time
    (its `tick-hz` feature, as in `ports/rp2`) and `Platform::now_us`
    see: µs = ticks × 16 / 25 in 64-bit arithmetic. An alarm at µs `t`
    converts back to ticks ⌈t × 25 / 16⌉, so it never fires early.
  * A `ra-logic` test pins the conversion: monotone, no drift over 2^32
    and 2^40 ticks, and alarm rounding at every residue mod 25.

  Rejected schemes:
  * **(B)**, an embassy-time tick rate equal to the counter rate,
    would make the tick rate differ between ports, and it is a crate
    feature shared across the workspace.
  * **(C)**, a 128 MHz system clock that reaches 1 MHz exactly, costs
    ≈ 36% of CPU speed.

  The driver's size is ≈ 200-300 lines with the conversion and the
  overflow-compare race handling (ESTIMATE; the draft's 150 left the
  conversion out).
* **The executor** runs in an interrupt (`InterruptExecutor`) on an NVIC
  slot whose `IELSR` links no event and which is pended in software, as
  `ports/rp2` uses `SWI_IRQ_0`. The slot is chosen in `ra-logic`'s
  IELSR table (D13).
* If the register tables grow past what can be checked by hand, or step
  5's review finds transcription errors, a PAC becomes the fallback.
  That takes an amendment to this section, with the licence reading
  settled first.

## D7. Console

The EK-RA6M5's debugger has **no virtual COM port**: an S124 running
J-Link firmware that reaches the target over SWD only (read: EK UM
§5.2.1, by critic c0). Renesas's and Zephyr's console for the kit is
SCI0 on Pmod 2 through an external USB-UART (read: Zephyr's dts and
pinctrl). The draft's "one cable gives a probe and a console" was
wrong, and this section is rewritten on that basis.

| | EK-RA6M5 (M15) | Uno R4 WiFi smoke (D2) | Later |
| --- | --- | --- | --- |
| Transport | **SCI0, P411 TX / P410 RX on Pmod 2 (J25-2/3)**, through an external USB-UART: the Raspberry Pi Debug Probe's UART port, which `docs/board.md` already lists. Bought with the kit (OQ 1) | SCI9 (P109/P110) through the ESP32-S3 bridge's CDC port | native USBFS CDC through an embassy-usb driver of our own |
| Baud | **921,600** if the adapter and the SCI (on PCLKA, read; ≈ 100 MHz, ESTIMATE) sustain it without errors in step 5c, else **115,200**. The Debug Probe's maximum is UNVERIFIED | 115,200 | n/a |
| Throughput | ≈ 92 KB/s, or ≈ 11.5 KB/s at 115,200 (ESTIMATE, 10 bits per byte). A 256 KiB install takes ≈ 3 s or ≈ 23 s; `say` of 100 KB takes ≈ 1 s or ≈ 9 s. `[hw]` timing budgets are set from measured runs at the chosen rate | same as 115,200 | |
| `connected()` | unknown: the adapter forwards no DTR to the target | unknown: the bridge forwards no DTR (read) | DTR, as on the Picos |
| Output with no reader | A UART always shifts bytes out at the baud rate, so the transmitter never stalls and **`txdrain`'s drop mode never triggers**. `txdrain` is used only as the 1 KiB TX ring. With no host reading, the adapter drops the bytes | same | |
| Input | **RX overruns are counted** (the SCI overrun flag, in `INFO`). The SCI has no hardware flow control here, and the FACI writer runs with interrupts off (D8, tens to hundreds of ms per 32 KiB erase). Tether frames lost that way fail their CRC and are retried (protocol 1, `MAX_PAYLOAD` 512 B), so installs are safe. **Plain-console type-ahead during a flash erase may be lost** beyond the SCI's receive buffer (FIFO depth on SCI0 UNVERIFIED), and docs/board.md says so | same | none: USB NAKs |
| Reserved baud rates | none known | **1200** (double reset into the bootloader) and **2400** (ROM boot mode): MicroRaku and its tools never use them. The one exception is the user's manual first upload with Arduino's `bossac` (D2) | |
| Survives a board reset | yes: the adapter is another chip | yes: the bridge stays enumerated | no: re-enumerates |

* **Why not native USB in M15.** The external adapter has the ESP
  USJ's virtues (ADR 0018 D5): the firmware needs no USB device stack,
  and the console survives a firmware hang and resets. A USBFS driver
  for embassy-usb is about a thousand lines of new code (ESTIMATE). It
  pays off with M10's USB drive, which needs its own amendment anyway.
  The draft's "one cable" reason is gone. Native USB would remove the
  adapter but would still need the J-Link cable for probe-rs, so it
  stays later work.
* **Why not RTT** through probe-rs. RTT would need a new tether
  transport and a host that holds a probe-rs session for every console.
  `--board PORT`, the transcripts and the tether all assume a tty.
  Rejected for M15.
* **Host side.** `--board auto` finds no RA board: the tty belongs to
  the adapter (`2e8a:000c`, UNVERIFIED), not to MicroRaku, and probing
  every Debug Probe with `HELLO` would also probe the Picos' probes. So
  `--board PORT` is required, and docs/board.md says so.
  * `tools/run-hw` identifies each EK by **two USB serials** in
    `runners.local.toml`: the J-Link's for probe-rs and the adapter's
    for the tty, found in sysfs (ADR 0018 step 8's mechanism, by
    serial here).
  * `--hard-reset` (ADR 0018 D5) does not apply. The reset is
    probe-rs's (`probe-rs reset --probe <serial>`), which
    `tools/run-hw` already knows how to call for the Picos' probe
    runner.
* `:bootsel` prints the board's sentence (ADR 0018 D3): "this board is
  flashed through its debug probe (probe-rs); nothing to do".
* An alternative, not chosen: the Debug Probe could also take SWD
  through the EK's external debug header with the J-Link OB disabled by
  jumper, giving one cable. That is UNVERIFIED (header and jumper,
  step 2) and noted for step 5 only.

## D8. Flash

### The plan for 2 MiB (`layout::RA6_2MB`)

`FlashPlan` (`port_common::layout`) assumes one sector size, one block
size and one page size. The RA6M5's code flash has eight 8 KiB blocks
(region 0, 64 KiB) and then 32 KiB blocks, with a 128-byte program unit
(read: FSP `bsp_feature.h`). So the plan uses **32 KiB as both sector
and block**, keeps the small blocks inside the firmware region (where
only probe-rs writes), and sets **page = program unit = 128 B**:

| Region | Offset | Size |
| --- | --- | --- |
| firmware (vectors at `0x0`) | `0x00_0000` | 1 MiB |
| slot A | `0x10_0000` | 256 KiB |
| slot B | `0x14_0000` | 256 KiB |
| header copies 0, 1 | `0x18_0000` | 2 × 32 KiB |
| prelude | `0x19_0000` | 128 KiB |
| littlefs (unused in M15, as on ESP) | `0x1B_0000` | 320 KiB |

* **Firmware headroom.** The full firmware is the Pico 2's 728,168 B
  less its 66,320 B prelude, ≈ 662 KB of code, minus the USB stack,
  plus the port (ESTIMATE). The prelude has its own region, flashed from
  the same ELF by probe-rs, as on the Picos. That leaves ≈ 380 KB of
  headroom in 1 MiB.
* **Slots and headers.** The slots are 256 KiB, as on the Pico (the
  largest corpus image is 16.6 KB). Header copies of 32 KiB each cost
  64 KiB of 2 MiB, which avoids any `FlashPlan` change. Putting them in
  the 8 KiB data flash instead (64-byte blocks, 4-byte unit, background
  operation, higher endurance) is later work.
* **Endurance.** RA6 code-flash endurance was not read (UNVERIFIED:
  ≈ 10,000 cycles from memory; the RA4M1's is 1,000, read). Each
  install erases one header copy and a slot's blocks, so at 10,000
  cycles the two copies allow ≈ 20,000 installs (ESTIMATE), enough for
  a few thousand tier-2 runs. `INFO` reports nothing new, and
  docs/board.md states the rating once it is read.
* **Validation.** `FlashPlan::validate` runs in a `const`, and a test
  pins the table.

### The program unit (amends `port_common::flash` and ADR 0010's store)

The store and the `Flash` trait were written for NOR flash, where each
program makes every byte `old & new`, a page can be programmed again,
and the commit is a 64-byte header program whose torn prefix fails its
checksum (`ports/common/src/flash.rs`, `store.rs`). FACI code flash with
ECC programs only **whole aligned 128-byte units, once per erase**.

* **The `Flash` trait** gains `program_unit()` (1 on NOR, the default)
  and states the rule for units above 1: `program`'s offset and length
  are unit-aligned, and each unit is programmed at most once between
  erases. `SimFlash` enforces both, and on a power cut it leaves a unit
  either untouched, fully written, or unreadable (ECC error), never a
  byte prefix.
* **The store**
  * pads its header record to the unit (one 128-byte program, still
    the commit point);
  * gives its slot writer a combining buffer of one unit (128 B), so
    unaligned install chunks become whole units, and the final partial
    unit is padded with `0xFF` before the CRC is read back.
* **The store's power-cut tests** run again on a `SimFlash` with
  128-byte ECC units, cutting at every operation. An ECC-unreadable
  header reads as torn and is skipped. Step 2's exit includes these
  tests.

### Writes

* **Linear mode.** In linear mode (the default, which `ports/ra`
  keeps), code flash cannot be read while the FACI programs or erases
  it. Background operation on code flash exists only in dual-bank mode
  (read: FSP family note; Mouser summary). A boot check reads the bank
  mode (an option-setting bit, read only) and refuses to start in
  dual-bank mode, with a sentence.
* **From RAM, interrupts off.** The write routine runs **from SRAM**
  (`.data.ram_func.*`, the ARM placement `ports/rp2` already uses and
  the RAM-placement check already understands) **with interrupts
  off**. The WDT is refreshed before each block operation. An erase of
  32 KB takes tens to hundreds of ms (UNVERIFIED; its datasheet maximum
  is read in step 2), against a WDT period of seconds (D12).
* **An address fence.** The RA `Flash` implementation refuses
  (`FlashError::OutOfRange`) any erase or program outside the plan's
  slots, header copies and littlefs. So it can never touch
  `0x0`-`firmware.end` (the vectors and the 8 KiB boot blocks), the
  prelude, or any address at or above 2 MiB (the configuration and
  option-setting areas). The store computes addresses from offsets, and
  nothing else in the trait bounds them. The fence is a
  `ra-logic::flash::writable(plan, offset, len)` predicate, tier-0
  tested at every region edge.
* **A FACI command allow-list.** The FACI command codes are a `const`
  enum in `ra-logic` holding only: program, block erase, status clear,
  forced stop. There is never a configuration-set, boundary or DLM
  command. The writer takes commands only from that enum. A host model
  of the FACI command sequence, run against a fake register file,
  checks in tier 0 that only allow-listed codes are ever written to the
  command area.
* **Cache invalidation and the XIP check.** After a write, the flash
  cache (`FCACHE`) and the prefetch buffer are invalidated over the
  written range (or whole: there is no PSRAM here to lose). Then **ADR
  0018 D6's XIP CRC check** compares the slot read through its
  memory-mapped address with the store's CRC
  (`port_common::flash::Flash::mapped_shows`, `StoreError::StaleCache`),
  so a stale cache line is an error, never an old program run silently.
* **The option-setting memory is never written by MicroRaku.** On the
  RA6M5 it is at `0x0100_A100`-`0x0100_A300` (measured: probe-rs's
  target), outside code flash. Its words select the watchdogs' start
  mode, the security MPU, the boot mode, the bank mode and the
  TrustZone boundaries, and a wrong value can lock the chip. Two checks
  enforce the rule:
  * the writer's fence and command allow-list (above) cover the run
    time;
  * a post-link check (as ADR 0018's `tools/check-esp-elf`) fails any
    ELF with a section in the option-setting memory or the
    configuration area. On the RA4M1 smoke firmware it fails any
    section below `0x4000`, which covers `OFS0`, `OFS1` and the
    security MPU at `0x400`-`0x43B`.
* **The RA4M1 smoke firmware's data-flash test** has its own fence: it
  refuses anything outside `0x4010_0000`-`0x4010_2000`, and in practice
  touches only the last 1 KiB block (D2).
* Data flash (8 KiB, measured) is not used in M15 on the RA6M5.

## D9. RAM

The RA6M5's SRAM is one contiguous 512 KiB (524,288 B, measured), the
Pico 2's 520 KiB less 8 KiB. The split mirrors the Pico 2's, with one
MSP stack under `MSPLIM` at the top:

| Region | Bytes | Basis |
| --- | --- | --- |
| GC heap | 312 KiB (319,488) | the Pico 2's 320 KiB less the 8 KiB the chip lacks, so the stack keeps the Pico 2's depth |
| Rust heap | 128 KiB (131,072) | the Pico 2's. Contract: 131,072 − 12,973 − 32,768 = 85,331 ≥ 32,768; REPL reserve 118,099 ≥ 49,152 |
| statics | ≈ 21,500 | ESTIMATE: the Pico 2's 23,956 less its USB rings and descriptors (≈ 3.7 KB), plus the SCI rings |
| stack (the rest, top of SRAM) | ≈ 52,200 (≈ 51 KiB) | ESTIMATE. The Pico 2's compile peak on hardware (42,544 B) + its 6 KiB margin = 48,688 B fits, so `max_depth` 32 |
| **GC free after boot** | **≈ 253 KB** | ESTIMATE: the Pico 2's 261,520 B less 8 KiB |

* **The stack is checked in tier 0, settled in tier 2.** A `const`
  assertion in `ra-logic` requires the EK's stack (SRAM − GC − Rust
  heap − statics) to be at least 42,544 + 6,144 = 48,688 B. Statics
  are an ESTIMATE until M15a, when the ELF's figure replaces them in
  the assertion. Tier 1 adds no lane: QEMU's statics are not the EK's,
  so a lane would not confirm the stack. Tier 2's
  `programs_stack_peak_bytes` settles it (M15b).
* **All of SRAM is written once at boot, by an assembly reset
  prologue** (`global_asm!` in `src/reset.rs`, entered as the reset
  vector, then branching to cortex-m-rt's `Reset`). It uses 32-bit
  stores (the ECC area must be written in 32 bits; read: RA4M1 UM §43)
  from the bottom of SRAM to the top. It touches no stack and runs
  before SP is used, because the stack lives in the SRAM being written.
  A cortex-m-rt `__pre_init` function cannot do this (it runs on that
  stack and would overwrite its own frame), and `#[pre_init]` is
  deprecated in cortex-m-rt 0.7.5 (per critic c0, not re-read). If the
  crash record ends up in SRAM0 (D12's fallback), its words are
  skipped, and a `ra-logic` test pins the excluded range.

  Why write it at all: RA SRAM carries parity or ECC, and on the RA4M1
  a read of a never-written word can raise a parity or ECC error (an
  NMI or a reset by `PARIOAD`; read, chip note). Whether the RA6M5
  needs it is UNVERIFIED (its SRAM has a 64 KB ECC part, read,
  secondary). 512 KiB at 200 MHz costs under a millisecond (ESTIMATE),
  which counts towards D12's boot-to-first-feed budget.
* The `tethered` profile exists as on every board
  (`--no-default-features`). The EK-RA6M5 defaults to the full profile,
  since RAM is not its limit.

## D10. Num

The RA parts' FPUs (read, family note; corrected in review):

* RA4/RA6 parts (Cortex-M4F and M33): single-precision FPU;
* RA2 (Cortex-M23): no FPU;
* RA8 (M85): a double-precision FPU.

On the RA6M5, f64 is compiler-builtins' soft float, the code the Pico 2
runs today (ADR 0014 measured `+` at ≈ 2,020 cycles there). There is no
boot-ROM float to consider, so nothing of ADR 0014 D4's or ADR 0018
D8's machinery applies. Num stays f64, with the same images and
difftests everywhere and no PROFILE.md change. The M85's hardware f64
belongs to RA8 (later): a port-level `-C target-cpu=cortex-m85`, never
a core-crate change.

## D11. Stack check

* **Primary: ADR 0012's software floor**, from a linker symbol at the
  stack's bottom plus the board's margin (`stackfloor::floor_of`), with
  the VM's own recursion polling it, as on every board.
* **Backstop: `MSPLIM`**, set to the stack's bottom at boot: the Pico
  2's mechanism, a precise UsageFault with `STKOF` before the store.
  The fault handler records "stack overflow" in the crash record (D12)
  and resets. Interrupts run on the same MSP stack, so the margin covers
  an interrupt frame, as on the Pico 2.
* **The crash path never halts for a debugger on RA.** `ports/rp2`
  loops on `bkpt` when `DHCSR.C_DEBUGEN` is set. That is why
  `tools/run-hw` SKIPs the overflow test for runner probe-rs on the
  RP2350, and the EK is always attached to its J-Link OB. `ports/ra`
  always records and resets. A developer who wants the halt sets a
  breakpoint on the crash function by symbol.
* What an attached probe may still do is **UNVERIFIED** and checked
  first in step 8:
  * probe-rs may leave reset vector catch (`DEMCR.VC_CORERESET`) set,
    which halts the core after the reset;
  * the WDT may stop counting while the core is halted (`DBGSTOPCR`,
    from memory).

  `tools/run-hw` ends every probe-rs session (the process exits)
  before the overflow and watchdog tests, and reads the result on the
  adapter's tty. If the core still stays halted after the reset,
  M15b's criteria 9 and 10 are reported as SKIP on probe-rs with that
  reason, and the open question is recorded. The fallback, a power
  cycle through the OB (UNVERIFIED that J-Link can switch target power
  on this kit), is tried before the skip is accepted.
* The RA4M1 has no `MSPLIM` (Armv7-M) but a stack-pointer monitor
  (`SPMON`: an NMI or reset when SP leaves a window; read, chip note).
  Only D2's smoke firmware would meet it, and the Arduino bootloader
  turns it off before jumping (read).
* A deliberate overflow (`test-commands`) is already a tier-1 check on
  the Pico 2's M33 lane (same target, same `MSPLIM` code), and becomes
  a tier-2 check on the EK-RA6M5.

## D12. Watchdog, reset reasons and safe boot

* **Watchdog.** The WDT runs in register-start mode, started once by
  the firmware. The IWDT stays off: its auto-start is an option-setting
  bit, which MicroRaku never writes (D8), and it has no register-start
  mode (read: FSP).

  **Its period is chosen, not forced by the chip.** The longest
  timeout is 16,384 cycles of PCLKB/8192 (read, RA4M1 UM §25; the
  RA6M5's the same and also clocked by PCLKB, UNVERIFIED). The period
  therefore follows from the PCLKB the port picks (ESTIMATE,
  arithmetic):

  | PCLKB | Longest timeout |
  | --- | --- |
  | 50 MHz | ≈ 2.7 s |
  | 25 MHz | ≈ 5.4 s |
  | 12.5 MHz (ICLK/16) | ≈ 10.7 s |

  SCI runs on PCLKA and GPT on PCLKD (read: FSP), so the port's main
  peripherals do not care. Step 2 lists every block the port uses on
  PCLKB. The tentative choice is **PCLKB = 12.5 MHz**.

  **The period comes from a measured bound.** The Picos' 8 s was
  justified as "generous next to the longest thing thread mode does
  without feeding it", but that longest stretch was never measured.
  Here it is measured, as a budget, in tier 1 by icount on the Pico 2's
  M33 lane (same code) and again in tier 2 on the EK. Its candidates:
  * an on-board compile of the largest corpus program (`run_source`,
    `install_source`);
  * a full collection of a 312 KiB heap;
  * a 32 KiB FACI erase at its datasheet maximum;
  * the verify of a 256 KiB slot.

  The period is at least **4×** that bound (a stated factor, since the
  Picos' ratio is unknown), and `tools/run-hw`'s overflow test reads it
  from the board definition. The WDT is fed where the other ports feed
  it (every runtime slice and idle) and before each FACI block
  operation.

  **Write-once registers.** `WDTCR`, `WDTRCR` and `WDTCSTPR` can be
  written once between reset and the first refresh, and only a WDT
  reset releases that protection (read: RA4M1 UM §25.3.2). After a
  software reset, the old configuration therefore stays, and the WDT
  may already be counting. So the **time from reset to the first feed
  is a measured budget** (`[hw.ek-ra6m5] boot_to_first_feed_us`). It
  covers the SRAM write (D9), clock setup and `.data` copy, and must
  stay well under one period. Tier 2 checks both the rule and the
  budget.
* **Reset reasons** map onto `port_common::safeboot::ResetKind`
  **without changing it**. The flags are cleared after reading (read for
  the RA4M1, UM §5.1; the RA6M5's bits UNVERIFIED until step 2). Step 2
  reads `RSTSR0`, `RSTSR1` and `RSTSR2`, including `RSTSR2.CWSF`
  (cold or warm start):

  | Flags | `ResetKind` | Counts as a crash |
  | --- | --- | --- |
  | `RSTSR2.CWSF` = 0 (cold start), or `RSTSR0.PORF` | `PowerOn` | no; the record is meaningless |
  | `RSTSR0.LVDnRF` | `BrownOut` | no; the banner says so |
  | `RSTSR1.WDTRF`, `IWDTRF` | `Watchdog` | yes, when the record is ours (a hang below Raku) |
  | `RSTSR1.RPERF`, `REERF`, `BUSSRF`, `BUSMRF`, `SPERF` | `Watchdog` (a fault below Raku); the raw flag in `INFO` | yes, when the record is ours. `ResetKind::Other` means "not a crash", so these do not use it |
  | `RSTSR1.SWRF` | `Software` (our reset, a panic or fault path, probe-rs's `SYSRESETREQ`) | only if the record says panic, fault or overflow |
  | none set, warm start | `Host` (the probe's RES line, the reset button) | no |

  A table test in `ra-logic` covers every row and every combination
  step 2 finds possible.
* **The crash record** is a word pair with a magic and a check word, as
  in ADR 0018 D10, kept in memory that survives a watchdog and a
  software reset:
  * **RA6M5:** first candidate, the **1 KB standby SRAM**, separate
    from SRAM0 (read, secondary). Second, the VBATT backup registers.
    Last fallback, an `.uninit` SRAM0 word that D9's boot write skips.
    Whether each survives WDT and software resets is UNVERIFIED for
    all three and checked in step 5c on hardware.
  * **RA4M1:** 512 B of VBATT backup registers that no reset
    initializes (read). Bytes 0-4 belong to the Arduino bootloader and
    core, and the bootloader uses `VBTBKR[0]` for its double-tap flag.
* **The safe-boot policy** is `port_common`'s, unchanged. The gesture
  is S1 (P005, read) pressed during the first second after reset, never
  a hold at reset: on RA parts, MD selects the ROM boot mode.
* A refusal to start keeps feeding the watchdog and repeats its sentence
  (ADR 0018 D10).

## D13. Pins, MMIO, edges and the LED

* **Pins** (`ra-logic::pins`, per chip and board):
  * **Names:** `P<port><bit>`, written as in the manual with three
    characters and a leading zero (`P006`, `P102`, `P411`, `PA08`).
  * **Numbers:** `port × 100 + bit`, with ports `A` and `B` as 10 and
    11, so `PB15` is 1115.
  * **Board header names** where the board has them (`D0`-`D13`,
    `A0`-`A5`), through the alias table.

  This needs `port_common::board`'s amendment (header): `u16` pin
  numbers (`hal::PinId` is already `u16`), the `P` + port + two-digit
  bit naming rule, and the alias table.

  Refused pins: the console SCI's, the probe's SWD pins, `MD`, the
  crystal pins, the S1 button's (it is the safe-boot gesture; reading
  it as an input is allowed), and any pin the board wires to something
  else (`Why::Board`, as in `esp-logic`).
* **Edges.** RA parts route `IRQn` pin channels through the ICU (16 on
  the RA6M5, read: FSP). Several pins share each channel, so only one
  pin per channel can wait for edges at a time (read: RA4M1 UM §13, its
  15 channels and the Uno R4's collisions, chip note). `ra-logic` holds
  each chip's pin-to-channel table. A second pin on a taken channel is
  refused with `InvalidPin` (a sentence needs a `hal` change, ADR 0018
  step 5's finding). `TEST0` and `TEST1` are chosen on distinct
  channels.
* **IELSR slots.** The ICU links up to 96 (RA6M5, UNVERIFIED) or 32
  (RA4M1, read) of its event sources to NVIC slots at run time. The
  slots are a fixed table in `ra-logic`, written at boot:
  * the console SCI's RXI/TXI/TEI/ERI;
  * the GPT time driver's overflow and compare;
  * one per `IRQn` channel the board offers;
  * one empty slot for the executor (D6).

  The device vector table and `device.x` come from the same table
  (`build.rs`), so a slot and its handler cannot disagree. A tier-0
  test checks that consistency.
* **MMIO allow-list** (`ra-logic::mmio`, on `rp2-logic`'s rule engine by
  path; no third copy of the engine, which `esp-logic` already copied):
  * **Allowed:** `PORT` data and direction registers, and the `PFS` of
    non-reserved pins (the firmware does `PWPR`'s write-protect
    sequence, not the program); GPT channels the firmware does not use,
    for PWM (as LEDC on ESP: no `PWM` class, ADR 0018 D11).
  * **Refused:** SYSTEM (clocks, `PRCR`), `MSTP`, ICU and `IELSR`, the
    WDT and IWDT, FACI and FCACHE, the option-setting memory, the
    console's SCI, the time driver's GPT channel, and the SRAM control
    registers.

  `t/hw/mmio-ra6m5.raku` (`# requires: chip ra6m5`) checks the table
  on the board; host and QEMU keep answering `rp2350`.
* **`LED`**: LED1 on P006, `Led::Gpio { gpio: 6, active_low: false }`
  (read: EK UM, Zephyr dts), so `examples/blink.raku` runs unchanged.

## D14. Testing tiers

### Tier 0 (`just gate`)

* **`ra-logic`**, in `just unit`. It tests every table and board
  definition:
  * register offsets and fields, and the PFS encodings;
  * pin names (the new naming rule, the alias table) and IRQ channels
    with their collisions;
  * the IELSR table against the vector table;
  * the MMIO allow-list;
  * the `RSTSR` → `ResetKind` mapping;
  * the flash plan, the address fence and the FACI command
    sequence model;
  * the GPT tick conversion;
  * the RAM split, the Rust-heap contract and the stack assertion
    (D9);
  * the WDT period arithmetic.
* **`port-common`**: the amended `Flash` trait and the store's
  power-cut tests on a 128-byte-unit `SimFlash` (D8); `RunTime::pin`
  with `u16` numbers and the RA naming rule.
* **The board transcripts on the simulated board** with the EK-RA6M5's
  REPL and image limits. They are the Pico 2's, so this adds a row only
  if they differ.
* **`just check`**:
  * `cargo check --release` of `ports/ra` for `board-ek-ra6m5` in
    both profiles and with `test-commands`, with
    `MICRORAKU_PRELUDE=none`, as the `ports/rp2` lines do: nothing is
    linked there;
  * **one linked build** of the full profile, then the post-link checks
    (D8: nothing in the option-setting memory or the configuration
    area; the RAM-placement check of the loop and the flash writer,
    with no flash calls from RAM code), through a `tools/build-ra -q`
    shaped like `tools/build-esp -q`;
  * the RA4M1 smoke firmware, if D2 is chosen, is checked on
    `thumbv7em` and linked.

  The linked fat-LTO build is the costly part. Its gate time is an
  ESTIMATE to be measured in step 2 and given a budget there,
  comparable to one `tools/build-esp -q` line.

### Tier 1 (`just test-qemu`)

* **No QEMU machine runs RA code** (measured: none exists). FACI, ICU,
  SCI, GPT, the WDT and `RSTSR` are therefore tier 2 only, as the C6's
  port code was in ADR 0018 before the C3 lane.
* **The VM compiled for the RA6M5 is the Pico 2's**: the same target
  and the same code, already run on `mps2-an505` by the existing Pico 2
  M33 lane. That lane stays the VM evidence. **No new lane, no new
  `[qemu]` keys.** An EK split on that lane would need:
  * a new cfg in `ports/qemu` beside its hard-coded 320/128 KiB split;
  * a lane name outside ADR 0018 D13's target-shaped suffixes;
  * a fifth full transcript run in the gate.

  It would differ from the Pico 2 lane by 8 KiB of GC heap, and QEMU's
  statics are not the EK's, so it would not confirm the board's stack.
  D9's tier-0 assertion and tier 2 cover that instead.
* The longest unfed interval (D12) is measured on the existing M33
  lane by icount, as a figure for the status notes, not a new key.
* Later, for M4 boards: `mps2-an386` (Cortex-M4), or `thumbv7em` code
  on the AN505 (as the v6m lane runs v6-M code there).

### Tier 2 (`just test-hw`)

* **`tools/run-hw`**: the probe-rs runner, with the chip from the board
  definition (`xtask board ek-ra6m5 probe_chip`: `R7FA6M5BH`).
  * Each board has two USB serials in `runners.local.toml`:
    `[hw.boards.ek-ra6m5-a] board = "ek-ra6m5", probe = "1366:…:<serial>",
    tty = "<adapter serial>"`. The console tty is found by the
    adapter's serial in sysfs.
  * One lock per physical board, and a reset through probe-rs when the
    board stops answering.
  * Whether probe-rs 0.32's RA6M5 flash algorithm works with the J-Link
    OB is **UNVERIFIED** (one forum report of a verification failure on
    the RA4M1 through the Uno R4 bridge, Rust note). SEGGER's tools and
    `rfp-cli` are the fallbacks, outside the flake.
  * The crash-halt question of D11 is settled first.
* **What runs:**
  * the tier-1 programs;
  * the transcripts, with `t/hw/expected-skips.txt`'s `ek-ra6m5` line:
    the RP2 and ESP chip files, the depth-20 transcripts, and
    `t/hw/edge-storm.raku` and `t/hw/mmio-edges.raku` (chip rp2350);
  * install and autorun of `examples/blink.raku`;
  * the re-install cache test (D8);
  * packages;
  * the `t/hw` files on `TEST0`/`TEST1`, and `t/hw/mmio-ra6m5.raku`;
  * Num;
  * the deliberate overflow (`MSPLIM`), safe boot, and the crash
    record across a watchdog reset (D11's policy);
  * the boot-to-first-feed budget (D12).
* **Every other board's line** in `t/hw/expected-skips.txt` (`pico2`,
  `pico2-tethered`, `pico`, `pico-tethered` and the ESP boards' lines)
  gains `t/hw/mmio-ra6m5.raku` in the same change that adds the file,
  so their runs do not fail the "skips anything else by tag" check.
* **A coverage gap, recorded:** the watchdog-under-edge-storm test
  (`edge-storm.raku`, chip rp2350) does not run on RA. A
  `t/hw/edge-storm-ra6m5.raku` on `TEST0` is later work, and the gap is
  stated in docs/testing.md.

## D15. Budgets

* `[flash]`: `microraku_ek_ra6m5_bytes` and `_tethered_bytes`. The VM
  keys (`vm_bytes_max` and the rest) are already the M33's.
* `[ram]` (exact, with the board prefix): `ek_ra6m5_static_bytes`,
  `_thread_stack_min` and `_ram_code_bytes` from the ELF (M15a), and
  `_gc_free_after_boot_min` and `_rust_heap_idle_bytes` from tier 2
  (M15b). No `[qemu]` keys: D14 adds no lane.
* `[hw.ek-ra6m5]` and `[gc.ek-ra6m5]` as ADR 0014 D8 defined them,
  plus `boot_to_first_feed_us` and the longest unfed interval (D12).
  Timings use hand-set budgets (worst of four runs + 25%) at the
  chosen baud rate (D7), never ratcheted.
* The gate time of `ports/ra`'s linked build (D14), measured in step 2.

## D16. M15 exit criteria

As for M9 (ADR 0018 D14), there are two stages, so a milestone about a
chip cannot close before the chip runs.

**M15a "built"** (no hardware):

1. `just check` checks `ports/ra` for every board definition and
   profile, and links one, with the post-link checks.
2. Tier 0: the `ra-logic` tests, the amended store's 128-byte-unit
   power-cut tests and the RA pin-naming tests pass in `just gate`.
3. Tier 1 is unchanged and passes. The EK's stack assertion (D9) holds
   with the ELF's statics.
4. `[flash]` and the ELF `[ram]` keys are recorded, and the firmware
   fits its region.
5. Step 1's `thumbv7em` measurements are written into this ADR's status
   notes, and D1's verdict stands or is reopened by them.
6. Docs: AGENTS.md (done in step 2), design.md, `docs/testing.md`, and
   `docs/board.md`: an RA section with the EK-RA6M5, its USB-UART
   wiring and the `rfp-cli` procedure, and the RA4M1 "not supported,
   and why". `docs/milestones.md` gets the M15 row.

**M15b "on silicon"** (an EK-RA6M5 with a USB-UART):

**Entry risk**, checked first: the kit's DLM state and TrustZone
boundaries allow a flat secure image to boot and be debugged under
probe-rs, after D5's `rfp-cli` procedure if needed. If not, M15b stops,
and an amendment decides.

7. `just test-hw` passes with exactly the expected skips.
8. `examples/blink.raku` installs and autoruns after a reset.
9. A deliberate stack overflow ends in a reset that safe boot reports,
   and a crash loop stops autorun. This may be SKIP on probe-rs only
   under D11's recorded reason.
10. The re-install cache test passes; the crash record survives a
    watchdog reset (with criterion 9's caveat); probe-rs flashes and
    resets the board.
11. `[hw.ek-ra6m5]` (with `boot_to_first_feed_us`), `[gc.ek-ra6m5]` and
    the after-boot `[ram]` keys are recorded, and the WDT period meets
    D12's factor against the measured unfed interval.

Rules:

* The FPB-RA6E1 and D2's smoke firmware do not gate M15.
* ADR 0019's releases carry no RA firmware until its own amendment
  (header).
* A later failure reopens M15b.

## Implementation plan (M15, in order)

Nothing starts before the user approves M15 and its position (OQ 7).
The one exception is step 1, if the user allows it before M10 closes.

1. **Measure the RA4M1 verdict** (no hardware, no repository change, no
   change to the user's global toolchain). In a throwaway worktree, use
   a toolchain with `thumbv7em-none-eabihf` from `nix develop` with a
   rust-overlay target added in that worktree only, or from a
   `RUSTUP_HOME`/`CARGO_HOME` under the scratchpad. At the release
   settings, build:
   * (i) the core crates;
   * (ii) `ports/qemu`'s VM-only suite firmware, with its Armv8-M-only
     code (`MSPLIM`, under `cfg(not(v6m))`) stubbed and the target
     switched (edits listed in the notes);
   * (iii) a **UART-only tethered firmware without USB**: a throwaway
     crate with `board-runtime` (`--no-default-features`), a polled-UART
     `Transport` and a stub `Flash`, linked with the prelude blob.

   Record `llvm-size` and the RAM-placed sizes. (iii) is the D1.3
   trigger artifact, a **lower bound** on a real port (no clocks, ICU
   or FACI code). Exit: D1's ESTIMATE rows have measured `thumbv7em`
   figures in the status notes. If (iii) with its prelude came in at or
   below ≈ 200 KB, D1 is reopened before step 2.
2. **`ra-logic`, the amendments and the `ports/ra` skeleton.**
   * The RA6M5's register map and tables, read from its hardware
     manual with section and page: IELSR count, `RSTSR0/1/2` with
     `CWSF`, the WDT and its clock, PCLKB's other users, the retained
     memories, the erase-time maxima, endurance. Also the EK-RA6M5's
     free header pins on distinct IRQ channels.
   * The board definition and `layout::RA6_2MB`.
   * The `port_common::board` widening and naming rule, and the
     `port_common::flash` program unit with the store's padding,
     combining buffer and 128-byte power-cut tests.
   * `build.rs`: memory.x, device.x, the vector table from the IELSR
     table.
   * The post-link checks and `tools/build-ra -q`; `xtask board --port
     ra`; `cargo tree` against D6.
   * **AGENTS.md's crate rows and `just check` lines**;
     **`tether::front` and `port-host --chip` learn `ra6m5`**.

   Exit: tier-0 tests in the gate, including the 128-byte-unit store
   tests; `just check` checks every profile and links the skeleton (by
   construction unrun); the gate-time cost measured and budgeted.
3. **Optional, the user's call (D2): the RA4M1 smoke firmware** on the
   Uno R4 WiFi, after OQ 4 and OQ 6 are answered. This step lists and
   makes the toolchain change (`thumbv7em-none-eabihf` in
   `rust-toolchain.toml` and `embedded_targets`), the justfile and
   AGENTS.md target lists, and ADR 0019's toolchain-manifest note. The
   order:
   * the probe-rs wrapper and command allow-list;
   * a read-back of the 256 KB code flash **and the 8 KiB data flash**;
   * the dry-run flash;
   * the first upload by `bossac`.

   Exit: D2's checks recorded, the data-flash block restored, and an
   Arduino sketch uploads and runs afterwards.
4. **Host side**: `tools/run-hw`'s RA pool (probe-rs chip from the
   definition, selection by the probe's serial, the tty by the
   adapter's serial, probe-rs sessions ended before the crash tests).
   Exit: `just run-hw-selftest` covers an RA pool with fake sysfs.
5. **The EK-RA6M5 firmware**, in sub-steps, each with a host-testable
   exit in `ra-logic` first:
   * **5a. Reset and clocks.** The `rfp-cli` read procedure written into
     docs/board.md (D5). Then the reset prologue (the SRAM write and
     its excluded range), clocks to 200 MHz with PCLKA/B/D, `MSPLIM`,
     the bank-mode check. Exit: the prologue's range test and the
     clock-divider arithmetic in tier 0.
   * **5b. Time and interrupts.** The GPT time driver with its
     conversion, the IELSR table, the executor slot, the ICU. Exit: the
     conversion and the 32→64-bit extension logic tested; IELSR and
     vector table consistent.
   * **5c. Console, watchdog, resets.** The SCI console with its ring
     and overrun count; the WDT, `RSTSR`, the crash record, safe boot.
     Exit: the WDT arithmetic and the `RSTSR` → `ResetKind` table
     tested.
   * **5d. Pins.** Pins, edges, the LED, the MMIO table. Exit: PFS
     encodings, pin names and channel collisions tested.
   * **5e. Flash.** The FACI writer from RAM, with the fence, the
     command allow-list, FCACHE invalidation and the XIP CRC check;
     the RAM-placed loop; `HELLO` with chip `ra6m5`. Exit: the FACI
     sequence model against a fake register file, and the
     RAM-placement check that the writer makes no flash calls.

   Step exit: it links; the post-link checks pass; `[flash]` and the
   ELF `[ram]` keys are recorded (M15a criteria 1-4).
6. **Docs** (M15a criterion 6); M15a recorded.
7. **Tier 2 on the EK-RA6M5** (M15b):
   * first the entry risk (D5, D16);
   * then D11's crash-halt check;
   * then the baud rate (D7);
   * then the full run.

   Afterwards the FPB-RA6E1, if bought.

## Rejected

* **Porting today's design to the RA4M1** (D1): 1.82× its usable flash
  (an upper bound) and 3× its SRAM, with no room for a program.
* **A "MicroRaku Lite" redesign for 32 KB as part of M15** (D1, option
  b): a second language profile, builtin set, build id and transcript
  set, with flash still short after every listed cut.
* **Staging that redesign after the RA6M5** (D1, option c): it commits
  to the Lite profile without a measured way to close the flash gap.
* **Boot objects in flash as an RA4M1 enabler** (D1.4): on the RA4M1 it
  spends flash that is already missing. It stays its own ADR, for every
  board.
* **Repurposing the Uno R4 WiFi's ESP32-S3 by default** (D2): it
  removes the RA4M1's console, probe and upload path and adds no chip
  coverage.
* **Flashing anything at `0x0`-`0x3FFF` of the Uno R4 WiFi, running
  `probe-rs erase` or `--chip-erase` on it, or writing any RA part's
  option-setting memory or configuration area** (D2, D8): brick and
  lock-out risk. Enforced by the probe-rs wrapper, the writer's fence
  and command allow-list, and a post-link check.
* **Any DLM transition, or TrustZone boundaries other than flat** (D5):
  a DLM transition can lock debug or boot permanently, and a flat
  image needs no partition.
* **ra-hal and ra-metapac** (D6): LGPL-3.0-or-later (read) in firmware
  shipped as binaries; young, one maintainer, no flash module.
* **A PAC crate in M15** (D6): a new dependency and a licence notice
  for a dozen register blocks we can tabulate and test.
* **Renesas FSP through C bindings** (D6): a C toolchain and a foreign
  runtime model.
* **A 128 MHz system clock for an exact 1 MHz GPT count, or a per-port
  embassy-time tick rate** (D6): a 36% speed cost, or a tick rate that
  differs between ports.
* **Native USBFS CDC as the M15 console** (D7): a USB stack before
  anything needs it, and the J-Link cable stays anyway.
* **RTT through probe-rs as the console** (D7): a new tether transport,
  and a probe session held for every console.
* **The Arduino Portenta C33 or the SparkFun Thing Plus RA6M5 as the
  primary board** (D3): SWD and a UART path need a carrier or are
  unverified.
* **An EK-RA6M5 split on the M33 QEMU lane** (D14): a fifth transcript
  run and a new cfg and lane name, to confirm nothing QEMU can confirm.
  The tier-0 stack assertion and tier 2 do it instead.
* **`thumbv7em-none-eabihf` in the toolchain for M15's boards** (D5):
  nothing M15 ships needs it.
* **A data-flash header plan in M15** (D8): it needs a `FlashPlan`
  change to save 64 KiB of 2 MiB.
* **Dual-bank mode with code-flash background operation** (D8): it
  halves the usable plan and needs option-setting writes.

## Later work

* **Boot objects in flash** (its own ADR, from ADR 0016 D3's reserved
  bits): ≈ 50 KB more GC heap on every board. **With a per-board
  `RUST_HEAP_LIMIT` enforced by the host** (D1 lever 2, its own
  decision), it makes the 128 KB RA4M2/RA4M3/RA4E1 class boot tethered
  (D1.4, ESTIMATE).
* **ADR 0019's RA amendment** after M15b: artifacts, `flash` through
  probe-rs, `doctor`, udev, the manifest's `usb` section, `--board
  auto`, and the verifier row (header).
* **Native USBFS CDC** (an embassy-usb driver of our own) and M10's USB
  drive on RA boards; USBHS on the RA6M5.
* **More RA boards:**
  * the FPB-RA6E1 (256 KiB);
  * RA8 (FPB-RA8E1, EK-RA8M1: SCI_B, ULPT, hardware f64, an
    `mps3-an547` stand-in lane);
  * the M4 RA6 parts (RA6M1-M3), with `thumbv7em` and an `mps2-an386`
    lane;
  * MRAM-based RA8 parts, with a different store driver.
* **Header copies in data flash** (higher endurance, small erase
  blocks).
* **`t/hw/edge-storm-ra6m5.raku`**, which closes D14's coverage gap.
* **The MMIO rule engine moved into `port-common`**, so that `rp2-logic`,
  `esp-logic` and `ra-logic` share one copy. It is not done in M15,
  because `ports/esp` is being edited elsewhere.
* **The RA4M1 on the Uno R4 WiFi as an I/O co-processor** of a MicroRaku
  board over a UART: an RA4M1 Arduino sketch, not MicroRaku on the
  RA4M1.
* **A "MicroRaku Lite" research ADR**, only if D1.3's measured trigger
  holds.

## Consequences

* "Renesas support" means the RA6 class first. The EK-RA6M5 runs the
  same firmware shape as the Pico 2, with its own port, logic crate and
  board definition.
  * **Costs:** one new port workspace, one board purchase plus a
    USB-UART adapter, and two `port_common` amendments (`u16` pins and
    the RA naming rule; a flash program unit with the store's padding).
  * **Unchanged:** no core crate, format, protocol or PROFILE.md
    change, and no new dependency crate. One host tool, `rfp-cli`,
    lives outside the flake.
* The board the user owns does not run MicroRaku. If the user chooses,
  it can serve as a peripheral bring-up board for the shared RA code
  (D2), keeping its Arduino bootloader and, after a restore, its
  EEPROM data.
* `ports/ra` carries its own register tables instead of a PAC: more
  code in `ra-logic`, every address host-tested, and no licence notice
  for Renesas SVD content.
* RA boards are flashed and reset through their debug probe
  (probe-rs), and their console is a separate USB-UART on a header. So
  `--board PORT` is required, not `auto`; `--hard-reset` does not
  apply; and tier 2 names two USB serials per board.
* Tier 1 runs the RA6M5's VM code (the Pico 2's) but none of its port
  code. FACI, ICU, SCI and the WDT are tested in tier 0 as models and
  tables, and on silicon only as code.
* The RA4M1 has a written, numeric "no", and a measured trigger for ever
  revisiting it.

## Open questions

For the user (each is a decision this ADR cannot make):

1. **Buy a board?** The EK-RA6M5 is recommended: ≈ $57 or ≈ €51 (read
   by critic c0), **plus a USB-UART adapter** for its console, such as
   a second Raspberry Pi Debug Probe (≈ $12, ESTIMATE). The
   alternatives:
   * the Portenta C33 (≈ $64; needs a carrier for SWD);
   * the SparkFun Thing Plus RA6M5 ($49.95; SWD and UART access
     unverified);
   * the FPB-RA6E1 (≈ £22), as an optional second board.

   Without a purchase, M15 can close M15a only, and nothing of
   MicroRaku runs on Renesas silicon.
2. **What "support renesas" means to you.** Either the RA family on a
   board that can run it (this ADR), or specifically the Uno R4 WiFi
   you own, which cannot (D1). If the latter, the paths are question 3,
   or a research ADR for a reduced "Lite" profile with no promise that
   it fits.
3. **Repurpose the Uno R4 WiFi's ESP32-S3?** Recommended no (D2). If
   yes:
   * MicroRaku runs on the S3 as an ADR 0018 board;
   * the RA4M1 loses its USB console, probe and upload path until the
     bridge firmware is restored with esptool/espflash (`ESP_DOWNLOAD`
     on header J6 to GND at power-up);
   * back up the S3's 8 MB flash first.
4. **Run the RA4M1 smoke firmware (D2) on the Uno R4 WiFi?** And is
   flashing **behind** the Arduino bootloader acceptable, through
   `bossac` first, then probe-rs through the wrapper that refuses
   erases below `0x4000`? Things to know before answering:
   * The data-flash test overwrites one 1 KiB block of Arduino's EEPROM
     area. It is restored from the backup afterwards, but a sketch's
     stored data is at risk if the restore fails.
   * Any Arduino sketch upload replaces the app area.
   * If the bootloader itself were ever damaged, it is restored by
     holding MD low through the bridge (open its CDC port at **2400
     baud**) and writing `dfu_wifi.hex` with Renesas's `rfp-cli`, or by
     writing the same hex at `0x0` over SWD (pyOCD did it in one
     report; ESTIMATE that probe-rs can).
   * Full read-backs of code and data flash come first.
5. **Licence policy**: confirm that LGPL HALs (ra-hal) stay out of
   firmware M10 ships as binaries, and that Renesas-terms PACs need an
   ADR before use (D6).
6. **`thumbv7em` in the gate**: only with a `thumbv7em` firmware in the
   tree (D5), or now, so the core crates are checked for the M4 ahead of
   any board? Step 3 needs this answered first.
7. **Approve M15 as a milestone, and where it goes**: after M10 (this
   ADR's proposal), or interleaved with it (for example before M10's
   drive work)? And may step 1, a measurement with no repository change,
   run before M10 closes?
8. **Your setup steps, as ADR 0019 D13 makes udev steps yours**: a udev
   rule and permissions for the J-Link OB (`1366:xxxx`) and the USB-UART
   tty; running `rfp-cli` (a Renesas account download) for D5's
   procedure; and attaching the EK with its adapter to the tier-2 desk
   beside the Pico 2 and the ESP boards.

Still UNVERIFIED, decided by the steps that name them:

* RA6M5 (step 2, from its hardware manual): endurance; IELSR count;
  the `RSTSR` bits and `CWSF`; whether the WDT is clocked by PCLKB and
  its write-once rule; what else uses PCLKB; the standby SRAM's and
  backup registers' retention across resets; whether SRAM needs writing
  before reads; erase-time maxima; the SCI0 receive FIFO depth.
* EK-RA6M5 (step 2, from the EK UM): free header pins on distinct IRQ
  channels; the external debug header and the jumper that disables the
  OB (D7's alternative); whether J-Link can switch target power (D11's
  fallback).
* Tools (steps 5a, 7):
  * probe-rs 0.32's RA6M5 flash algorithm with a J-Link OB;
  * the kit's DLM state and boundaries (M15b's entry risk);
  * vector catch after probe-rs's reset, and `DBGSTOPCR` (D11);
  * the USB-UART's maximum reliable baud and its USB IDs;
  * whether `rfp-cli` runs from Nix.
* RA4M1 (step 1, and step 3 if chosen):
  * `thumbv7em` code and stack sizes;
  * whether SRAM is kept across WDT, software and pin resets;
  * whether a software reset releases the WDT's write-once lock;
  * probe-rs through the bridge's CMSIS-DAP: v1 or v2, reliability,
    reset through its RES line, and whether it erases only the blocks
    it writes;
  * whether a 32.768 kHz crystal is fitted;
  * the ESP32-S3 module's PSRAM (none by its `N8` suffix).

## Review

Two critics reviewed the draft on 2026-12-04:

* **critic c0** on the hardware: against the EK-RA6M5 v1 User's
  Manual, the FSP's `bsp_feature.h` for ra6m5, Zephyr's EK-RA6M5 files,
  Renesas's TrustZone notes, the crates.io API, and `probe-rs chip info`
  runs;
* **critic c1** on project fit and testing: against the repo.

The reviser checked each finding against what was available:

* **Repo citations, all as stated:** `ports/common/src/board.rs` (`u8`
  pins, the two-digit, no-leading-zero parser, `RUST_HEAP_IDLE`,
  `validate`, `check_rust_heap`), `flash.rs` and `store.rs` (NOR
  contract, 64-byte header commit, byte-wise power cuts),
  `safeboot.rs` (`ResetKind::Other` "not a crash"), `txdrain.rs`
  (drop policy for transports that cannot sense a reader),
  `tools/run-hw` (the RP2350 probe-rs overflow SKIP),
  `ports/rp2/src/safeboot.rs` (`bkpt` loop, `WATCHDOG_US`),
  `ports/qemu/src/tether/heap.rs` and `tools/test-qemu-tether` (the
  lane split and suffixes), the justfile's `ports/rp2` and
  `build-esp` lines, `ports/qemu/Cargo.toml` (no Embassy),
  `crates/tether/src/front.rs` (the unknown-chip fallback),
  `t/hw/expected-skips.txt` and `edge-storm.raku`, and ADR 0019's
  flash, udev and D13 rows.
* **Re-read from primary sources:** the FSP `bsp_feature.h` for ra6m5
  (flash geometry, GPT divider steps, `SCI_CLOCK` PCLKA, DLM and
  TrustZone flags, 32-bit GPT mask, IRQ mask, IWDT); Zephyr's
  `ek_ra6m5.dts` (console on SCI0, LEDs P006-P008 active high, buttons
  P005/P004, 24 MHz crystal, PLL /3 ×25), its pinctrl (SCI0 on P411/P410)
  and its `doc/index.rst` (no VCOM, the `rfp` runner partitions first,
  J6); the crates.io API for ra-hal (both versions LGPL-3.0-or-later).
* **Measured:** `probe-rs chip info R7FA6E10F` (1 MiB, 256 KiB).
* **Not re-read** (taken from c0 and labelled so): the EK UM itself,
  the EK prices, the Renesas TrustZone blog, ra-metapac's licences, and
  cortex-m-rt 0.7.5's `#[pre_init]` deprecation.

No code was built or run in review.

### Accepted

| Finding | Severity | Change |
| --- | --- | --- |
| c0-1: the EK-RA6M5's J-Link OB has no VCOM; Renesas and Zephyr use SCI0 on Pmod 2 through an external USB-UART | high | D7 rewritten: SCI0 P411/P410 through the Debug Probe's UART, bought with the kit (OQ 1); two USB serials per board in `runners.local.toml`; RTT and native USB weighed again and rejected; the "one cable" argument removed from D3, D7, Rejected and Consequences; EK facts (part, crystal, LEDs, buttons) filled in from the UM and Zephyr's dts |
| C1-01: D13's pin names and numbers do not fit `port_common::board` (`u8`, two digits, no leading zero) | high | Header: a `port_common::board` amendment (`u16` pins, the `P` + port + two-digit bit rule, the alias table); D13 restated; ADR 0019's deferred blob noted |
| C1-02: the store and `Flash` trait assume NOR; FACI programs whole 128-byte units once per erase | high | Header and D8: `program_unit()` and the once-per-erase rule, the header record padded, a combining buffer in the store, the power-cut tests on a 128-byte-unit `SimFlash` in step 2's exit and M15a |
| C1-03: probe-rs plus the rp2 crash policy (halt when `C_DEBUGEN`) would make criteria 9-10 unpassable | high | D11: RA never halts on a crash; `run-hw` ends the probe-rs session first; vector catch and `DBGSTOPCR` UNVERIFIED and checked first in step 7; criteria 9-10 may SKIP only with that recorded reason |
| c0-2: the GPT cannot count at exactly 1 MHz from 200 MHz (prescaler powers of four) | medium | D6: option A (PCLKD/64 = 1.5625 MHz, µs = ticks × 16 / 25, alarms rounded up), a `ra-logic` conversion test, size re-estimated at 200-300 lines; B and C rejected with their costs |
| c0-3: no recovery or setup tool for the RA6M5's TrustZone/DLM state | medium | D5: `rfp-cli` outside the flake, with a written read/set-flat procedure that never requests a DLM transition; the kit's state is M15b's entry risk (D16); OQ 8 |
| c0-6: the 128 KB-class figure used a 24 KiB Rust heap, which breaks the global contract | medium | D1.4: boot objects in flash **plus** lever 2; figures under today's contract (40,851 B / 24,467 B of GC heap) next to the 24 KiB one; Later work and D3 restated |
| c0-7: the Uno R4 safeguards covered only the ELF, not the probe-rs commands; the data-flash test overwrites EEPROM data | medium | D2: a probe-rs wrapper and command allow-list, both flashes backed up, a dry-run comparison of `0x0`-`0x3FFF`, `bossac` for the first upload, the data-flash test only on the last 1 KiB and restored; OQ 4 tells the user |
| C1-06: the gate cost was judged against `ports/rp2`, which is only `cargo check`ed | medium | D14: `cargo check` for both profiles and `test-commands`, one linked build plus post-link checks through `tools/build-ra -q`; gate time measured and budgeted in step 2 (D15) |
| C1-07: M15's approval and placement are the user's decision | medium | Status reworded to "proposes"; OQ 7 (approval, position, step 1 before M10) and OQ 8 (udev, `rfp-cli`, attaching the EK) |
| C1-08: ADR 0019's matrix line ignored the artifact, flash tool, udev, `--board auto` and verifier gaps | medium | Header: RA stays out of ADR 0019's matrix until a later amendment triggered by M15b, with the needed items listed; Later work |
| C1-09: `ResetKind::Other` is "not a crash"; the table needed every row's kind and `CWSF` | medium | D12: the fault flags map to `Watchdog` (a crash below Raku) with the raw flag in `INFO`; every row has a kind (none set → `Host`, cold start → `PowerOn`); `CWSF` read in step 2; no `safeboot` change |
| C1-10: step 5 was too large and its exit trivial; AGENTS.md and `tether::front` came too late | medium | Plan: step 5 split into 5a-5e, each with a host-testable `ra-logic` exit; AGENTS.md rows, `just check` and `tether::front`/`--chip` moved into step 2 |
| C1-11: step 3 omitted the toolchain change and the data-flash backup; `bossac` contradicted D7 | medium | Step 3 lists the toolchain, justfile, AGENTS.md and ADR 0019 manifest changes and needs OQ 6 first; data flash backed up; `bossac` a documented exception to D7's rule (D2, D7) |
| C1-12: `txdrain`'s drop rationale does not apply to a UART; no baud, throughput, flow control or overrun story | medium | D7: `txdrain` as a ring only; 921,600 or 115,200 baud with throughput and install-time ESTIMATEs; overruns counted in `INFO`, tether frames protected by CRC retry, plain-console type-ahead during erases may be lost and documented |
| c0-8: facts that could be upgraded or corrected (flash geometry, RA6E1, licence, FPU wording, Embassy citation, EK price, BGO wording) | low | Measurements: geometry and RA6E1 now read/measured; ra-hal licence read; D10's FPU list corrected (RA2 none, RA8 double); D6 cites `ports/rp2`'s crates and versions; EK price from c0's listings; D8 reworded to "in linear mode" with a bank-mode boot check |
| c0-9: D1's RAM sums did not reproduce; the gateable-features row overstated the gap | low | D1: terms shown (172,372 B, 5.26×; 201,044 B with a 48 KiB stack); the 260-290 KB row marked an upper bound; the D1.3 trigger is measured on a UART-only `thumbv7em` firmware (step 1 (iii)) |
| c0-10 + C1-15: an all-SRAM write cannot run in `__pre_init` on the stack it overwrites; the standby SRAM was not named | low | D9: a `global_asm!` reset prologue with 32-bit stores and no stack, then cortex-m-rt's `Reset`; the excluded range tested; D12: the 1 KB standby SRAM as the crash record's first candidate, VBATT registers second, SRAM0 `.uninit` last |
| C1-13: other boards' skip lists and the edge-storm coverage gap | low | D14: `mmio-ra6m5.raku` added to every other board's line in the same change; the EK's line lists `edge-storm.raku` and `mmio-edges.raku`; the gap recorded, `edge-storm-ra6m5.raku` in Later work |
| C1-14: step 1's artifact was undefined, `ports/qemu`'s tether firmware does not build for `thumbv7em`, and `rustup target add` changes global state | low | Step 1 names three artifacts (core crates; the suite firmware with listed edits; a throwaway UART-only tethered firmware, a lower bound) and a toolchain local to the worktree or scratchpad |
| C1-16: D6's Embassy citation and D1's 296 B gap | low | D6 cites `ports/rp2/Cargo.toml` with versions (same as c0-8(e)); the Measurements row quotes the components and the key separately and marks the 296 B difference UNVERIFIED |

### Accepted in part

| Finding | Severity | Adopted | Not adopted, and why |
| --- | --- | --- | --- |
| c0-4: the writer itself could touch vectors, boot blocks or option memory | medium | D8: an address fence (`OutOfRange` outside slots, headers and littlefs; nothing at or above 2 MiB), a `const` FACI command allow-list, a tier-0 FACI sequence model against a fake register file, and the RA4M1 data-flash fence | The post-link or disassembly check that the configuration-set command byte never appears as an immediate store: the compiler may build the constant in ways such a scan cannot see, so it would give false comfort. The enum-only command path, tested in tier 0, does that job |
| c0-5: the WDT period was a choice presented as forced, with no measured bound | medium | D12: PCLKB named as the choice (2.7 / 5.4 / 10.7 s), SCI on PCLKA read from the FSP, tentative PCLKB 12.5 MHz; the longest unfed interval measured on the M33 lane and on tier 2; a measured `boot_to_first_feed_us` budget; the write-once consequence spelled out | "Keep the Picos' margin ratio": the Picos' longest unfed interval was never measured, so their ratio is unknown. A stated factor (period ≥ 4× the measured bound) replaces it |
| C1-04: crate-table rows missed `rp2-logic`, the `ports/qemu` edge and the MMIO engine's home | medium | `rp2-logic` added to both RA rows; the MMIO engine used from `rp2-logic` by path (no third copy); moving it into `port-common` is later work | The `ports/qemu` row amendment: with C1-05 accepted, no EK split runs on the QEMU lane, so `ports/qemu` gains no `ra-logic` edge |

C1-05 was accepted in the form its first option offered: a tier-0
`const` stack assertion replaces the planned lane, the Pico 2's M33 lane
stays the VM evidence, D9 says tier 2 settles the stack, and the
`[qemu]` keys are dropped. It is counted with the accepted findings:

| Finding | Severity | Change |
| --- | --- | --- |
| C1-05: the EK split on the M33 lane needed a new cfg, a lane name, a fifth transcript run, and would not confirm the board's stack | medium | D9, D14, D15, D16: no new lane, a `ra-logic` stack assertion (≥ 48,688 B, statics from the ELF in M15a), the `-ek-ra6m5` `[qemu]` keys dropped, the Rejected entry added |

### Rejected

| Finding | Severity | Why not |
| --- | --- | --- |
| none | | Every finding was confirmed against the repo or a primary source, or (for c0's EK UM, prices and blog) is consistent with what the reviser could read (Zephyr's console and docs). The parts not adopted are listed above |

Counts: 26 findings; 23 accepted, 3 accepted in part, 0 rejected.
