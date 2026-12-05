# MicroRaku on a Raspberry Pi Pico 2

How to put MicroRaku on a Pico 2, talk to it from your computer, run
programs, and make one start at power-up. The design behind it is in
`docs/adr/0010-tethered-protocol-and-install.md`.

> **Status (2026-12-03).** Runs on a Pico 2 (RP2350 A4): the console,
> the tethered REPL, programs, installs with autorun (M2), and the event
> path from real pin edges and timers to `whenever`, measured (M3: see
> "Measured on a Pico 2"). `just test-hw` passes 71/71. Steps still
> marked **(unverified)** need a Debug Probe, a button or another OS.
> The standalone REPL (M4, "The standalone REPL") is implemented and
> tested on the host simulator, the QEMU board and a Pico 2 (`just
> test-hw` drives it over the USB console).


With `microraku --board` the compiler runs on your computer and the VM on
the board: it compiles each program (or REPL line) to bytecode, checks
it, sends it over USB, and the board verifies and runs it, streaming the
output back. The board also has the compiler itself: any serial terminal
is a REPL (see "The standalone REPL"). An installed program is stored in the board's flash and
runs at every power-up, also without a computer.

## What you need

| Item | Why |
| --- | --- |
| Raspberry Pi **Pico 2** (RP2350A) | the board; its LED is GPIO 25. (On a Pico 2 W the LED hangs off the wireless chip, so `Pin.new(25)` does not light it.) |
| A USB **data** cable (micro-USB) | power, flashing in BOOTSEL mode, and MicroRaku's console |
| Optional: Raspberry Pi **Debug Probe** | flashing over SWD with `probe-rs` and recovering a stuck board without pressing BOOTSEL |
| Optional: an LED + 330 Ω resistor, a push button, a breadboard | `examples/button.raku` (button between GPIO 15 and GND) |

### Boards

The firmware (`ports/rp2`) is built per board; each board's values are a
definition in `ports/rp2/logic/src/boards.rs` (ADR 0014 D6), printed by
`cargo run -p xtask -- board NAME`:

| Board | Chip | Flash | RAM split (full profile) | REPL `max_depth` | Standalone REPL |
| --- | --- | --- | --- | --- | --- |
| `pico2`: Raspberry Pi Pico 2 | RP2350A (Cortex-M33, 150 MHz) | 4 MiB | GC heap 320 KiB, Rust heap 128 KiB, the stack the rest (~49.6 KiB) | 32 | yes |
| `pico`: Raspberry Pi Pico (built since M6 step 5; not run on a Pico 1 yet) | RP2040 (Cortex-M0+, 125 MHz) | 2 MiB | thread stack 32 KiB, handler stack 4 KiB + 1 KiB guard, Rust heap 64 KiB, the GC heap the rest: 141,840 B (79,648 B free after boot on the rp2040js emulator; UNVERIFIED on a board) | 20 | yes, if a Pico 1 meets ADR 0014's acceptance |
| `nano-rp2040`: Arduino Nano RP2040 Connect (run on the board since 2026-12-04: 119 of 119 in three runs; see "The Arduino Nano RP2040 Connect") | RP2040, as the Pico | 16 MB, of which the Pico's 2 MiB plan is used | the Pico's | 20 | as the Pico |

Num is a double on both chips. On the RP2040, add, subtract, multiply
and divide go through its boot ROM (ADR 0014 D4, with the RP2040 chip
support of M6 step 5), which flushes subnormal results to zero (below
about 2.2e-308): a documented divergence, checked by `t/hw/num-rom.raku`
on a Pico 1. Subnormal operands, which the ROM would read as zero, take
the IEEE path, so `1e-310 * 1e10` is about 1e-300 as on the host; so do
NaN, ±Inf and division by zero, and everything else is IEEE as on the
host (`t/spec/num-edges.raku`). `t/hw/num-bench.raku` records the Num
micro-benchmarks of each board (`[hw.<board>] num_*_us`).

Either can be built without the compiler (`--no-default-features`, the
tethered profile): programs and REPL lines then come from `microraku
--board`, and the board says so wherever you would look (ADR 0014 D3):

* the banner, at boot and when a terminal connects:

  ```text
  microraku 0.1.0 on pico2 (tethered-only; bytecode 1.2, tether protocol 1)
  This board has no compiler: run programs and the REPL from your
  computer with `microraku --board PORT` (docs/board.md).
  no program installed
  Commands: :run, :info, :reset, :bootsel, :help.
  ```

* Raku typed at the console gets one line and the prompt back: `This
  board is tethered-only (no compiler): use microraku --board PORT on your
  computer, or :run for the installed program.` (`t/repl/tethered-only.txt`
  pins it);
* `microraku --board PORT --info` prints `repl  tethered-only (no compiler
  on the board)`; a standalone board prints `repl  standalone` and its
  `max-depth`.

