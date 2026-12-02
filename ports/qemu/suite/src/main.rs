//! The tier-1 program partition: a data-only ELF.
//!
//! `build.rs` packs the suite staged by `tools/run-qemu` (prelude bundle,
//! program images, expected outputs; format in `port_common::suite`) into
//! `$OUT_DIR/suite.bin`, and this file places those bytes, `include_bytes!`d,
//! at the start of the PROGRAM region (`suite.x`, `../memory.x`). The
//! firmware executes the images in place from there, as the Pico 2 executes
//! images from its XIP program slots. There is no code: nothing here runs.
#![no_std]
#![no_main]

/// Packed by `build.rs`: `pub const SUITE_LEN: usize = <bytes>;`.
mod len {
    include!(concat!(env!("OUT_DIR"), "/suite_len.rs"));
}

/// 16-byte aligned, like every blob inside the suite.
#[repr(C, align(16))]
pub struct Aligned<T>(T);

/// The suite. `#[no_mangle]` gives it a stable symbol for the linker
/// script's `ENTRY`; `#[used]` and the script's `KEEP` keep it.
#[no_mangle]
#[used]
#[link_section = ".microraku_suite"]
pub static MICRORAKU_SUITE: Aligned<[u8; len::SUITE_LEN]> =
    Aligned(*include_bytes!(concat!(env!("OUT_DIR"), "/suite.bin")));

/// Required by `no_std`; unreachable, since nothing here executes.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
