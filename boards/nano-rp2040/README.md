# The Arduino Nano RP2040 Connect (`nano-rp2040`)

An RP2040 board of the rp2 firmware (`ports/rp2`). Its definition is
[`nano_rp2040.rs`](../../ports/rp2/logic/src/boards/nano_rp2040.rs), and
`cargo run -p xtask -- board nano-rp2040` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "What the firmware does with the chip" section says what the
RP2040 boards share.

The RP2040's tier-2 board (`rp2_logic::boards::NANO_RP2040`, ABX00053;
the user's board): an RP2040 with 16 MB of flash, a u-blox NINA-W102
Wi-Fi/Bluetooth module (an ESP32 of its own), an LSM6DSOX IMU, an
MP34DT06 microphone and an ATECC608A crypto chip. The firmware is the
Pico's in everything but the pins: the same 768 KiB firmware region and
2 MiB flash plan (`layout::PICO`, the rest of the 16 MB is left alone),
the W25Q080 boot2 (Arduino moved the board to it, pico-sdk PR #537, since
a batch carries an ISSI chip instead of the AT25SF128A), the Pico's RAM
split, `max_depth` 20, 125 MHz; its `expected-skips.txt` lists the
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

  picotool needs the udev rule for `2e8a:0003` in docs/board.md.
* **The first flash** (2026-12-04 on the user's board): first save
  Arduino's flash in BOOTSEL, `picotool save -a
  target/hw-backup/nano-rp2040-factory-<SERIAL>.bin` (all of the flash;
  `target/` is git-ignored): the user's is
  `target/hw-backup/nano-rp2040-factory-<SERIAL>.bin`. Then
  `picotool load -v -x ports/rp2/target/thumbv6m-none-eabi/release/microraku-nano-rp2040.uf2`
  (or copy the UF2 to `RPI-RP2`), or `MICRORAKU_HW_BOARDS=nano-rp2040
  just test-hw` with the board in BOOTSEL: an RP2040 in BOOTSEL names no
  board (the Pico's chip), so a run has to name it (docs/board.md, "Which boards").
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
