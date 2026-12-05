# Espressif QEMU's `esp32s3` machine (`esp32s3-qemu`)

An emulated ESP32-S3 board of the ESP firmware (`ports/esp`). Its
definition is
[`esp32s3_qemu.rs`](../../ports/esp/logic/src/boards/esp32s3_qemu.rs),
and `cargo run -p xtask -- board esp32s3-qemu` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "Per chip" section says what the ESP32-S3 boards share.
