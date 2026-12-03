//! `bytecode`: microraku's instruction set and image format, the contract
//! between the compiler and the VM.
//!
//! * [`op`]: the register-based ISA (fixed 32-bit words, `op:8` plus
//!   operands, an optional extension word), its operand [`op::Format`]s and
//!   encoders/decoders.
//! * [`image`]: the read-only, position-independent image layout
//!   (header with magic, version, flags and CRC-32; data area with strings,
//!   numbers and code objects; constant table; globals table),
//!   [`Image::from_bytes`] (verify and view in place, no copying) and
//!   [`ImageBuilder`] (used by the compiler).
//! * [`verify`]: the load-time verifier every image passes before it runs.
//! * [`meta`]: the metadata globals `?abi` and `?mmio` (ADR 0014 D7).
//! * [`names`]: sorted global-name tables read in place (the builtins' and
//!   the prelude's names on a board, ADR 0014).
//! * [`disasm`]: a text disassembler.
//!
//! The format is documented in `docs/adr/0007-bytecode-and-image-format.md`.
#![no_std]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod disasm;
pub mod image;
pub mod meta;
pub mod names;
pub mod op;
pub mod verify;

pub use image::{
    CodeDesc, CodeView, ExcEntry, GlobalEntry, Image, ImageBuilder, ImageView, StrView,
};
pub use names::NameTable;
pub use op::{Format, Op};
pub use verify::VerifyError;

#[cfg(test)]
mod tests;
