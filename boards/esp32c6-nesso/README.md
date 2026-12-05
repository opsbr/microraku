# The Arduino Nesso N1 (`esp32c6-nesso`)

An ESP32-C6 board of the ESP firmware (`ports/esp`). Its definition is
[`esp32c6_nesso.rs`](../../ports/esp/logic/src/boards/esp32c6_nesso.rs),
and `cargo run -p xtask -- board esp32c6-nesso` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "Per chip" section says what the ESP32-C6 boards share.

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
  `requires: led` tag (its `expected-skips.txt`; run-hw installs a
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
  **After a watchdog reset** the chip boots, but its USB-Serial-JTAG's
  CDC IN endpoint comes up wedged (`SERIAL_IN_EP_DATA_FREE` clear with
  the FIFO empty, at the firmware's first instruction; after a host
  reset it is free, and a power-on boots with a working console), so no
  reply would ever leave. The
  console's start checks for that on the C6 and then re-attaches the
  USJ (D+'s pull-up off for 100 ms, a peripheral reset, the pull-up
  back): the host sees the board leave once more and enumerate again,
  and it answers (run-hw's test 11: the reset at 8.08 s, the answer at
  8.9 s, saying "restarted after a hang: watchdog"). What leaves the
  endpoint so (the ROM or the second-stage bootloader) is UNVERIFIED
  (ADR 0018's note "The C6 watchdog finding, found and fixed"). Not
  shown on the C6 yet: a crash loop stopping autorun. Sources: Arduino's
  Nesso N1 user manual, full pinout, schematic and block diagram,
  M5Stack's Arduino Nesso N1 page, arduino-esp32's `arduino_nesso_n1`
  variant and `boards.txt`, Espressif's ESP32-C6 datasheet v1.6 (the
  definition's doc comment in `ports/esp/logic/src/boards/esp32c6_nesso.rs` names
  them). UNVERIFIED: the flash chip (the chip's revision, v0.2, was
  recorded since), what the module does with GPIO0 and
  GPIO1, that the PMS150G only ever pulls GPIO9 low, and the user
  manual's "GPIO-controlled" green LED (the pinout, M5Stack and the
  variant put it on E1.P7).