Programs see the board through the `Board` module: `Board::name()`
(`pico2`, `pico`, `nano-rp2040`; `sim` on the host, `qemu` under QEMU) and
`Board::chip()` (`rp2350`, `rp2040`: the register map a program sees, so
the host and QEMU, which simulate an RP2350's registers, say `rp2350`). A
pin may be named as the board names it, `Pin.new('LED', :out)` or
`Pin.new('GP15', :in)`; a board without such a pin dies as for a bad pin
number (`this board (pico2) has no pin named LED2`). The names are looked
up when the program runs, so one compiled program runs on every board of
one checkout.

Wiring the Debug Probe (optional): its **D** port to the Pico 2's 3-pin
**SWD** header (SWCLK, GND, SWDIO) with the cable that comes with it. The
probe's **U** (UART) port is not used by MicroRaku. Power the Pico 2 from
its own USB port: that is also MicroRaku's console.

## Your computer: udev rules (NixOS)

The design keeps udev rules in the NixOS configuration. Add to
`configuration.nix` (or a module) and run `nixos-rebuild switch`. The
rules go in as a package so that they sort before systemd's
`73-seat-late.rules`, which turns the `uaccess` tag into an ACL for the
desktop user (`services.udev.extraRules` lands in `99-local.rules`, too
late for `uaccess`):

```nix
{ pkgs, ... }:
{
  services.udev.packages = [
    (pkgs.writeTextFile {
      name = "microraku-udev-rules";
      destination = "/etc/udev/rules.d/70-microraku.rules";
      text = ''
    # Raspberry Pi Debug Probe (CMSIS-DAP): probe-rs
    SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000c", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    # RP2040 (the Pico, the Nano RP2040 Connect) and RP2350 in BOOTSEL mode: picotool
    SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="0003", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000f", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    # microraku's console (USB CDC; pid.codes test ID 1209:0001)
    SUBSYSTEM=="tty", ATTRS{idVendor}=="1209", ATTRS{idProduct}=="0001", MODE="0660", GROUP="dialout", TAG+="uaccess"
    # ESP32 boards' USB-Serial-JTAG (C3, C6, S3; 303a:1001 on every chip):
    # the console (tty), and the USB device for `xtask usb-reset` (ADR 0018)
    SUBSYSTEM=="tty", ATTRS{idVendor}=="303a", ATTRS{idProduct}=="1001", MODE="0660", GROUP="dialout", TAG+="uaccess"
    SUBSYSTEM=="usb", ATTRS{idVendor}=="303a", ATTRS{idProduct}=="1001", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    # Keep ModemManager from probing the console with AT commands
    ATTRS{idVendor}=="1209", ATTRS{idProduct}=="0001", ENV{ID_MM_DEVICE_IGNORE}="1"
    ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000c", ENV{ID_MM_DEVICE_IGNORE}="1"
    ATTRS{idVendor}=="303a", ATTRS{idProduct}=="1001", ENV{ID_MM_DEVICE_IGNORE}="1"
      '';
    })
  ];
  users.groups.plugdev = { };
  users.users.YOU.extraGroups = [ "dialout" "plugdev" ];
}
```

Replace `YOU` with your user name and log in again. `uaccess` covers a
local desktop session; the groups also cover SSH sessions (they need the
new login). On other distributions put the same rules in
`/etc/udev/rules.d/60-microraku.rules` and run `sudo udevadm control
--reload && sudo udevadm trigger`. (Unverified with a board attached.)
Without the `2e8a:0003` rule picotool cannot open an RP2040 in BOOTSEL;
it was added when the Nano RP2040 Connect needed it (2026-12-04).

Tools: the repository's Nix flake has `probe-rs` and the Rust toolchain
(`nix develop` or `direnv allow`). `stty` (coreutils) must be on `PATH`:
`microraku --board` opens the serial port and then runs `stty raw -echo
clocal min 0 time 1` on it (GNU and BSD `stty` alike). On macOS use the
callout device, `/dev/cu.usbmodem*` (unverified).

## Flash the firmware (unverified)

The firmware and the **prelude** (MicroRaku's builtins written in Raku,
compiled to bytecode) go into flash together: the board refuses to start
its VM with a prelude from another build, and says so. The firmware build
compiles the prelude with the host `microraku` and links it into the same
ELF at its flash address (`0x10202000`), so every way below writes both.

First build the host tool; the firmware's build uses it. It is looked for
in `$CARGO_TARGET_DIR` (if you set one) and `<repo>/target`, newest of
`release`, `test-fast` and `debug`; `MICRORAKU_BIN=/path/to/microraku`
picks one explicitly (`ports/rp2/build.rs`):

```sh
cargo build --release -p port-host     # target/release/microraku
```

`ports/rp2` is one firmware for the rp2 boards (ADR 0014): a build names
its board with a Cargo feature (`board-pico2`, `board-pico`,
`board-nano-rp2040`) and its chip's target, and the build script refuses anything else with one
sentence. Cargo names every build `microraku-rp2`; `tools/run-hw` and
`tools/build-rp2` copy it to `microraku-<board>[-tethered].elf`. The
alias `cargo pico2` is `cargo build --release --target
thumbv8m.main-none-eabihf --features board-pico2`, `cargo pico` the same
for `thumbv6m-none-eabi` and `board-pico`, `cargo nano-rp2040` for
`thumbv6m-none-eabi` and `board-nano-rp2040`; add `--no-default-features`
for the tethered profile (no compiler on the board: programs and REPL
lines come from `microraku --board`).

`just firmware BOARD [full|tethered]` (`tools/build-rp2`) does all of it
without a board attached: the host tool, the firmware, the named ELF,
its UF2 next to it, and the size report:

```sh
just firmware pico2               # .../thumbv8m.main-none-eabihf/release/microraku-pico2.uf2
just firmware pico                # .../thumbv6m-none-eabi/release/microraku-pico.uf2
just firmware pico tethered       # .../microraku-pico-tethered.uf2
just firmware nano-rp2040         # .../thumbv6m-none-eabi/release/microraku-nano-rp2040.uf2
```

With a Debug Probe:

```sh
cd ports/rp2
cargo run --release --target thumbv8m.main-none-eabihf --features board-pico2
                           # builds, flashes over SWD, resets (probe-rs)
```

Without one (BOOTSEL and UF2):

```sh
(cd ports/rp2 && cargo pico2)
cargo run -p xtask -- uf2 ports/rp2/target/thumbv8m.main-none-eabihf/release/microraku-rp2 \
    --board pico2 --out microraku-pico2.uf2
```

1. Hold the **BOOTSEL** button while plugging the Pico 2 in. It appears
   as a USB drive named `RP2350`.
2. Copy `microraku-pico2.uf2` to that drive; the board reboots into
   MicroRaku when the copy finishes.

`xtask uf2` needs no other tool: it writes every loadable segment of the
ELF (firmware and prelude) as 256-byte blocks for the RP2350's Secure Arm
family (`0xe48bff59`); `cargo run -p xtask -- uf2 --info FILE.uf2` shows
what a UF2 file writes where. `picotool load -v -x FILE.uf2` (board in
BOOTSEL; `picotool` is in the dev shell) flashes, verifies and starts it
without mounting the drive; `picotool load -x ELF -t elf` works too.

A Pico (RP2040) takes `microraku-pico.uf2` the same way: its BOOTSEL
drive is named `RPI-RP2`, and the UF2 carries the RP2040 family
(`0xe48bff56`) with boot2 in the first 256 bytes of flash. For the
RP2040, `xtask uf2` sends every 4 KiB sector the image touches whole
(missing pages as `0xFF`), except the last one: erratum RP2040-E14 (every
stepping) says the boot ROM may write a UF2 wrongly when a partly-filled
sector is not the last, and the Pico's firmware ends part-way into a
sector with the prelude further up. picotool and probe-rs loads are not
affected. Not tried on
a Pico 1 yet (none was at hand): the firmware boots, enumerates USB and
runs the standalone REPL on the rp2040js emulator (with three harness
fixes, ADR 0014 "M6 status notes"), which is all that is checked.

Once MicroRaku runs, later updates need no button: type `bootsel` on the
board's console (or send `bootsel\r` to the port) and it reboots into
the same BOOTSEL mode, ready for `picotool load` or a UF2 copy (checked on a Pico 2, RP2350 A4,
with picotool 2.3.1).

The flash layout (4 MiB, `port_common::layout::RP2350`): firmware
`0x000000` (1 MiB), program slots A and B at `0x100000` and `0x180000`
(512 KiB each), program headers at `0x200000`, prelude at `0x202000`
(128 KiB), littlefs from `0x222000`. The Pico's (2 MiB,
`port_common::layout::PICO`, ADR 0014 D5): firmware `0x000000` (768 KiB,
boot2 in its first 256 bytes), slots at `0x0C0000` and `0x100000`
(256 KiB each), headers at `0x140000`, prelude at `0x142000` (128 KiB,
the same blob as the Pico 2's), littlefs from `0x162000`. Flashing new
firmware does not touch the program slots: an installed program survives
a firmware update (if its bytecode format still fits the new VM).

### The Arduino Nano RP2040 Connect (`nano-rp2040`)

The RP2040's tier-2 board (`rp2_logic::boards::NANO_RP2040`, ABX00053;
the user's board): an RP2040 with 16 MB of flash, a u-blox NINA-W102
Wi-Fi/Bluetooth module (an ESP32 of its own), an LSM6DSOX IMU, an
MP34DT06 microphone and an ATECC608A crypto chip. The firmware is the
Pico's in everything but the pins: the same 768 KiB firmware region and
2 MiB flash plan (`layout::PICO`, the rest of the 16 MB is left alone),
the W25Q080 boot2 (Arduino moved the board to it, pico-sdk PR #537, since
a batch carries an ISSI chip instead of the AT25SF128A), the Pico's RAM
split, `max_depth` 20, 125 MHz; `t/hw/expected-skips.txt` lists the
Pico's skips for it. **Status (2026-12-04):** the first RP2040 silicon
this firmware ran on, and the board that stands in for the Pico 1 in
M6's criteria (the user's decision; ADR 0014's M6 status notes, "First
RP2040 silicon"): `just test-hw` passes **119 of 119** in three runs,
with exactly its 20 expected skips.

* **Measured** (2026-12-04, RP2040 rev B2, the full firmware): 77,824 B
  of the 141,120 B GC heap free after boot, the Rust heap 12,232 B in use
  idle, the standalone REPL (`repl: standalone`); the REPL's deepest
  compile 26,560 B of the 32 KiB thread stack, the handler stack's peak
  1,020 of 4,096 B. A deliberate stack overflow comes back as `nano-rp2040
  (restarted after a stack overflow)` 0.5-1.05 s after it; a deliberate
  hang below Raku (`--test-hang`) is reset by the watchdog 8.07 s after
  it (the console leaves USB; erratum RP2040-E1's doubled `LOAD` gives
  the 8 s) and the board answers again at 8.6 s with `(restarted after a
  hang: watchdog)`. GC pause with 40 KB live about 3.1 ms; Num add,
  multiply and divide through the boot ROM about 23 µs a loop iteration.
  Its budgets are `budgets.toml`'s `[hw.nano-rp2040]`,
  `[gc.nano-rp2040]` and `nano_rp2040_*` in `[ram]`. The first run (113
  of 118) found what is now fixed: two programs that assumed a Pico's
  pins, the edge decoder's order and the pads' Schmitt trigger (`t/hw/
  edges.raku`), `gc-idle-40k.raku`'s live set, and the overflow's
  classification (ADR 0014's notes).

* **Pins.** Arduino's D and A numbers are not GPIO numbers; programs use
  `GP<n>` (`GP0` to `GP29`; A3 is GPIO29) or the board's names, and
  `Pin.new('TEST0', :in).number` gives the GPIO: D0 GPIO1 (RX), D1 GPIO0
  (TX), D2 GPIO25, D3 GPIO15, D4-D9 GPIO16-21, D10 GPIO5, D11 GPIO7, D12
  GPIO4, D13 GPIO6; A0-A3 GPIO26-29; A4/A5 GPIO12/13 (I2C0 SDA/SCL with
  4.7 kΩ pull-ups, shared with the IMU and the crypto chip: use them as
  I2C). A6/A7 are the NINA module's ADC inputs, not the RP2040's.
* **`LED`**: D13's orange LED on GPIO6 (through a 2N7002), lit when
  high. The RGB LED hangs off the NINA module, not the RP2040, so no
  program reaches it.
* **`TEST0`/`TEST1`** are D2 and D3 (GPIO25, GPIO15): for `t/hw` leave
  them **unconnected** (the pin tests use the pins' own pulls as a
  wire-free edge source).
* **Leave alone** (wired on the board, on no header): GPIO2 (the NINA's
  GPIO0, its boot strap), GPIO3 (the NINA's RESET_N: low holds the module
  in reset), GPIO8-11 and GPIO14 (SPI1 to the NINA; GPIO8 and GPIO10 are
  its outputs), GPIO22/23 (the microphone's PDM data and clock), GPIO24
  (the IMU's INT1, an output). The rp2 port refuses no GPIO (the Pico
  refuses none either), so these can be opened: a program that drives
  GPIO8, GPIO10 or GPIO24 as an output fights the NINA's or the IMU's
  output.
* **The console** is the RP2040's USB, as on the Pico: `1209:0001`,
  product `microraku-nano-rp2040`, the serial the flash's unique ID
  (`/dev/serial/by-id/usb-microraku_microraku-nano-rp2040_<ID>-if00`).
  Arduino's own firmware enumerates as `2341:005e`.
* **The ROM's USB bootloader** (BOOTSEL: `2e8a:0003`, drive `RPI-RP2`).
  The board has no BOOTSEL button:
  * from Arduino's firmware: a 1200-baud touch of its serial port,
    `stty -F /dev/ttyACMx 1200` (on the user's board, 2026-12-04, it came
    back as `2e8a:0003`); Arduino's double tap of RST right after power-up
    is its firmware's too;
  * under MicroRaku: `:bootsel` on the console, or `bootsel` sent to the
    port (what `tools/run-hw` does), as on the Pico;
  * by hand, whatever runs (a wedged board): connect **REC** (JP2-13,
    next to GND; it is the flash's chip select) to **GND**, press **RST**,
    then remove the wire (Arduino's datasheet and technical reference;
    not tried yet).

  picotool needs the udev rule for `2e8a:0003` above.
* **The first flash** (2026-12-04 on the user's board): first save
  Arduino's flash in BOOTSEL, `picotool save -a
  target/hw-backup/nano-rp2040-factory-<SERIAL>.bin` (all of the flash;
  `target/` is git-ignored): the user's is
  `target/hw-backup/nano-rp2040-factory-<SERIAL>.bin`. Then
  `picotool load -v -x ports/rp2/target/thumbv6m-none-eabi/release/microraku-nano-rp2040.uf2`
  (or copy the UF2 to `RPI-RP2`), or `MICRORAKU_HW_BOARDS=nano-rp2040
  just test-hw` with the board in BOOTSEL: an RP2040 in BOOTSEL names no
  board (the Pico's chip), so a run has to name it ("Which boards").
  In BOOTSEL its boot ROM reports a USB serial of its own (12 hex
  digits), not the flash unique ID the firmware's console reports and
  `picotool --ser` matches; `tools/run-hw` takes the console's serial
  once the board is flashed.
  To go back to Arduino, put the board in BOOTSEL and write the backup
  back: `picotool load -v -x
  target/hw-backup/nano-rp2040-factory-<SERIAL>.bin` (a `.bin`
  loads at `0x10000000`, the start of flash).

Sources: Arduino's ABX00053 datasheet, schematic (V3.4), full pinout and
technical reference, ArduinoCore-mbed's `variants/NANO_RP2040_CONNECT`
(the 1200-baud touch is its `_ontouch1200bps_`), arduino-pico's
`arduino_nano_connect` variant, pico-sdk's
`boards/arduino_nano_rp2040_connect.h`; the definition's doc comment
lists what each one gave. Shown by the runs: the W25Q080 boot2 boots the
user's board, the flash's unique ID is the console's USB serial, the
test pins' pulls give the edges `t/hw` needs, and the `LED` pin drives
and reads back (whether it lights was not recorded). UNVERIFIED: which
flash part the user's board carries, REC plus RST, and the boot ROM's
version (v2 or later, since the ROM's doubles work; a v1 ROM starts no
VM).

### What the firmware does with the chip

| Part | Pico 2 |
| --- | --- |
| Pins | GPIO 0-29 by number (`Pin.new(25, :out)` is the LED, also `Pin.new('LED', :out)`; `GP0` to `GP28` by name; `TEST0` and `TEST1` are GPIO 2 and 3, the unconnected pins `t/hw` drives; `:in` with `:pull-up` / `:pull-down`); `.rising`, `.falling` and `.edges` come from the GPIO interrupt, stamped with the time it was handled; no debouncing, so a mechanical switch gives several edges per press. `$pin.pull('up'|'down'|'none')` changes an input's pull while it keeps listening (an unconnected pin follows it: a wire-free edge source). Prefer `:pull-up` with the switch to GND: by erratum RP2350-E9 a `:pull-down` input may float at about 2 V after something drove it high (use an external pull-down of a few kΩ if you need one); not seen on an A4 with nothing attached |
| Timers | 16 HAL timers (`Supply.interval`, `Promise.in`) on the 1 MHz system timer, absolute schedule |
| `now` | microseconds since the program started (as on the host) |
| MMIO (`repr('MMIO')`) | an allow-list: SIO GPIO registers, `IO_BANK0` GPIO control and status, `PADS_BANK0` pads of GPIO 0-29, the timer's raw count and the PWM slices; anything else is an `X::MMIO`, never a fault (see below) |
| RAM | 320 KiB GC heap, 128 KiB Rust heap, ~49 KiB stack, whose top is in the SRAM8/9 scratch banks (core 1 is not used); a program or REPL line sent to RAM may be at most 32 KiB. Since M4 (ADR 0012; was 384 + 88 KiB and a ~26 KiB stack): the compiler on the board needs Rust heap and stack |
| Interpreter | its dispatch loop runs from SRAM, programs and the prelude run in place from flash (XIP: the boot ROM's `BBh` dual-I/O read at 75 MHz instead of its 50 MHz) |
| USB | CDC-ACM serial, VID:PID `1209:0001` (pid.codes test ID: private use only) |

The Pico (RP2040) runs the same firmware with these differences (ADR
0014; built and unit-tested, **not yet run on a Pico 1**; the same
firmware, with its own pins, runs on the Nano RP2040 Connect, above):

| Part | Pico |
| --- | --- |
| Stacks | thread mode (the runtime, the VM, the compiler) on its own 32 KiB stack at the bottom of SRAM, interrupt handlers on 4 KiB at the top of SRAM5; the Cortex-M0+ has no `MSPLIM`, so MPU no-access regions lie below both. An overflow faults at the guard; the HardFault handler sees the stack pointer there, records a stack overflow and resets the board, whose next boot says `restarted after a stack overflow` (about 1 s after a deliberate one on the Nano RP2040 Connect). Only an overflow that locks the M0+ up would wait for the watchdog; then the next boot reads the painted stack bottoms and says `restarted after a stack overflow (likely)` |
| RAM | 64 KiB Rust heap, the GC heap the rest (141,840 B; 154,144 B in the tethered profile), 25,072 B of statics; RAM images at most 16 KiB, REPL `max_depth` 20 |
| Num | double add, subtract, multiply and divide run in the boot ROM (ROM v2, B1 silicon or later) when the operands are zero or normal (and the divisor is normal); results too small to be normal (subnormals, below 2.2e-308) become 0 there, unlike every other board. Everything else (NaN, ±Inf, division by zero, conversions such as `.Int`) is compiler-builtins' IEEE arithmetic. A boot ROM v1 (B0 silicon) starts no VM and says why on the console |
| Watchdog | `LOAD` is twice the period (erratum RP2040-E1): the 8 s period measured on the Nano RP2040 Connect (reset 8.07 s after a deliberate hang) |
| Pins, MMIO | the RP2040's register map (`ports/rp2/logic/src/mmio.rs`, `RP2040`): SIO's `GPIO_OUT_SET/CLR/XOR` at `0x014`-`0x01C`, `IO_BANK0` `0x4001_4000`, `PADS_BANK0` `0x4001_C000`, `TIMER` `0x4005_4000`, 8 PWM slices at `0x4005_0000`; pads have no isolation latch |
| Flash | 2 MiB; XIP as boot2 sets it up |
| USB | serial number = the flash's unique ID, which `picotool --ser` also matches in BOOTSEL (the boot ROM's own USB serial there is another, 12 hex digits: seen on the Nano RP2040 Connect) |

### Registers from Raku (`repr('MMIO')`)

A class declared `is repr('MMIO')` maps a block of 32-bit registers
(ADR 0011); every read or write of one of its attributes is exactly one
volatile bus access, checked against the firmware's allow-list
(`ports/rp2/logic/src/mmio.rs`, `RP2350`, which gives the RP2350
datasheet section and the reason for each entry):

```raku
use Board;
class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                # 0x000
    has uint32 $.gpio-in;                              # 0x004
    has uint32 $.gpio-out-xor is rw is offset(0x028);
}
my $led = Pin.new(25, :out);
SIO.gpio-out-xor = 1 +< 25;          # the LED toggles: one write
say SIO.gpio-in +> 25 +& 1;          # 1, read at the pad
```

| Block | Registers | Access |
| --- | --- | --- |
| SIO `0xD000_0000` | `CPUID`, `GPIO_IN`, `GPIO_HI_IN` | read |
| | `GPIO_OUT`, `GPIO_OE` | read, write |
| | `GPIO_OUT_SET/CLR/XOR`, `GPIO_OE_SET/CLR/XOR` | write |
| `IO_BANK0` `0x4002_8000` | `GPIOn_STATUS` (n < 30), `INTR0-3` | read |
| | `GPIOn_CTRL` (n < 30) and its XOR/SET/CLR aliases | read, write (aliases: write); never `IRQOVER` |
| `PADS_BANK0` `0x4003_8000` | `VOLTAGE_SELECT` | read |
| | `GPIOn` (n < 30) and aliases | read, write |
| `TIMER0` `0x400B_0000` | `TIMERAWH`, `TIMERAWL` (the 1 MHz count behind `now`) | read |
| `PWM` `0x400A_8000` | `CHn_CSR/DIV/CTR/CC/TOP` (n < 12), `EN`, and aliases | read, write |

Anything else is an `X::MMIO` exception, never a fault: `BadAddress` for
other blocks (the QSPI pads and pins that hold the flash, SRAM, clocks,
resets, ...), `AccessDenied` for the registers of a listed block that
are not listed (the `GPIO_HI_*` outputs, which drive the flash pins;
spinlocks; interrupt enables, forces and status, which the firmware
owns; `VOLTAGE_SELECT` writes; the timer's alarms and latching
registers) and for a `GPIOn_CTRL` write that sets `IRQOVER` (a forced
interrupt would never let the firmware's main loop run again). Only the
Pico 2 has the PWM block; the host and QEMU answer `BadAddress` there.

MMIO bypasses `Pin`'s bookkeeping, with two rules that keep them in
step: `Pin.read`/`.toggle` of an output use the latch as the chip holds
it, so an MMIO write to `GPIO_OUT` shows; and `Pin.new` re-selects SIO
for the pin and re-enables its pad (input buffer on, not isolated, not
output-disabled), whatever MMIO wrote to `GPIOn_CTRL` or the pad
before. A `FUNCSEL` (or PWM, or pad) change that a program leaves behind
stays until the next `Pin.new` of that pin or a reset: a finished program
does not undo its register writes. `t/hw/mmio.raku` checks all of this on
the board, `t/hw/mmio-edges.raku` uses it for edges (below), and
`examples/mmio-blink.raku` blinks the LED through SIO alone.

### Safe boot

An installed program cannot hang the board for good: the board serves
the host between short slices of every program, so Ctrl-C and
`--uninstall` always work. That holds for what a program makes the
interrupts do too: the pin edge tasks share a re-arm budget (a burst of
64 wake-ups, then one per 50 µs on average), so even a listened pin
driven at 1 MHz (a PWM slice routed to it, `t/hw/edge-storm.raku`)
leaves the CPU to the VM, the host connection and the watchdog; its
edges merge in the pin's latch and the event ring overflows
(`.dropped`). Before that budget (2026-12-03) such a program kept the
CPU in interrupts until the watchdog reset the board. What *can* stop
the board is a crash below
Raku (a firmware bug: a panic, a fault, or a hang the 8 s watchdog ends),
and with an installed program that crash would repeat at every power-up.
So the firmware counts crash resets (in a watchdog scratch register,
which a power cycle clears): after **three crash resets in a row**, each
within 30 s of boot, it starts **without** the installed program once;
the banner says `pico2 (safe boot: autorun skipped after 3 crash
resets ...)`. Connect and run `microraku --board auto --uninstall` (or
fix and `--install` again). A banner `pico2 (restarted after a panic)`
(or a fault, or a hang) tells you the previous boot crashed; on a Pico
or a Nano RP2040 Connect, `pico (restarted after a stack overflow)` is
an overflow the HardFault handler caught at a stack's guard, and the
rarer `pico (restarted after a stack overflow (likely))` a hang whose
watchdog reset found a stack's painted bottom overwritten. On a Pico 2
with a Debug Probe attached, a crash halts on a breakpoint instead of
resetting, so `probe-rs` shows where; a Pico cannot tell that a debugger
is attached (its Cortex-M0+ does not let software read `DHCSR`), so it
always resets. On a Pico a probe-rs reset or flash resets only the core,
which keeps the watchdog's reset reason: the firmware counts a watchdog
reset only when the reset also reached the peripherals (USB is still
held in reset), so a probe-rs reset after a hang is not one more crash.
Both are UNVERIFIED on a Pico 1. `tools/run-hw` checks the watchdog on
every real board (its test 11; not on QEMU): a `test-commands` firmware
told to hang (`microraku --board PORT --test-hang`) must be reset between
6 and 12 s after the request (the 8 s period, `xtask board`'s
`watchdog_ms`, timed by the console leaving USB; on an RP2040 the
doubled `LOAD` of erratum RP2040-E1 gives the same 8 s), then answer
within 30 s more, saying `(restarted after a hang: watchdog)`. Measured:
the Nano RP2040 Connect resets at 8.07 s and answers at 8.6 s. **On the
Arduino Nesso N1 (ESP32-C6) the reset comes on time but the board does
not come back by itself** (its section under "Per chip").

## Connect

Plug the board in. It shows up as
`/dev/serial/by-id/usb-microraku_microraku-pico2_<CHIP-ID>-if00`
(usually also `/dev/ttyACM0`). Then:

```console
$ microraku --board auto
Welcome to microraku on pico2 (compiled here, run on the board). Ctrl-D to exit, Ctrl-C stops a running line.
> my $n = 6
6
> say $n * 7
42
> sub twice($x) {
*     $x * 2
* }
&twice
> twice($n)
12
```

`PORT` can be:

| `PORT` | Meaning |
| --- | --- |
| `auto` | the one board attached: a `/dev/serial/by-id/` entry naming `microraku` or `Pico`, or, when there is none (Linux only), an ESP board's USB-Serial-JTAG (USB `303a:1001`) that answers `HELLO` within 0.5 s (a tty another program holds is skipped); two boards are an error that lists them |
| `/dev/ttyACM0`, `/dev/serial/by-id/...` | that serial device |
| `tcp:HOST:PORT` | a TCP socket (QEMU's `-serial tcp::PORT,server`) |
| `unix:PATH` | a Unix socket |

The REPL works like the host's `microraku` REPL: multi-line input,
variables and subs persist across lines, errors do not end the session,
and a line's value is printed when the line printed nothing. Ctrl-C stops
the running line on the board; at the prompt it quits (exit status 130), as
does Ctrl-D (0). Either way the board is told the session ended, so its
plain console is back at once.

If the board and your MicroRaku come from different checkouts, the
handshake says so, which side is older, and what to do, instead of
failing later (ADR 0014 D7): "the board runs bytecode 1.1, this compiler
writes 1.2: the board's firmware is older than this microraku: flash the
firmware built from this checkout", or "... this microraku is older than
the board's firmware: update microraku" the other way round; for
different builtins, which have no order, "the board's firmware and this
microraku come from different builds ...: use the microraku of the
board's release, or flash the firmware built from this checkout". An
older host still talks to a newer board of the same protocol (the chip,
REPL kind and RAM image limit a board appends to its `HELLO` are ignored
by it), and a newer host to an older board.

Every program `microraku` compiles for a board, or with `--compile -o`,
records the board's builtins and prelude (the `?abi` metadata global:
two 8-digit hex CRCs; `--info` shows the installed program's as
`installed-abi`). The board never refuses a program for it: linking
decides, as before. It is for messages:

* a program that no longer links says what it was compiled for: `image
  needs '&f', which no loaded image or builtin provides (compiled for
  builtins 5c491a8e and prelude 77aa0e13; this firmware has 0d1e2f3a and
  77aa0e13: recompile it)`;
* after a firmware update, the banner says when the installed program was
  compiled for other builtins or another prelude: `installed program
  blink.raku was compiled for other builtins; reinstall it if it
  misbehaves`. It still runs at power-up.

A program with `repr('MMIO')` classes compiled for a board records that
board's chip (`?mmio`; `microraku --compile FILE -o OUT.mrbc --chip
rp2040` for an image file), and a board with another chip refuses it at
load: `this program uses the registers of the rp2350 (compiled for it);
this board is an rp2040`. The two chips' register maps differ (the SIO
`GPIO_OUT_SET` is at `0x014` on the RP2040 and `0x018` on the RP2350).

## Run blink

```sh
microraku --board auto examples/blink.raku
```

The LED toggles every half second, five times, then the program prints
`blinked 5 times; the LED is off` and `microraku` exits with the
program's exit status (like `microraku FILE` on your computer). Ctrl-C
stops it.

Other things to try: `microraku --board auto -e 'say "hi from the board"'`,
`examples/button.raku` (needs the button on GPIO 15).

## Install a program so it runs at power-up

```sh
microraku --board auto --install examples/blink.raku
microraku --board auto --info       # installed: blink.raku, sizes, heap
```

`--install` writes the program into the spare flash slot, verifies it,
and only then switches to it, so pulling the plug at any moment leaves
either the old program or the new one, never a broken one. It also starts
the program right away. From now on the board runs it whenever it powers
up, with or without a computer. Programs installed this way run from
flash in place, so they can be much larger than the 32 KiB a program sent
to RAM may have (a 190 KB program has been run this way on the QEMU
board). What limits them is the RAM for the tables that loading a
program builds (about one byte per 32 bytes of program, plus 12 bytes
per method-call site). Before switching to the new program, `--install`
loads it into a fresh VM, as the board does at power-up, and refuses it
(`the program is too large for this board`, keeping the old one) when
that does not leave enough RAM to run it.

## Constant tables: computed here, stored on the board

`constant` initialisers, and `BEGIN` blocks whose value is used (`my @t =
BEGIN ...`), run on your computer when `microraku` compiles for a board
(`--board FILE`, `--install`, the tethered REPL), and the board gets the
values (ADR 0016 D8):

```raku
constant @SQUARES = (^256).map(* ** 2);      # 256 Ints, computed here
constant %PINS = led => 25, button => 15;    # a Map
```

* An installed program's tables are part of its image in flash and are
  read in place: they take no GC heap at all, and the board never runs
  the code that made them (a 4096-entry table frees 16 KB of a Pico's
  heap, and 49 KB at start-up, against computing it there). Measured on a
  Pico 2 (ADR 0016, 2026-12-04): the 4096-entry table installed leaves the
  program's GC heap exactly as a 2-entry one does, its first line comes
  after 0.6 ms either way (computing the table on the board takes 344 ms),
  and a read of it in a loop costs 11.6 us an iteration from flash or from
  a RAM image alike (no XIP cost: 16 KB fit the RP2350's XIP cache) and
  10.3 us from a heap copy.
* A program run from RAM (`--board FILE`) carries its tables in its RAM
  image, in the Rust heap. When its evaluated constants (tables, or a
  large folded string) make the image larger than the board runs from
  RAM (`max_ram_image`, from the board's `HELLO`: 32 KiB on the Pico 2,
  16 KiB on the Pico), `microraku` compiles it again with the constants
  left to the board, uses that image when it is smaller, and says so:
  `microraku: warning: table.raku with its constants evaluated is a
  16756-byte image, more than the 16384 bytes the board runs from RAM:
  its constants are computed on the board instead (`--install` keeps
  them in flash)`.
* The code runs in `microraku`'s own VM, with the prelude your checkout
  built: its output (`note`) appears on your computer before the program
  runs, it cannot use pins (`compile-time code cannot use pins`), and
  `Board::name()` and `Board::chip()` answer for the connected board.
  When the board's prelude differs from yours (the handshake warns),
  nothing is computed here. Num tables are computed in f64 on your
  computer: subnormal results are not flushed to zero as the Pico's
  boot-ROM arithmetic would at run time (`known-divergences.txt`).
* What needs the board runs there, in program order, as before: a `BEGIN`
  in statement position (`BEGIN { ... }` on its own), code that declares
  a global (`our $x`), names the program's variables, or (in the tethered
  REPL) names something an earlier line defined (the computer never ran
  that line). Values that an image cannot hold (objects, Ranges, lazy
  lists) are computed once more on the board. `--disasm` says which and
  why, and prints the image sent:

  ```console
  $ microraku --board auto --disasm --install table.raku
  ; constant @OFF at run time: uses $base
  ...
    0	[1]	LOADK r1 K0 ; List(4096)
  ```

## Programs with modules

A program may `use` modules of its project (ADR 0013): the host compiler
finds them in `use lib` directories, `-I DIR`, the project's `lib/` (the
program's directory, or the first directory above it with a `META6.json`
or `microraku.lock`) and the packages in `microraku.lock`
(`microraku pkg`, `docs/packages.md`), and links the program and every
module it uses into **one image**. So `--install` and running with
`--board` work exactly as for a single file:

```sh
microraku --board auto -I vendor/lib main.raku
microraku --board auto --install main.raku     # main.raku and its modules
```

Each module's mainline runs once when the program starts, before the
program's first statement. The image records the program's `use`
statements (`?use` globals), so the standalone REPL that continues after
the installed program has its imports, and `use` of a linked module
works there too (with its exported operators, whose precedence the image
also records). The board has no module files: in a fresh session
(`:new`) `use` finds only `Test`, `Board` and `GC` (any other module: "X is
not linked into this session"). `use lib` and the adverbs `:ver<...>`,
`:auth<...>` and `:api<...>` are host directives, so on the board they
are errors of their own ("use lib is a host directive ..." and "On the board, use
takes no :ver, :auth or :api adverbs ...").

## The garbage collector from a program

`VM.request-garbage-collection` (Rakudo's method) and `GC::collect()`
run a full collection; `GC::info()` returns the heap's and the
collector's figures as a Hash, with the meanings `--info` gives the keys
it shares (`heap-bytes`, `heap-used`, `heap-peak`, `gc-runs`,
`gc-max-pause-us`), plus `heap-capacity`, `heap-free`, `heap-live`,
`largest-free`, `gc-last-pause-us`, `gc-max-mark-us`, `gc-max-sweep-us`,
`allocated-since-gc`, `alloc-max-us`, `alloc-sweep-max-us`,
`gc-idle-runs` and `gc-idle-overruns` (ADR 0015 D5, D9), and
`heap-sealed` and `gc-seal-us`, which `--info` has too: the bytes of the
objects sealed at the end of boot (immortal: never marked or swept again,
ADR 0015 D7) and the time that seal took (its marking is not counted in
`gc-runs` or the pause maxima). `GC::trace(N)`
keeps a log of the next N collections (at most 1,024, in the Rust heap,
so it never changes when collections happen) and `GC::trace-log()`
returns it as `[start-us, end-us, kind]` entries; a program that prints
them as `# gc-interval START END KIND` lines can be fed to `cargo run -p
xtask -- mmu` for the minimum mutator utilisation:

```raku
use GC;
GC::trace(256);
# ... the phase to measure ...
say "# gc-interval $_[0] $_[1] $_[2]" for GC::trace-log();
```

`--info` also shows the longest mark (`gc-max-mark-us`: roots, drain and
overflow rescan), the longest sweep (`gc-max-sweep-us`) and the last
pause (`gc-last-pause-us`).

Collections made by allocation leave their sweep to later allocations
and to idle time (lazy sweep, ADR 0015 D4), so `heap-used` counts
garbage until it is swept; `GC::collect()` sweeps before it returns.
While every task waits (a `react` between events, `sleep`), the board
finishes a pending sweep in chunks of a few tens of microseconds, and
stops as soon as an edge or a timer makes a task runnable.

`GC::threshold(32_768)` makes the VM collect once 32 KiB more (net:
allocated minus freed on return) has been allocated since the last
collection; `GC::threshold(Inf)` turns it off again (the default), and
`GC::threshold()` reads it. `GC::idle(True)` lets the board collect at
idle when the heap is near full (3/4 of the last free space allocated)
and the next timer is at least 10 ms (and twice the expected pause)
away, so the collection that would otherwise interrupt a `whenever` body
runs while nothing waits; an edge that arrives meanwhile waits for it.
It is off by default; `GC::idle()` reads it (ADR 0015 D5 and its status
notes for the measurements).

## The standalone REPL (no computer-side compiler)

The board compiles Raku itself (M4, ADR 0012): any serial terminal is a
REPL. Open the console with a terminal program (`picocom
/dev/ttyACM0`, `tio /dev/ttyACM0`, `screen /dev/ttyACM0`):

```text
microraku 0.1.0 on pico2 (bytecode 1.2, tether protocol 1)
no program installed
Type Raku code; :help for commands. Ctrl-C interrupts, Ctrl-D starts a new session.
> use Board
> my $led = Pin.new(25, :out)
Pin(25, :out)
> sub blink($n) {
*     for ^$n { $led.toggle; sleep 0.2 }
* }
&blink
> blink 4
> react { whenever Supply.interval(0.5) { $led.toggle } }
^C
Interrupted
> say "a" ~~ /a/
===SORRY!=== Error while compiling <repl-6>
regexes are not supported yet; for strings use .contains, .index, .starts-with, .split(Str) or .subst(Str, Str)
at <repl-6>:1
>
```

It prints what `microraku` prints on your computer for the same input
(`t/repl/*.txt` are checked on both): a line's value when it printed
nothing (through its `.gist`, also one written in Raku), lexicals, subs
and classes kept across lines, `use` kept for the session, `BEGIN` and
`constant` run while the line compiles, errors and exceptions that do not
end the session.

| Key or command | Does |
| --- | --- |
| `* ` prompt | the input is unfinished (open bracket, block, string, heredoc, trailing operator): type on |
| Ctrl-C | stops the running line (or the installed program), or throws the unfinished input away |
| Ctrl-D (empty line) | ends the session (its `END` phasers run) and starts a fresh one; `exit` in a line does too |
| Up / Down | earlier lines (8, as typed: a multi-line input comes back line by line) |
| Backspace, Ctrl-U | erase a character, the line |
| `:help` `:info` `:run` `:new` `:reset` `:bootsel` | this list, board and memory statistics, run the installed program (in a fresh VM), new session, reboot, reboot into the USB bootloader. Only at the `> ` prompt; the bare words `help`, `info`, `run`, `reset` and `bootsel` work too unless you defined a sub, constant or class of that name |

What you type while a line runs waits and runs after it, as if typed at
the next prompt (up to 2 KiB; Ctrl-C drops it). A pasted session
therefore prints as a typed one. A paste that does not fit (more than
2 KiB waiting, a line over 256 bytes, an input over 2 KiB) is cut whole
at that point: the lines read before it ran, the rest is discarded
(`[N bytes of pasted input discarded ...]`) and never runs on its own,
and the next `> ` appears once the paste has stopped arriving. Paste
larger programs with `microraku --board PORT FILE.raku` instead.

The installed program still starts at power-up; when it ends, or Ctrl-C
stops it, the REPL continues **in its VM**: its variables, subs and
classes are there (`$led.toggle`: pins stay configured until a program
starts in a fresh VM), and the modules it `use`d are imported.
`:run` restarts it in a fresh VM; Ctrl-D gives an empty session.

**Limits on the board** (all errors, never a reset):

* Nesting: 32 levels (`(((...)))`, blocks, closures; a chain of `+` or
  method calls counts one level per link). Deeper input says `Nesting too
  deep` and names the limit; `microraku --board` compiles up to 48.
* One input: 2 KiB, one line 256 bytes.
* RAM: an input needs roughly 20-50 bytes of Rust heap per byte of
  source while it compiles. Anything shaped like ordinary code up to
  1 KiB compiles (checked on QEMU near the session's limit); larger or
  unusually dense inputs (thousands of statements, a 2 KiB string of
  interpolated blocks) may stop with `Out of memory while compiling: ...
  Split it, or run it with microraku --board`.
* A session keeps every line's compiled code until it ends, and asks for
  a new session (`:new`, which loses the definitions) when that leaves
  48 KiB of the Rust heap: after about 55 lines like `my @f1 = 1..20; sub
  f1 { @f1.sum }`, or about 100 one-line subs. `:info` shows
  `rust-heap-used` against `rust-heap-bytes`.
* Values built at compile time (`constant`, `BEGIN`) live in the line's
  compiled code, in the Rust heap, for the session (the tethered REPL
  computes them on your computer instead: "Constant tables" above). A string is copied
  several times while the line compiles: one larger than a tenth of the
  free heap (about 7 KB in a fresh session) is refused (`the value is too
  large for the board's RAM`). A List, Map or Pair (a table) is written
  straight into the line's code, at 4 bytes per element, and peaks at
  about three times that while the line compiles: one larger than a fifth
  of the free heap (about 14 KB, a table of some 3,500 Ints, in a fresh
  session) is refused the same way (ADR 0016). Build such a value with
  `my` at run time instead, or install the program.
* Standard error (`note`, warnings) is cut at 4 KiB per call
  (`[standard error cut: too long for this board]`); standard output is
  not limited. One exception to "never a reset": an exception whose
  message is larger than the free Rust heap (`die "a" x 100000`) still
  resets the board (ADR 0012, R22).
* `BEGIN` blocks deep inside nested code may be refused for lack of stack
  on the board (they compile with `microraku --board`).

Speed (measured on a Pico 2): a typical line compiles in 2-6 ms and
answers within about 6 ms over USB; a 70-byte class takes about 12 ms,
a dense 650-byte class about 60 ms (the compiler runs from flash).

Everything `microraku --board` does still works: the first frame a host
tool sends takes the console over, also from a running line or from
compile-time code (a half-typed input is dropped; a program or install
from the tool starts a fresh VM, so the REPL session and its definitions
end), and
`--info` reports `repl-compile-us-max` (lines that ran no compile-time
code), `repl-const-compile-us-max` (lines that computed a constant while
compiling), `repl-heap-peak` and `repl-stack-peak` for the board's
compiles.

## Recover

From mild to drastic:

1. **Ctrl-C**: stops a running program (REPL, `microraku --board FILE`,
   or a terminal on the plain console). The board goes back to its
   prompt.
2. **`microraku --board auto --uninstall`**: removes the installed
   program; the next power-up starts with the console only.
3. **`microraku --board auto --reset`**, or unplug and plug in again.
   (An ESP board has more: `--hard-reset` and `xtask usb-reset`, see
   "ESP32 boards".)
4. A program that crashes the firmware at power-up: after three crash
   resets the board boots once without it (see "Safe boot"); then
   `--uninstall` it.
5. A program that keeps the board too busy to answer: the board serves
   the host between short slices of the program, so Ctrl-C and
   `--uninstall` still work. If they do not (a firmware bug), reflash the
   firmware with the Debug Probe or through **BOOTSEL** (hold the button
   while plugging in, copy the UF2; on the Nano RP2040 Connect connect REC
   to GND and press RST). Reflashing keeps the installed
   program; to remove it too, erase the two header sectors
   (`0x10200000`-`0x10201fff`), for example with
   `probe-rs erase --chip RP235x` (erases the whole flash: flash the
   firmware again afterwards) **(unverified)**.

## Test a board (`tools/run-hw`)

`just test-hw` (= `tools/run-hw`) builds the host tool and the firmware,
checks the firmware's size report and RAM placement, flashes the board
(picotool by default: a board already running MicroRaku is sent the
console command `bootsel`, so no button is needed, otherwise hold BOOTSEL
while plugging it in; `MICRORAKU_HW_RUNNER=probe-rs` with a Debug Probe;
`MICRORAKU_HW_RUNNER=none` for a board you flashed yourself),
waits for its console, and then runs every tier-1 program that needs no
event script on the board with `microraku --board`, comparing stdout and
exit status with the host, plus a REPL exchange. It prints TAP and exits
0 (pass), 1 (failures) or 2 (no board, with the reason).

**Which boards** (ADR 0014 D8). Every board has a board definition
(`pico2`, `pico`, `nano-rp2040`). Without configuration, `tools/run-hw` finds the
attached boards itself: a board running MicroRaku by its USB product
string (`microraku-pico2`), one in BOOTSEL by its chip when one
definition has that chip (USB `2e8a:000f` is an RP2350, the Pico 2), and
runs one after the other, each with its own firmware build; two boards
of one definition need a configuration. An RP2040 in BOOTSEL (USB
`2e8a:0003`) names no board, since the Pico and the Nano RP2040 Connect
boot the same ROM: it is run only when `MICRORAKU_HW_BOARDS` or a table
names its definition, so **a Pico in BOOTSEL has to be named too**
(`MICRORAKU_HW_BOARDS=pico`), and the run says so. A pool so named
takes a board of its own on its console before one in BOOTSEL, and one
RP2040 in BOOTSEL that would be the board of two named pools is a
bail-out (name it in a table). A machine names its boards in an untracked
`runners.local.toml` (copy `runners.local.toml.example`; serials are per
machine), one `[hw.boards.NAME]` table each with `board =` its definition
and `usb_serial =`; the boards of one definition are a pool, and a run
takes the first free board of each pool. The lock names the physical
board, `/tmp/microraku-board-<definition>-<USB serial>.lock` (the
table's name when it has no `usb_serial`), with tables or without, and a
git worktree reads the main checkout's `runners.local.toml`, so two
checkouts never flash one board at once; an unconfigured Pico 2 also
takes the M5 runner's `microraku-board-default.lock`. Then every
configured pool must have a board attached, or the run bails out (exit
2) before anything is built, so a missing Pico can never look like a
pass. `MICRORAKU_HW_BOARDS=pico2` (definitions,
comma-separated) runs only those, in that order, and bails out for one
that is not attached; `MICRORAKU_BOARD=NAME` pins one board. Several
pools give one TAP stream, each test prefixed with `[pico2]` or
`[pico]`. On this project's runner only a Pico 2 is attached, so plain
`just test-hw` runs the Pico 2 and `MICRORAKU_HW_BOARDS=pico just
test-hw` bails out with `no pico board attached`.

First run on a new board, in order (each step narrows down what broke):

1. `cargo build --release -p port-host`, flash (above), plug in. The
   by-id name `usb-microraku_microraku-pico2_<ID>-if00` appears within a
   few seconds (`ls /dev/serial/by-id/`). If not: `probe-rs attach --chip
   RP235x ports/rp2/target/thumbv8m.main-none-eabihf/release/microraku-rp2`
   with a `--features defmt` build shows where it stopped.
2. `picocom /dev/ttyACM0` (or `tio`): the banner, `info` (prelude `ok`,
   heap sizes), `help`. Close the terminal and open it again: the banner
   comes back (DTR handling).
3. `microraku --board auto --info`, then `-e 'say 1 + 1'`.
4. `microraku --board auto examples/blink.raku`: the LED blinks five
   times in 4.5 s (timers, pins, sleeping in WFI), then the program's
   line and exit status 0. Ctrl-C during it stops it (exit 130).
5. `microraku --board auto --install examples/blink.raku`, unplug, plug
   in: it blinks with no computer attached. `--info` shows it installed;
   `--uninstall` removes it.
6. Button on GPIO 15 to GND: `microraku --board auto -e 'use Board; my $b = Pin.new(15, :in, :pull-up); react { whenever $b.falling { say "pressed" }; whenever Promise.in(10) { done } }'`
   prints one or more lines per press. Edges come through the GPIO
   interrupt and the firmware does not debounce, so contact bounce
   (1-10 ms) usually shows as extra lines: expected, not a bug. Debounce
   in Raku (ignore edges within 20 ms of the last) or with an RC filter.
7. `MICRORAKU_HW_RUNNER=none tools/run-hw`: the whole suite. It ends with the board-only programs in `t/hw` (`TEST0` and `TEST1`, GPIO 2 and 3 on the Picos, GPIO25 and GPIO15 on the Nano RP2040 Connect, must be unconnected), which measure the event path (see "Measured on a Pico 2").
8. RAM: `--info` after step 7 shows `rust-heap-peak` well below
   `rust-heap-bytes` (90112); `--install` of a 3000-line program
   (`for i in $(seq 3000); do echo "say \"line $i\";"; done`) succeeds
   and runs at power-up (the program runs in place from flash).
9. Safe boot (needs a Debug Probe): simulate a hang below Raku by
   setting the running watchdog's countdown to 1 µs from the probe,
   without halting the core: `probe-rs write --chip RP235x b32 0x400d8004
   1` (`WATCHDOG.LOAD`). The board resets and the banner says
   `pico2 (restarted after a hang: watchdog)`. Three such resets, each within
   30 s of boot, give `safe boot: autorun skipped`; the next reset
   autoruns again. (Halting the core does not work: the watchdog pauses
   while the core is halted.)

ESP boards are named by their MAC in a table (`usb_serial`) and flashed
with espflash: see "ESP32 boards".

`tools/run-hw` itself runs without hardware against a simulated board:
`MICRORAKU_HW_RUNNER=none MICRORAKU_HW_BOARDS=pico2 MICRORAKU_HW_PORT=tcp:127.0.0.1:PORT` points
it at any `--board` port (the simulator in `board-runtime`'s `sim`
feature, or the QEMU tether board described below).

## Measured on a Pico 2

Pico 2, RP2350 A4, 150 MHz, 2026-12-03, firmware of this checkout
(`just test-hw`; four runs agree to a few percent). Times in µs of the
board's 1 MHz clock. Reproduce: `just test-hw` (everything, ~70 s
including build and flash), or for the measurements alone on a board
already flashed:

```sh
MICRORAKU_HW_RUNNER=none tools/run-hw t/hw/*.raku | tee hw.log
cargo run -p xtask -- budgets --skip cycle --skip roast --skip heap --skip qemu --hw-log hw.log
```

Every metric is a budget in the board's tables of `budgets.toml`,
`[hw.pico2]` (and `[gc.pico2] max_pause_us`; the Pico's are `[hw.pico]`
and `[gc.pico]`, not measured yet), the worst of four runs plus 25%;
`tools/run-hw` fails a program that goes over one, or that loses or drops
an event it should not. Its test 2 checks the board's RAM against
`[ram]`, exactly: the statics (`.data` + `.bss`) and the thread stack
from the ELF, the GC heap free and the Rust heap in use after the VM
booted from `--info` (`heap-free-boot`, `rust-heap-idle`).

**Edges without wires** (`t/hw/edges.raku`, 14 tests). `TEST0` (GPIO 2) floats;
`.pull('up')` and `('down')` move the pad, which raises the
`IO_BANK0` edge interrupt like a button would. Every pull change is one
edge, in order; each `Edge.at` lies between the `now` before and after
the call that made it; a quiet pulled-up pin gives no edge in 200 ms;
100 edges at 100 Hz all arrive, none dropped, none late or twice; 40
edges in one body fill the 32-event ring: 32 arrive, `.dropped` says 8;
after `Pin.new` again no stale edge arrives.

| Edge path (`t/hw/latency-idle.raku`, `latency-gc.raku`: 200 edges, one per 10 ms) | median | max |
| --- | --- | --- |
| `now` before a `__pin-pull` native -> `Edge.at` (30 edges) | 70 | 301 |
| `now` before `.pull(...)` -> `Edge.at` (lag) | 376-400 | 511-653 |
| `Edge.at` -> `now` in the `whenever .edges` body, idle (hw-events) | 1,369-1,393 | 1,633-1,751 |
| the same, this checkout (m3-fix, four runs; see below) | 1,566-1,575 | 1,901-1,958 |
| the same for `.rising` (no `Edge` object) | 1,060 | |
| `Edge.at` -> body, a 1.6 KB array dropped every 4.7 ms, 100 KB live (five runs) | 1,700-1,708 | 24,779-24,806 |
| ADR 0015 step 1 (four runs): `.edges` idle | 1,056-1,059 | 1,330-1,364 |
| the same under GC, 100 KB live (the program's stimulus times pre-sized) | 1,124-1,169 | 3,796-4,890 |
| PWM `.rising` under GC (`t/hw/mmio-edges.raku`) | 809-869 | 6,813-7,658 |
| ADR 0015 step 2: `.edges` under GC, 100 KB live; PWM `.rising` under GC | | 4,997-7,948 (bimodal); 4,817 |
| ADR 0015 step 3 (four runs): `.edges` under GC, 100 KB live; PWM `.rising` under GC | 1,107-1,206 | 6,158-6,225; 3,692-3,804 |
| M7 merge (ADR 0015 + 0016, four runs): `.edges` idle (median); under GC, 100 KB live, and PWM `.rising` under GC (max) | 1,204-1,209 | 6,838-6,966; 4,859-5,513 |
| M7 review fixes (2026-12-04, six runs): `.edges` idle; under GC, 100 KB live; PWM `.rising` under GC; `now` before a register write -> `Edge.at` | 1,172-1,180; 1,318-1,340; 873-908; 304-307 | 1,463-1,524; 6,870-6,915; 3,516-6,736; 363-437 |

A `now` plus a native call take about 50 µs, so the interrupt, the edge
task and the stamp take a few tens of µs. The rest of the latency is the
VM's: finishing the body that made the edge, draining the ring, the
Supply pump, `Edge.new` (224 µs; since ADR 0015 step 1 the pump builds
the Edge positionally, and the idle median fell by ~0.5 ms) and the
react's lock. Under load an edge
waits behind the bodies queued before it and behind any collection. The
idle figures of this checkout are ~12% above hw-events' with the same
instruction counts on the M33 (and the same with the edge budget's wait
compiled out): the flash layout of a larger build, through the XIP
cache (see "Why the VM paths are slow").

The GC-load figures were 4.4-8.0 ms (hw-events) and then 9.9-11.3 ms
(with ADR 0011 merged) while both phases ran in one program: the idle
phase's `done` left its whenever body, and everything it captured,
reachable through the VM's backtrace of that caught exception, so the
GC phase started from a fuller, fragmented heap, collected 8 times
instead of 5 and kept the CPU ~100% busy; the median then measured a
growing queue, not the event path. With that leak fixed (unwind keeps a
backtrace only for an uncaught exception) and the phase in its own
program, it is 1.7 ms, and `tools/run-hw` checks the share of that run
the CPU slept (`edge_gc_idle_pct_min`) so a saturated run cannot pass as
a latency.

**Edges made through MMIO** (`t/hw/mmio-edges.raku`, 12 tests, five
runs). A timer body swaps GPIO 2's pulls with one write to its
`PADS_BANK0` register's XOR alias; then PWM slice 1 drives GPIO 2 at
exactly 100 Hz (`FUNCSEL` = PWM written to `GPIO2_CTRL`), so the edges
come while the CPU sleeps and no Raku code times them. Every edge
arrives, none dropped, one every 10 ms.

| Edge path | median | max |
| --- | --- | --- |
| `now` before the pad register write -> `Edge.at` | 223-225 | 294-342 |
| PWM edge: `Edge.at` -> `now` in the `whenever .rising` body, idle | 787-824 | 1,051-1,360 |
| the same, with a GC load (churn every 5 ms; board-mmio) | 719-846 | 24,132-24,697 |
| the same, churn every 4.7 ms (m3-fix, six runs) | 1,350-1,562 | 24,328-25,542 |
| spread of `Edge.at` against the PWM's schedule, idle / GC load | | 19-75 / 45-140 |

A register write is cheaper than `Pin.pull` (on the board: a dynamic
register write 37 µs, a static one 10, `.pull` 89, `now` 15). The PWM
figures are the event path alone: about 0.8 ms from an idle board to
the body, and the stamps stay within tens of µs of the true edge even
while a 23 ms collection runs (the edge task preempts it), so `Edge.at`
can be trusted under load. A churn period of 5 ms divides the PWM's
10 ms, so where the ~1.9 ms churn bodies fall against the edges was
fixed by how the two schedules happened to line up: the median was
0.7-1.0 ms in some runs and 2.8-2.9 ms in others. The 4.7 ms period
sweeps across every alignment, so the median is stable.

| Timers (`t/hw/timers.raku`) | median | max |
| --- | --- | --- |
| `Supply.interval(0.01)`, 300 ticks: lateness above the earliest tick | 114 | 619-689 |
| the same: drift between the first and last 50 ticks | 1-16 | |
| `sleep 0.01` (50 times): later than asked | 371-384 | 870-892 |
| `sleep 0.001`, `sleep 0.03`, `Promise.in(0.01)` | 340-420 | 500-700 |
| the firmware's own wake-up after a deadline | 25 | 47 |

No sleep returned early and the absolute schedule does not drift. A
`sleep` costs ~350 µs more than asked: the firmware wakes within 50 µs,
the rest is resuming the coroutine.

| Garbage collection (`t/hw/gc.raku`) | |
| --- | --- |
| longest pause, 100 KB live, 384 KiB heap (`gc-max-pause-us`) | 22,726-22,732 (23,660 inside a react) |
| longest gap between two loop iterations, seen from Raku | 23,922-23,976 |
| the same at M7 (ADR 0015 "metrics first", 320 KiB heap): pause / longest mark / longest sweep (`gc-max-pause-us`, `gc-max-mark-us`, `gc-max-sweep-us`) | 19,534-19,541 / 11,939-11,946 / 7,595 |
| 40 KB live (`t/hw/gc-40k.raku`): pause / mark / sweep | 16,510-16,516 / 8,049-8,107 / 8,467 |
| ADR 0015 step 1 (opt-level 3, table sweep, depth-first mark; four runs): pause / mark / sweep, 100 KB live | 4,570-4,573 / 4,258-4,260 / 312-313 |
| the same, 40 KB live | 3,536-3,539 / 3,186-3,189 / 349-350 |
| longest gap between two loop iterations (100 KB / 40 KB live) | 5,654-5,664 / 4,552-4,571 |
| ADR 0015 step 2 (lazy sweep: the pause is the mark; three runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 4,309 / 4,300 / 9; 3,236-3,237 |
| ADR 0015 step 3 (boot objects sealed, out of the mark; four runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 2,696-2,701 / 2,686-2,691 / 10; 1,617-1,624 |
| the same: longest gap between two loop iterations (100 KB / 40 KB live) | 3,964-3,976 / 2,820-2,831 |
| the same: minimum mutator utilisation over 10 ms windows (`latency-gc`, 100 KB / 40 KB live) | 64-66% / 72-75% |
| M7's final firmware (the review fixes, 2026-12-04, six runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 2,685-2,691 / 2,677-2,682 / 8-9; 1,608-1,612 |
| the same: longest gap between two loop iterations (100 KB / 40 KB live); MMU(10 ms) | 3,981-4,003 / 2,841-2,851; 63-64% / 69-71% |
| the seal at the end of boot (`gc-seal-us`, once per VM boot) | 3,678 |

**Idle** (`t/hw/idle.raku`): over the 3.2 s of a run that waits 3 s in a
react with a 10 Hz timer (sending the program and booting its VM
included), the CPU slept in WFI 93.5-93.7% of the time (`idle-ms` in
`--info`). An idle board with no host: 99.9%.

**Throughput.** A `Supply.interval(0.001)` with an empty body keeps up
(501 ticks in 0.5 s). Each `.edges` event costs about 0.8 ms of CPU
(`.falling`: 0.4-0.5 ms), so the board handles a few hundred edge events
per second; a body that makes 2,000-slot arrays (2.5 ms each) every 3 ms
saturates it. USB keeps up under load: 3,000 lines of 60 characters
printed during 100 Hz pin events arrived complete.

**Edge storms** (`t/hw/edge-storm.raku`). A listened pin driven faster
than that only costs what the edge tasks' shared re-arm budget allows
(a burst of 64 wake-ups, then one per 50 µs): with PWM driving GPIO 2
at 1 MHz under a `whenever $p.rising`, a 0.5 s react ends after 517-538
ms and a 10 s one after 10,040 ms, the host connection stays up, and
`.dropped` counts the overflow (10,058 in 0.5 s; 194,084 in 10 s, with
6,344 edges delivered). Edges arriving while a task waits merge in the
pin's latch. Before the budget the edge interrupt kept the CPU busy and
the watchdog reset the board after 8 s. Not fixed: the event ring is
shared, so while a storm keeps it full, timer events are dropped too: a
100 Hz `Supply.interval` next to the storm ticked 2 times in 0.5 s and
24 times in 10 s (the react's own `Promise.in` still fired on time).

**Why the VM paths are slow.** Raku code inside the RAM-placed
interpreter loop runs at 1.3 cycles per instruction (QEMU's instruction
count against the board's time): a `for` loop iteration takes 3.6 µs. A
sub call is 17 µs (1.4 cycles per instruction), a method call 21 (1.5),
`.new` 59 (2.0), a native about 24, and the event and sleep paths up to
8 cycles per instruction: everything but the loop (natives, the
scheduler, the prelude's bytecode, the runtime, USB) runs from flash
through the 16 KiB XIP cache. On an event-heavy program 94% of its
accesses hit; a miss costs ~110 cycles at the 75 MHz the firmware sets,
so about a third of the time goes to waiting for flash. The boot ROM's
50 MHz made a native call 52 µs instead of 24-32 (depending on how a
build's code falls into the cache). Quad-I/O XIP (needs a
flash status write), more code or the prelude in RAM (the GC heap would
shrink) and a shorter event path in the prelude are the ways out.

**Not verified on hardware:** edges from a real (bouncing) button and
the firmware's recovery of an edge lost between the latch read and the
re-arm (the pull stimulus never lands in that window: the edge task runs
before the next Raku statement; PWM edges are asynchronous, but 100 Hz
is too slow to hit a window of a few µs often enough to tell); idle
current; safe boot after real crashes; behaviour with things attached to
GPIO 2/3 (the t/hw programs then fail: they need those pins floating).

## ESP32 boards (M9, in progress: the S3 firmware has run on a PaperS3 and a Nano ESP32, the C6 firmware on a Nesso N1; nothing on a C3)

ADR 0018 adds an ESP port (`ports/esp`) for the ESP32-C6, the ESP32-S3
and the ESP32-C3. **The S3 and C6 firmware have run on silicon**: the S3
on the user's M5Stack PaperS3 and Arduino Nano ESP32 (M9 step 10, ADR
0018's status notes: on each, `just test-hw` passes 118 of 118 with the
GC heap in internal RAM, and so do the tethered and `gc-psram` builds;
the Nano is the S3's gating board for M9b, ADR 0018 D14 as amended),
the C6 on the user's Arduino Nesso N1, the first C6 silicon and the C6's
gating board for M9b (2026-12-04: 113 of 118 on its first run, the five
failures all programs that blink `LED`, which the board lacks, now
skipped by their `requires: led` tag; then 118 of 119 in four runs, all
but the deliberate hang: **after a watchdog reset the Nesso does not
come back without a host line reset** (a power cycle untried); below). The C3 firmware is built, linked
and sized only, and the C6 DevKitC and the S3 DevKitC and XIAO
definitions have run on no board. Since M9 steps 5 and 6 the C6, C3 and S3
firmware is the full board runtime (the console, the tether protocol, the
standalone REPL, installs and autorun, pins, timers, the LED, MMIO, safe
boot); the two QEMU boards run on Espressif's QEMU (`esp32c3` and
`esp32s3` machines), where tier 1's firmware lanes (step 7, `just
test-qemu` in the esp shell, `tools/test-qemu-esp`) put them through the
whole tier-2 runner, `tools/run-hw`: the REPL, the transcripts, the
tier-1 programs against the host, installs and autorun, packages,
constant tables and, on the S3, the deliberate overflow (docs/testing.md,
"Tier 1: the ESP firmware lanes"). The boards are definitions in
`ports/esp/logic/src/boards.rs`, printed by `cargo run -p xtask -- board
NAME` (`--port esp` lists them):

| Board | Chip | Console | `LED` | `TEST0`, `TEST1` | BOOT | Flash, PSRAM |
| --- | --- | --- | --- | --- | --- | --- |
| `esp32c6-devkitc`: ESP32-C6-DevKitC-1-N8 v1.2 | ESP32-C6 (RV32IMAC, 160 MHz) | USB-Serial-JTAG (senses DTR) | WS2812 on GPIO8 | GPIO2, GPIO3 | GPIO9 | 8 MB |
| `esp32c6-nesso`: Arduino Nesso N1 (TPX00227; M5Stack's LoRa C6 module, the QFN40 ESP32-C6) | ESP32-C6 | USB-Serial-JTAG (its USB-C; senses DTR) | none (the green LED is an I/O expander's pin) | GPIO2, GPIO6 (HAT `D2`, `D3`) | none (download mode: a long press of the power button) | 16 MB (external) |
| `esp32s3-devkitc`: ESP32-S3-DevKitC-1-N16R8 v1.1 | ESP32-S3 (Xtensa LX7, 240 MHz) | USB-Serial-JTAG | WS2812 on GPIO38 | GPIO4, GPIO5 | GPIO0 | 16 MB, 8 MB Octal |
| `esp32s3-devkitc-v10`: the same board, v1.0 | ESP32-S3 | USB-Serial-JTAG | WS2812 on GPIO48 | GPIO4, GPIO5 | GPIO0 | 16 MB, 8 MB Octal |
| `esp32s3-xiao`: Seeed XIAO ESP32S3 | ESP32-S3 | USB-Serial-JTAG | GPIO21, lit when low | GPIO1, GPIO2 (`D0`, `D1`) | GPIO0 | 8 MB, 8 MB Octal |
| `esp32s3-papers3`: M5Stack PaperS3 (ESP32-S3R8) | ESP32-S3 | USB-Serial-JTAG (its USB-C) | GPIO0, lit when high | G1, G2 (the expansion port) | none | 16 MB, 8 MB Octal |
| `esp32s3-nano`: Arduino Nano ESP32 (NORA-W106-10B: ESP32-S3R8) | ESP32-S3 | USB-Serial-JTAG (its USB-C) | GPIO48 (`D13`), lit when high | GPIO5, GPIO6 (`D2`, `D3`) | GPIO0, the B1 pin (no button) | 16 MB (Quad, on the board), 8 MB Octal |
| `esp32s3-qemu`: Espressif QEMU's `esp32s3` machine | ESP32-S3 | UART0 (GPIO43 TX, GPIO44 RX) | GPIO21 (no LED there; the machine models no pad) | GPIO4, GPIO5 | none | 8 MB image (`-m 8M`, octal, for `gc-psram`) |
| `esp32c3-rust`: ESP32-C3-DevKit-RUST-1 | ESP32-C3 (RV32IMC, 160 MHz) | USB-Serial-JTAG | GPIO7 | GPIO3, GPIO4 | GPIO9 | 4 MB |
| `esp32c3-qemu`: Espressif QEMU's `esp32c3` machine | ESP32-C3 | UART0 (GPIO21 TX, GPIO20 RX) | GPIO7, as the RUST-1 (no LED there) | GPIO3, GPIO4 | none | 4 MB image |

Pins are named `GPIO<n>` (numbers work too). Each board refuses (as
"invalid pin number") its USB pins, its module's flash pins (on the S3
also the Octal PSRAM's, GPIO33-37, and GPIO45 as an output), a QEMU
board's UART0 pins, and the data pin of a WS2812 `LED`. Strapping pins
(C6: 4, 5, 8, 9, 15; C3: 2, 8, 9; S3: 0, 3, 46) work; ADR 0018's one-time
warning about them as outputs needs a warning channel the HAL does not
have yet. The `TEST0`/`TEST1` pins of the C6 DevKitC and the XIAO come
from CircuitPython's board files, not schematics: UNVERIFIED until a board
is on the bench. The C6 and C3 boards use one 4 MiB flash plan, the
Pico 2's (`layout::ESP_4MB`, ADR 0018 D6), as ESP-IDF partitions:
`ports/esp/partitions.csv` (generated from the plan; espflash reads it).
The S3's firmware outgrew that plan's 960 KiB app partition (about
1,060 KB with its prelude), so every S3 board uses D6's fallback,
`layout::ESP_S3_8MB`: 8 MiB with a 2 MiB firmware region (a 1,984 KiB app
partition), the slots, headers and prelude 1 MiB further on,
`ports/esp/partitions-8mb.csv` (`xtask board B partition_table` names a
board's).
The firmware refuses to start, repeating one sentence on its console,
when the table on flash is another one ("the partition table is not
MicroRaku's: flash the release image").

Building one (the C6 and C3 with the repo's stable Rust, the S3 in `nix
develop .#esp` with Espressif's esp toolchain), as `just budgets` does:
`tools/build-esp BOARD [full|tethered|psram]` builds the host
tool (for the prelude), the firmware as
`microraku-<board>[-tethered|-psram].elf`, runs the post-link checks
(`tools/check-esp-elf`: the float helpers come from compiler-builtins,
not the mask ROM; RAM code's calls into flash are allow-listed) and
writes the app image espflash flashes (`espflash save-image`) as
`microraku-<board>[-tethered|-psram].bin`, failing when it does not fit
the app partition. `psram` is an S3 board's `gc-psram` build. Or by hand:

```sh
cd ports/esp
cargo c6          # target/riscv32imac-unknown-none-elf/release/microraku-esp
cargo c3          # the ESP32-C3-DevKit-RUST-1
cargo c3-qemu     # Espressif QEMU's esp32c3 machine
../../tools/esp-cargo s3          # in nix develop .#esp: target/xtensa/xtensa-esp32s3-none-elf/release/microraku-esp
../../tools/esp-cargo s3-papers3  # the PaperS3 (s3-v10, s3-xiao, s3-nano, s3-qemu likewise)
../../tools/esp-cargo s3 --features gc-psram   # the GC heap in PSRAM
```

Espressif QEMU runs the QEMU boards from a merged image
(`tools/test-qemu-esp` does this for tier 1, and its `--flash STATE ELF`
keeps the program store when it writes a new firmware; by hand):

```sh
espflash save-image --chip esp32s3 --merge --flash-size 8mb \
  --partition-table ports/esp/partitions-8mb.csv --partition-table-offset 0x8000 \
  --flash-mode dio microraku-esp32s3-qemu.elf s3.bin
$MICRORAKU_ESP_QEMU/bin/qemu-system-xtensa -nographic -machine esp32s3 \
  -drive file=s3.bin,if=mtd,format=raw -serial tcp:127.0.0.1:5555,server,nowait
# a gc-psram build also needs: -m 8M -global ssi_psram.is_octal=true
microraku --board tcp:127.0.0.1:5555 -e 'say 6 * 7'
```

The prelude is part of the app image (an ESP app image holds only the
app partition, so one `espflash flash` writes firmware and prelude
together); the `mr_prelude` partition stays reserved. App images
(measured 2026-12-04, M9 step 6): C6 942,848 B, C3-RUST 938,544 B (its
tethered profile 609,456 B), `esp32c3-qemu` 938,464 B, of 983,040; the
S3 DevKitC 1,063,520 B (tethered 662,240, `gc-psram` 1,067,632), v1.0
1,063,568, XIAO 1,056,976, PaperS3 1,055,904, `esp32s3-qemu` 1,059,616,
of 2,031,616; the Nano ESP32 (2026-12-04, its tier-2 runs, with the
B1 gesture) 1,057,264 (tethered 660,208, `gc-psram` 1,061,392); the
Nesso N1 (2026-12-04, its first tier-2 run) 940,768 of 983,040.

What the ESP firmware does with the chip (ADR 0018 D5-D11; UNVERIFIED on
silicon except where the PaperS3's, the Nano ESP32's or the Nesso N1's
runs are named):

* **Console**: the USB-Serial-JTAG (`303a:1001`, serial number = MAC). Its
  TX ring drops output (and counts it: `INFO`'s `console-dropped`) when
  no host reads for 50 ms, and says `[N bytes of output dropped: no host
  was reading]` once one reads again. Except in the first 3 s after boot
  (the boot grace, ADR 0018 D5 as amended): after a reset the board's
  USB comes back before the host reopens the port (about 1 s on the
  PaperS3), so the banner and an autorun program's first lines wait for
  it instead of being dropped. A program that fills the 1 KiB ring and
  the 8 KiB console queue in that window waits until the grace ends or
  2 s pass with no progress; past it the VM waits on USB at most for one
  50 ms stall. The C6
  reads the host's DTR (output is discarded while it is low, as on the
  Picos); the C3 and S3 count USB frames instead (bus activity, not an open
  port). Every USB packet the board sends holds at most 63 bytes, so a
  reply never ends on a full 64-byte packet, which a host would hold
  back until more output came. The QEMU boards use UART0 at 115200 baud.
* **RAM**: the stack at the top of main RAM where esp-hal starts it
  (56 KiB plus the guard's rounding), an 8 KiB guard below it, and the GC
  heap carved at boot from the end of the statics (budgets.toml
  2026-12-04: 349,392 B on the C6, 282,896 B of it free once the prelude
  has loaded on the Nesso N1, 218,912 B on the C3-RUST, 214,208 B on
  the S3 DevKitC, whose RAM code takes DRAM too; 216,656 B on the
  PaperS3 and the Nano ESP32, measured on the boards too, with
  152,144-152,208 B free once the prelude has loaded); the Rust heap is 64 KiB (S3: 72 KiB) of the
  region the bootloader used. An S3 `gc-psram` build swaps them: the
  carved region is the Rust heap and all 8 MB of PSRAM, at 40 MHz, the GC
  heap; without working PSRAM it refuses to start ("this firmware needs
  PSRAM; flash the build without gc-psram").
* **Stack overflow**: the standalone REPL's stack check (ADR 0012) first;
  behind it debug trigger 2 over the guard (a store there traps before it
  happens; it covers the main task, not interrupt handlers, which only
  the SP monitor watches) and the SP monitor. Either records "stack
  overflow", says so on UART0 and the USB console (waiting at most
  15 ms for the line to leave) and resets;
  safe boot reports it (run-hw's deliberate overflow on the PaperS3 and
  the Nano ESP32: the board came back reporting "restarted after a stack
  overflow"; on the S3 see its bullet below for which backstop fires). A chip without a third debug trigger, or whose
  trigger does not keep the values written (a debugger left it in debug
  mode: power-cycle the board), refuses to start. `esp32c3-qemu` arms
  neither backstop (Espressif's QEMU has two triggers and no
  ASSIST_DEBUG) and keeps the stack check.
* **Watchdog and safe boot**: the RTC watchdog (8 s, system reset), fed by
  the firmware; the crash record lives in RTC FAST memory with a check
  word (on the PaperS3, a watchdog reset was reported as "restarted
  after a hang: watchdog"; run-hw's test 11 hangs every board on purpose
  and times the reset against the 8 s; on the Nesso N1, a C6, the reset
  comes on time but the board does not come back without a host line
  reset (a power cycle untried): its section below). Three crash resets in a row skip autorun
  once, as on the Picos (on the Nano ESP32, three deliberate overflows in
  a row with blink installed: the third boot said "safe boot: autorun
  skipped after 3 crash resets; `microraku --board PORT --uninstall`
  removes the program"; a `--hard-reset` then booted normally with blink
  autorunning, as a host reset restarts the count).
  **Pressing BOOT during the first second after a reset** also skips
  autorun once (holding BOOT *at* reset enters the ROM's download mode
  instead: the button is a strapping pin).
* **`LED`**: a WS2812 (the DevKits) is a virtual pin: `.high`, `.low`,
  `.toggle` and reads of the last level; it is lit a dim white. Each
  write sends one frame and then holds the line low 300 µs, longer than
  any WS2812 or SK6812 needs to latch, so a write takes about 330 µs. The
  C3-RUST's LED is GPIO7.
* **MMIO** (`repr('MMIO')`, `esp_logic::mmio`): on the C6 and C3, the GPIO
  matrix (`OUT`, `ENABLE` and their set/clear aliases, `IN`,
  `FUNCn_OUT_SEL_CFG`), the IO MUX pad registers, LEDC's timers and
  channels (the firmware turns LEDC's clock on), and SYSTIMER unit 0's
  update trigger and value. Reserved pins stay protected in every one of
  them; `FUNCy_IN_SEL_CFG` (indexed by input signal) is read-only in M9.
  Anything else is `MMIO address not mapped`.
* **`:bootsel`** says how to reach download mode ("this board enters
  download mode through espflash's reset (or hold BOOT and press RESET);
  nothing to do"): the firmware cannot reboot into it.

### Per chip

What differs between the three chips (ADR 0018 D2, D5, D9-D11; every
figure is a build's, except the boards' named as measured):

* **ESP32-C6** (`esp32c6-devkitc`, `esp32c6-nesso`; RV32IMAC, the repo's stable Rust,
  160 MHz). Reserved: GPIO12-13 (USB), 24-26 and 28-30 (the module's
  flash). Strapping: 4, 5, 8, 9, 15. On the DevKitC `TEST0`/`TEST1`:
  GPIO2, GPIO3 (UNVERIFIED against the board's schematic), `LED` the
  WS2812 on GPIO8, BOOT GPIO9 (the Nesso N1's: below). The console reads the host's DTR (USJ `CHIP_RST.dtr`), so
  output stops while no terminal has the port open, as on a Pico. MMIO:
  the GPIO matrix, IO MUX, LEDC and SYSTIMER unit 0 (above). RAM: GC heap
  349,392 B, stack 58,896 B, 18,438 B of RAM code. Overflow backstop:
  trigger 2 over the 8 KiB guard, and the SP monitor. App image 942,800
  B of 983,040.
* **Arduino Nesso N1** (`esp32c6-nesso`, TPX00227, made with M5Stack;
  the user's board, the C6's tier-2 board and the first C6 silicon this
  firmware ran on): M5Stack's LoRa C6 module, which holds the QFN40
  ESP32-C6 (the only C6 without flash in the package), a 16 MB
  GD25Q128/W25Q128 on the chip's dedicated SPI-flash pins, the SX1262
  LoRa radio and one of the board's two PI4IOE5V6408 I/O expanders; no
  PSRAM. The one USB-C goes straight to the chip's USB pins, so the
  console is the USB-Serial-JTAG (`303a:1001`), DTR sensed as on every
  C6. The board has **no `LED`**: its green user LED is the second
  expander's pin E1.P7, not a GPIO, and the IR LED (GPIO9) and the
  buzzer (GPIO11) hang on MOSFET gates through 1 µF, so only a changing
  level lights or sounds them; both stay usable by number. A program
  that blinks `'LED'` stops with "this board (esp32c6-nesso) has no pin
  named LED", and the repo's programs that do are tagged `# requires:
  led`. `TEST0`/`TEST1` are the HAT port's D2 and D3 (GPIO2, GPIO6: no
  strap, no pull resistor); for `t/hw` leave them **unconnected**
  (nothing in the HAT port): the pin tests use the pins' own pulls as a
  wire-free edge source. Refused (as "invalid pin number") besides the
  C6's USB and flash pins: GPIO27, the QFN40's VDD_SPI pad (the external
  flash's supply), GPIO14, which the QFN40 package does not bond out,
  the internal I2C bus (8, 10: the charger, fuel gauge, touch, IMU and
  both expanders), SYS_IRQ (3), the SX1262's IRQ and BUSY (15, 19), the
  LCD's CS and RS (16, 17), GPIO18 (tied to GND on the board) and the
  SPI bus the LCD shares with the radio, with the LoRa NSS (20-23). Free
  for programs: the Grove pins (4, 5, both straps), the HAT pins (2, 6,
  7), the IR LED (9), the buzzer (11), GPIO0 and GPIO1 (the 32 kHz
  crystal pins, which leave no pad of the module). There is no BOOT or
  RESET button: the power button goes to a PMS150G power controller,
  whose **long press** pulls GPIO9 (the BOOT strap) low and restarts the
  module, so the chip starts in the ROM's download mode (a single press
  resets, a double press powers off). So no safe-boot gesture
  (`boot_button` none, as on the PaperS3), and download mode comes
  through espflash's reset over the USB-Serial-JTAG or that long press.
  **The first flash** (2026-12-04): first save the factory flash, all 16
  MB, with `espflash read-flash 0 0x1000000
  target/hw-backup/nesso-n1-factory-<MAC>.bin` (`target/` is
  git-ignored); `espflash write-bin 0 <file>` puts it back.
  Measured on the board (2026-12-04, ESP32-C6 rev v0.2): the first `just
  test-hw` run passed 113 of 118. The five failures were the programs
  that blink `LED` (t/qemu/react-blink.raku, t/qemu/react-idle.raku,
  t/spec/modules/pkg-app/uses-packages.raku, examples/blink.raku, and the
  packages test, whose package blinks it), now skipped by their
  `requires: led` tag (`t/hw/expected-skips.txt`; run-hw installs a
  counter instead of blink and the packages test blinks `TEST0`). Four
  runs since: **118 of 119** each, with exactly its 23 expected skips:
  the pin tests on the unconnected HAT pins, the GC and latency
  programs, the REPL, installs and autorun, the console's opens and
  closes, `--hard-reset` and the deliberate overflow (the board reset,
  answered again after 10.6 s, and safe boot said so) all pass; the
  deliberate hang fails (below). GC heap 349,392 B, 282,896 B free after
  boot; the Rust heap keeps 12,232 B; GC pause 3.06 ms with 100 KB live;
  the REPL's line median 6.5 ms. Its budgets are `budgets.toml`'s
  `[hw.esp32c6-nesso]`, `[gc.esp32c6-nesso]`, `esp32c6_nesso_*` in
  `[ram]` and `microraku_esp32c6_nesso_bytes`.
  **Caveat: after a watchdog reset the board does not come back by
  itself.** The watchdog resets the chip on time (8.07 s after run-hw's
  deliberate hang, `--test-hang`), but then the board neither answers
  nor enters download mode; it stays that way (42 s in one run, until
  run-hw stepped in). Only a host line reset, `microraku --board PORT
  --hard-reset` (which run-hw does when a board does not answer), was
  shown to bring it back (a power cycle was not tried, UNVERIFIED). A Raku program that loops never reaches
  the watchdog (Ctrl-C and `--uninstall` stop it); what does is a hang
  below Raku (a firmware bug), and on the Nesso that leaves the board
  dead until the host resets it (or, UNVERIFIED, its power is cycled); a host reset
  restarts safe boot's crash count, so safe boot does not catch a hang
  that repeats. The cause is UNVERIFIED (ADR 0018's note "First C6 silicon": a
  boot that stalls in clock or PMU setup after an RTC-watchdog reset, or
  the board's flash supply, VDD_SPI on GPIO27, not restored by it); the
  PaperS3 (S3) and the Nano RP2040 Connect come back from theirs. Not
  shown on the C6 yet: a crash loop stopping autorun. Sources: Arduino's
  Nesso N1 user manual, full pinout, schematic and block diagram,
  M5Stack's Arduino Nesso N1 page, arduino-esp32's `arduino_nesso_n1`
  variant and `boards.txt`, Espressif's ESP32-C6 datasheet v1.6 (the
  definition's doc comment in `ports/esp/logic/src/boards.rs` names
  them). UNVERIFIED: the flash chip (the chip's revision, v0.2, was
  recorded since), what the module does with GPIO0 and
  GPIO1, that the PMS150G only ever pulls GPIO9 low, and the user
  manual's "GPIO-controlled" green LED (the pinout, M5Stack and the
  variant put it on E1.P7).
* **ESP32-C3** (`esp32c3-rust`, the DevKit-RUST-1; RV32IMC: no atomics;
  stable Rust; 160 MHz). Reserved: GPIO12-17 (flash), 18-19 (USB).
  Strapping: 2, 8, 9. `TEST0`/`TEST1`: GPIO3, GPIO4. `LED`: GPIO7 (the
  board's WS2812 on GPIO2 is not the `LED`). BOOT: GPIO9. The USJ cannot
  sense DTR: the console counts USB frames instead (the bus is up, not
  "a terminal is open"), so output with no reader is dropped after 50 ms
  (after the 3 s boot grace) and counted. MMIO as the C6's (its own
  addresses). RAM: GC heap 218,912 B, stack 58,368 B. The tethered profile (no compiler on the
  board) is built too: 609,408 B. `esp32c3-qemu` is the same chip on
  Espressif QEMU's `esp32c3` machine with a UART0 console on GPIO21/20
  (reserved there), `LED` on GPIO7 (a plain output: the machine models
  no pad) and no BOOT; tier 1's `esp32c3` firmware lane runs it
  (`tools/test-qemu-esp esp32c3`). Espressif's machine has no stack
  guard that can stop a Rust overflow (two triggers, no NAPOT match),
  so its overflow test is skipped.
* **ESP32-S3** (`esp32s3-devkitc`, `esp32s3-devkitc-v10`,
  `esp32s3-xiao`, `esp32s3-papers3`, `esp32s3-nano`, `esp32s3-qemu`; Xtensa LX7,
  Espressif's esp toolchain, 240 MHz; since step 6). Reserved: GPIO19-20
  (USB), 26-32 (flash), 33-37 (Octal PSRAM), GPIO45 as an output (a
  strapping pin that sets the flash voltage); GPIO22-25 do not exist.
  Strapping: 0, 3, 46. `TEST0`/`TEST1`: GPIO4, GPIO5 (the XIAO: GPIO1,
  GPIO2; the Nano: GPIO5, GPIO6). `LED`: the WS2812 on GPIO38 (v1.0:
  GPIO48), the XIAO's GPIO21, lit when low, the Nano's GPIO48, lit when
  high. BOOT: GPIO0 (none on the PaperS3; on the Nano the B1 pin, no
  button). Console: the USJ without DTR (as the C3);
  the USB-OTG console is M10's. MMIO: the GPIO matrix with its second
  bank (`OUT1`, `ENABLE1`, `IN1`: GPIO32-48), IO MUX, LEDC's eight
  channels and SYSTIMER unit 0. The 8 MiB flash plan (above). PSRAM
  (8 MB Octal) as the GC heap is a separate `gc-psram` build at 40 MHz
  until tier 2 measures it (ADR 0018 D7). Overflow backstop: esp-hal's
  4-byte DBREAK0 on the guard's top word (a debug exception, taken at
  level 6; it stops the deliberate overflow on Espressif's QEMU, which
  has no ASSIST_DEBUG), an ASSIST_DEBUG region-write
  monitor over the guard (on silicon it stops the deliberate overflow
  first: the Nano ESP32 said `microraku: stack overflow (region monitor);
  resetting`, as a frame that steps over DBREAK0's one word is the
  region monitor's), and, only in a build with the
  `sp-monitor-probe` feature, the undocumented SP monitor (D9's tier-2
  probe; not exercised on silicon). RAM: GC heap 214,208 B on the
  DevKitC, 216,656 B on the XIAO, the PaperS3 and the Nano, stack 64 KiB,
  26,516 B of RAM code.
  `esp32s3-qemu` (UART0 on GPIO43/44, `LED` on GPIO21, a plain output)
  runs in tier 1's `esp32s3` firmware lane on Espressif's QEMU, where
  DBREAK0 stops the deliberate overflow and the deepest compile at
  `max_depth` 32 measured 38,341 B of the 64 KiB stack (ADR 0018 step 7).
* **M5Stack PaperS3** (`esp32s3-papers3`, the user's board; the first ESP
  board that ran this firmware): the ESP32-S3R8 with 16 MB of flash
  and its USB-C on the chip's USB-Serial-JTAG. The e-ink panel, microSD,
  touch, RTC, IMU, battery and power circuits take most GPIOs, which the
  firmware refuses (as "invalid pin number"): 3-18, 38-42, 44-48,
  besides the S3's USB, flash and PSRAM pins. Of them the panel's are
  6-18 and 45-46 (M5GFX's `wiring::papers3`: data and strobes 6-15, the
  pixel clock CL on 16, SPV 17, CKV 18, output enable 45, the panel's
  power 46); GPIO44 is the power-off line (a low pulse train switches the
  board off). `TEST0`/`TEST1` are G1 and G2 on the expansion port
  (HY2.0/Grove: GND, 3V3, G1, G2); for `t/hw` leave them **unconnected**
  (nothing plugged into the port): the pin tests use the pins' own pulls
  as a wire-free edge source. `LED` is GPIO0, lit when high (M5Unified's
  board code; GPIO0 is also the BOOT strap). No BOOT button is read:
  download mode comes through the USB-Serial-JTAG (espflash). Free for
  programs besides: 21 (the buzzer) and 43. Sources: M5Stack's PaperS3
  page, M5Unified and M5GFX, not a schematic; GPIO43's wiring and the
  LED's polarity are UNVERIFIED. Measured on the board (M9 step 10):
  `just test-hw` 118 of 118 with the internal GC heap (216,656 B,
  152,144-152,208 B free after boot), its tethered build's tests too;
  the `gc-psram` build (8 MB GC heap, 8,198,432 B free after boot) 104
  of 118 before this step's fixes, 118 of 118 after them. Its tier-2 budgets are
  `[hw.esp32s3-papers3]` and `[gc.esp32s3-papers3]`.
* **Arduino Nano ESP32** (`esp32s3-nano`, ABX00083; the user's board,
  the S3's gating board for M9b since 2026-12-04, ADR 0018 D14 as
  amended):
  u-blox's NORA-W106-10B module, which is the ESP32-S3R8 (8 MB Octal PSRAM
  in the package, no flash in the module), with a 16 MB GD25B128EWIGR on
  the board in Quad mode (GPIO27-32). Its one USB-C goes straight to the
  chip's USB pins (no USB-UART chip), so the console is the
  USB-Serial-JTAG, as on the PaperS3. Arduino's D and A numbers are not
  GPIO numbers; programs use `GPIO<n>`: D0 GPIO44 (RX), D1 GPIO43 (TX,
  through 499 Ω), D2-D7 GPIO5-10, D8 GPIO17, D9 GPIO18, D10 GPIO21, D11
  GPIO38, D12 GPIO47, D13 GPIO48; A0-A3 GPIO1-4, A4-A7 GPIO11-14; B0
  GPIO46 and B1 GPIO0 (strapping pins). `LED` is D13's yellow LED
  (GPIO48 through a MOSFET, lit when high). The RGB LED (lit when low: red
  GPIO46, green GPIO0, blue GPIO45, which the S3 refuses as an output;
  boards of the first batch have green and blue swapped) stays usable by
  number. `TEST0`/`TEST1` are D2 and D3 (GPIO5, GPIO6); for `t/hw` leave
  them **unconnected**: the pin tests use the pins' own pulls as a
  wire-free edge source. Refused besides the S3's USB, flash and PSRAM
  pins: GPIO15-16, the 32.768 kHz crystal (on no header). The JTAG test
  pads on the back (GPIO39-42) are free. There is no BOOT button, only
  RST, but the BOOT strap is the B1 pin: the safe-boot gesture (skip
  autorun once) is connecting B1 to GND within the second after releasing
  RST (connected before RST is released, the ROM's download mode starts
  instead). While MicroRaku runs, the RGB LED glows faintly purple
  (GPIO45/46's reset pull-downs), as in download mode: tell them apart by
  the USB device and the banner. **The first flash** (as it went on the user's board, 2026-12-04):
  first save Arduino's flash, all 16 MB (its bootloader, its partition
  table at 0x8000, its app): in download mode (below), `espflash
  read-flash 0 0x1000000 target/hw-backup/nano-esp32-factory-<MAC>.bin`
  (`target/` is git-ignored); `espflash write-bin 0 <file>` puts it
  back. Arduino's own firmware runs the S3's USB-OTG (TinyUSB,
  `2341:0070`, DFU uploads), not the USB-Serial-JTAG, so espflash cannot
  reset it into download mode and cannot connect; put the chip in the
  ROM's download mode by hand (Arduino's "ROM boot mode"): a jumper from
  GND to **B1**, press **RST** while they are shorted, remove the jumper.
  The ROM then enumerates as Espressif's `303a:1001`. **Do not start
  with `tools/run-hw`**: it asks the board `microraku --board --info`
  before it flashes, a chip waiting in download mode answers nothing, and
  run-hw bails out ("does not answer microraku --board --info") without
  flashing. Flash with espflash by hand (`tools/build-esp esp32s3-nano`,
  then as below, `--flash-size 16mb`). After this first flash espflash's
  reset leaves the chip in download mode (Arduino's instructions say to
  press RST once after the first upload): press **RST** once, or let
  `espflash monitor --port …`'s reset boot it, and the banner comes. From
  then on the firmware's USB-Serial-JTAG lets espflash and
  `tools/run-hw` reset and flash the board themselves (by MAC, as every
  ESP board). Flashing replaces Arduino's bootloader and partition table
  (its recovery image at 0xF70000 is left, unreachable); to go back to
  Arduino, write the saved image back, or enter ROM download mode the
  same way and, in the Arduino IDE (board "Arduino Nano ESP32", Tools >
  Programmer > Esptool), run Tools > Burn Bootloader and then Sketch >
  Upload Using Programmer, then press RST (Arduino's help-center article
  "Reset the Arduino bootloader on the Nano ESP32").
  Measured on the board (M9 step 10, ADR 0018's note "Step 10, the S3's
  gating board"): an ESP32-S3 rev v0.2 (secure boot and flash encryption
  off) with this firmware's console as `303a:1001`; `just test-hw` 118 of
  118 in three runs with the internal GC heap (216,656 B, 152,208 B free
  after boot) and with exactly its expected skips, and so its tethered
  and `gc-psram` builds; the deliberate overflow stopped by the region
  monitor (above), a crash loop stopping autorun (above). Its tier-2
  budgets are `[hw.esp32s3-nano]` and `[gc.esp32s3-nano]`.
  Sources: Arduino's datasheet, schematic (V0.3) and full pinout,
  Arduino's help-center articles on the B0/B1 pins and on resetting the
  bootloader, arduino-esp32's `arduino_nano_nora` variant and
  `boards.txt`, u-blox's NORA-W10 data sheet. UNVERIFIED: which RGB LED
  the board has (the first batch swapped green and blue), the B1
  safe-boot gesture (built in, not tried). The NORA-W106-10B
  is specified to +65 °C ambient without the PSRAM ECC that esp-hal does
  not enable (85 °C with it).

The S3 needs Espressif's esp toolchain 1.97.0.0 (`nix develop .#esp`,
ADR 0018 D1). Octal-flash S3 boards (DevKitC-1-N32R8V, N32R16V,
WROOM-2) are not supported: esp-storage has no Octal-flash code.

### An ESP board on the computer (ADR 0018 D5)

Everything in this section was built and tested against fake devices in
M9 step 8. Since step 10 two S3 boards have been on this project's
runner (Linux), a PaperS3 and a Nano ESP32: flashing with espflash, the
per-board lock, finding the tty by MAC, opening and closing the console
without a reset and `--hard-reset` worked on both, and on a C6 board, a
Nesso N1, whose console senses DTR (2026-12-04). That the C6 discards
output while DTR is low, the C3, macOS and `--board auto`'s probe are
still untested on a board.

* **Permissions**: the udev rules above (`303a:1001`: the tty for the
  console, the USB device for `xtask usb-reset`).
* **Finding it**: the console is the chip's USB-Serial-JTAG (USJ), USB
  `303a:1001` on the C3, C6 and S3 whatever firmware runs, with the
  chip's MAC as its serial number:
  `/dev/serial/by-id/usb-Espressif_USB_JTAG_serial_debug_unit_<MAC>-if00`.
  `microraku --board auto` finds a Pico by name first and then touches
  no ESP tty; only when it finds none, and **on Linux only**, it sends
  `HELLO` to every `303a:1001` tty (0.5 s each) and uses the one that
  answers as MicroRaku. A tty another program holds (another
  `microraku`, espflash, picocom) is skipped and named; every
  `microraku` takes an exclusive lock on the tty it opens, so two never
  talk to one board at once. Probing is not free for a board running
  other firmware: Linux opens the port without resetting the chip (see
  below), but that firmware receives the `HELLO` frame's bytes, whose
  `0x01` bytes are Ctrl-A (a MicroPython REPL switches to its raw mode
  and stays there). Give `--board PORT` when such a board is attached,
  and on macOS (`--board /dev/cu.usbmodem…`).
* **Flashing**: `tools/build-esp BOARD` (above), then

  ```sh
  espflash flash --skip-update-check --chip esp32c6 --port /dev/ttyACM0 \
    --partition-table ports/esp/partitions.csv --partition-table-offset 0x8000 --flash-size 8mb --flash-mode dio \
    ports/esp/target/riscv32imac-unknown-none-elf/release/microraku-esp32c6-devkitc.elf
  ```

  (`--chip esp32c3 --flash-size 4mb` and the C3 ELF for the C3-RUST; for
  an S3 board `--chip esp32s3 --partition-table ports/esp/partitions-8mb.csv
  --flash-size 16mb` (the XIAO: `8mb`) and its ELF from
  `ports/esp/target/xtensa/xtensa-esp32s3-none-elf/release/`).
  espflash resets the chip into its ROM's download mode and back through
  the USJ itself; no button is needed. `tools/run-hw` does the same.
* **The modem lines.** On a USJ, RTS=1 with DTR=0 holds the chip in
  reset and RTS=0 with DTR=1 sets its download flag. `microraku` never
  sets one line alone: Linux raises both together on open and drops both
  together on close, which does nothing to the chip (read from Linux's
  `cdc-acm.c`; on the PaperS3, run-hw's test 9 confirms it), and
  `microraku` leaves that alone;
  on macOS it sets both to 1 after opening (whether macOS passes through
  another state first is UNVERIFIED). A terminal program that sets DTR
  or RTS alone can reset the board or leave it in download mode; one that
  leaves the lines as the OS sets them is safe (UNVERIFIED per program).
* **Recover**, from mild to drastic:
  1. Ctrl-C, `--uninstall`, `--reset` as on a Pico.
  2. **`microraku --board PORT --hard-reset`**: RTS=1/DTR=0 for 0.1 s,
     then both up, one request each (`TIOCMSET`): the chip resets in
     hardware, so this works on a hung firmware. Safe boot treats it as a
     host reset, not a crash. It refuses `auto` (a hung board cannot
     answer), `tcp:`/`unix:` ports, and on Linux any tty that is not
     `303a:1001` (with `MICRORAKU_HARD_RESET_SERIAL=MAC`, also one whose
     serial is another MAC: `tools/run-hw` sets it, so a board that took
     the tty's name is never reset) or that another program holds.
  3. **`cargo run -p xtask -- usb-reset MAC`**: Linux's `USBDEVFS_RESET`
     on the board's USB device, found by its MAC in sysfs, for a USJ that
     stopped responding at all (esp-hal's own test rack sees such
     wedges). Needs the `SUBSYSTEM=="usb"` rule above.
  4. **Hold BOOT and press RESET**: the ROM's download mode, then flash
     with espflash. (BOOT pressed during the first second after a reset,
     instead, skips autorun once: see above.) On the Nano ESP32, which
     has no BOOT button: a jumper from B1 to GND while pressing RST, then
     remove it; flash with espflash (`tools/run-hw` cannot: a chip in
     download mode does not answer `--info`) and press RST once after.
     On the Nesso N1, which has no BOOT or RESET button: hold the power
     button until the module restarts in download mode, then flash with
     espflash.
  5. Unplug and plug in again.
* **`tools/run-hw`**: name each board by its MAC in `runners.local.toml`
  (`[hw.boards.c6-a]`, `board = "esp32c6-devkitc"`, `usb_serial =
  "F4:12:FA:…"`; `runners.local.toml.example`). Without a table, a run
  does not guess which definition an attached `303a:1001` is (the ID
  names no board) and says how to name it; `MICRORAKU_HW_BOARDS=esp32c6-devkitc`
  takes the one ESP board on USB. The runner builds with
  `tools/build-esp`, flashes with espflash (the runner of every ESP
  pool, unless `MICRORAKU_HW_RUNNER=none`), finds the tty again by MAC
  after every reset (its name can change when it re-enumerates), checks
  that `HELLO` names the pool's board, and locks
  `/tmp/microraku-board-<definition>-<MAC>.lock`. A board that does not
  answer is sent `--reset`, then `--hard-reset`, then `xtask usb-reset`.
  Its own test on ESP boards: three opens and closes of the console must
  leave the chip running (`--info`'s `uptime-ms` goes on), and
  `--hard-reset` must restart it with a plain banner. The overflow test
  expects "restarted after a stack overflow" (trigger 2). The boards'
  lines in `t/hw/expected-skips.txt` are written at their first run.

## Without a board

Everything above runs against a simulated board in the test suite
(`cargo test -p tether`, `cargo test -p port-host --test board`): the
same runtime code with a simulated HAL (a virtual clock: `sleep` takes no
real time) and simulated flash, reachable over TCP or a Unix socket.
The QEMU tether board runs the same board runtime on an emulated
Cortex-M33 with emulated NOR flash kept in a file, so installs survive
restarts; `just test-qemu` drives it through the whole workflow, power
cuts included, once with the Pico 2's settings and once as ARMv6-M code
with the Pico's RAM split and settings (`MICRORAKU_QEMU_TARGET=
thumbv6m-none-eabi`, also for `tools/qemu-board`; docs/testing.md, "Tier
1: two lanes"). A fault on the QEMU board resets it as on a Pico, and
the next banner says `(restarted after a fault)`. To try it by hand:

```sh
tools/qemu-board --port 4555 trace-pins   # prints the LED's pin writes
# in another terminal:
microraku --board tcp:127.0.0.1:4555 examples/blink.raku
microraku --board tcp:127.0.0.1:4555 --install examples/blink.raku
MICRORAKU_HW_RUNNER=none MICRORAKU_HW_BOARDS=pico2 MICRORAKU_HW_PORT=tcp:127.0.0.1:4555 tools/run-hw
socat -,raw,echo=0,escape=0x1d TCP:127.0.0.1:4555   # the standalone REPL; Ctrl-] quits
microraku --board tcp:127.0.0.1:4555 --repl-transcripts t/repl/*.txt   # TAP
```


## Troubleshooting

| Message | Meaning |
| --- | --- |
| `cannot open /dev/ttyACM0: permission denied` | the udev rule or group is missing (see above) |
| `no answer from ...: is it a microraku board?` | the device is not running MicroRaku firmware, or is another serial device |
| `the board's firmware and this microraku come from different builds` | firmware and `microraku` come from different checkouts: flash the firmware built from this checkout (or use the `microraku` of the board's release) |
| `the board's firmware is older than this microraku` / `this microraku is older than the board's firmware` | a tether protocol or bytecode format mismatch: flash, or update `microraku`, as the message says |
| `installed program NAME was compiled for other builtins` (banner) | the firmware was updated after the install: reinstall the program if it misbehaves |
| `this program uses the registers of the rp2350 (compiled for it); this board is an rp2040` | the program's MMIO classes were compiled for the other chip: compile it for this board (`--board PORT` does) |
| `this board (NAME) has no pin named X` | `Pin.new('X')` names a pin this board does not have |
| `This board is tethered-only (no compiler)` | the firmware was built without the standalone REPL: use `microraku --board PORT` |
| `the prelude in flash is unusable` / `no prelude in flash` | reflash firmware and prelude from one build |
| `warning: the prelude on the board differs from this host's` | you changed the prelude without reflashing; programs using the changes may fail to load |
| `the image is N bytes; the board accepts at most 32768` / `not enough RAM for a N-byte image` | the program does not fit in RAM: `--install` it (it then runs from flash) |
| `the program is too large for this board` | even installed, loading it needs more RAM than the board has: split it, or use fewer method-call sites |
| `cannot put PORT in raw mode (is it a serial device?)` | `PORT` is not a serial device: `stty` refused it |
| `this REPL session has used all of its image memory` | each REPL line stays in RAM for the session: restart `microraku --board` |
