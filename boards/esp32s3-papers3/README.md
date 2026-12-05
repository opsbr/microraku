# The M5Stack PaperS3 (`esp32s3-papers3`)

An ESP32-S3 board of the ESP firmware (`ports/esp`). Its definition is
[`esp32s3_papers3.rs`](../../ports/esp/logic/src/boards/esp32s3_papers3.rs),
and `cargo run -p xtask -- board esp32s3-papers3` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "Per chip" section says what the ESP32-S3 boards share.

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
