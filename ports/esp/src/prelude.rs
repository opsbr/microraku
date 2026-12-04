//! The prelude blob, baked into the firmware ELF by `build.rs` (compiled
//! with the host `microraku --compile-prelude --blob`). It lives in the
//! app's flash (`.rodata`, read through the app's own cache mapping) and
//! `crate::flash::EspFlash::mapped` hands it out for the flash plan's
//! prelude region: an ESP app image holds only the app partition, so this
//! keeps firmware and prelude one ELF, flashed together and therefore
//! always from one build (ADR 0018 step 5's status note). The board
//! runtime checks it (format, CRCs, bytecode version, build id), passes
//! every image through the verifier and runs it in place.

/// 16-byte alignment: every image in the blob starts 16-byte aligned
/// relative to the blob and runs in place.
#[repr(C, align(16))]
pub struct Aligned<const N: usize>(pub [u8; N]);

include!(concat!(env!("OUT_DIR"), "/prelude.rs"));

/// The blob's bytes.
pub fn blob() -> &'static [u8] {
    &PRELUDE.0
}
