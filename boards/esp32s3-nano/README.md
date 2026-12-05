# The Arduino Nano ESP32 (`esp32s3-nano`)

An ESP32-S3 board of the ESP firmware (`ports/esp`). Its definition is
[`esp32s3_nano.rs`](../../ports/esp/logic/src/boards/esp32s3_nano.rs),
and `cargo run -p xtask -- board esp32s3-nano` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "Per chip" section says what the ESP32-S3 boards share.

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
  then as in docs/board.md, `--flash-size 16mb`). After this first flash espflash's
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
  monitor, a crash loop stopping autorun (both in docs/board.md). Its tier-2
  budgets are `[hw.esp32s3-nano]` and `[gc.esp32s3-nano]`.
  Sources: Arduino's datasheet, schematic (V0.3) and full pinout,
  Arduino's help-center articles on the B0/B1 pins and on resetting the
  bootloader, arduino-esp32's `arduino_nano_nora` variant and
  `boards.txt`, u-blox's NORA-W10 data sheet. UNVERIFIED: which RGB LED
  the board has (the first batch swapped green and blue), the B1
  safe-boot gesture (built in, not tried). The NORA-W106-10B
  is specified to +65 °C ambient without the PSRAM ECC that esp-hal does
  not enable (85 °C with it).
