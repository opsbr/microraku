# Espressif QEMU's `esp32c3` machine (`esp32c3-qemu`)

An emulated ESP32-C3 board of the ESP firmware (`ports/esp`). Its
definition is
[`esp32c3_qemu.rs`](../../ports/esp/logic/src/boards/esp32c3_qemu.rs),
and `cargo run -p xtask -- board esp32c3-qemu` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "Per chip" section says what the ESP32-C3 boards share.
