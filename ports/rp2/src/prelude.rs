//! The prelude blob, baked into the firmware ELF at the prelude region of
//! the program partition (the board's `port_common::layout` plan's `prelude`,
//! `0x1020_2000` on the Pico 2, `0x1014_2000` on the Pico). `build.rs` compiles it with the host `microraku
//! --compile-prelude --blob` and the linker script puts the section there
//! (and asserts it starts the region), so one ELF or UF2 flashes firmware
//! and prelude together. Nothing references the static: the board runtime
//! finds the blob through `Flash::mapped`, checks it (format, CRCs,
//! bytecode version, build id), passes every image through the verifier
//! and runs it in place (XIP).

include!(concat!(env!("OUT_DIR"), "/prelude.rs"));
