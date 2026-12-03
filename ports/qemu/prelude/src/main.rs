//! The tether firmware's prelude, as a data-only ELF.
//!
//! `build.rs` copies the prelude blob (`port_common::prelude`: the prelude
//! images with a header naming the bytecode format, the firmware build id
//! and CRCs) to `$OUT_DIR/prelude.bin`, and this file places those bytes,
//! `include_bytes!`d, at the start of the flash plan's prelude region
//! (`prelude.x`). The board runtime checks the blob at boot and runs its
//! images in place. There is no code: nothing here runs.
#![no_std]
#![no_main]

/// Written by `build.rs`: `pub const PRELUDE_LEN: usize = <bytes>;`.
mod len {
    include!(concat!(env!("OUT_DIR"), "/prelude_len.rs"));
}

/// 16-byte aligned, like the images inside the blob.
#[repr(C, align(16))]
pub struct Aligned<T>(T);

/// The blob. `#[no_mangle]` gives it a stable symbol for the linker
/// script's `ENTRY`; `#[used]` and the script's `KEEP` keep it.
#[no_mangle]
#[used]
#[link_section = ".microraku_prelude"]
pub static MICRORAKU_PRELUDE: Aligned<[u8; len::PRELUDE_LEN]> =
    Aligned(*include_bytes!(concat!(env!("OUT_DIR"), "/prelude.bin")));

/// Required by `no_std`; unreachable, since nothing here executes.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
