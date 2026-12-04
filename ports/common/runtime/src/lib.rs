//! The shared board runtime of microraku: everything a board does that is
//! not about its chip. Both firmware ports (QEMU `mps2-an505`, the Pico 2)
//! plug in a transport, a flash and a HAL ([`Platform`]); the runtime owns
//! the VM's life cycle and is tested end to end on the host (feature
//! `sim`, driven by the real host client in `crates/tether`).
//!
//! * **Boot** ([`Runtime::new`]): the GC heap over a static region, the
//!   builtins, the prelude located and verified in place in flash
//!   (`port_common::prelude`), the program store opened
//!   (`port_common::store`), and the installed program started when there
//!   is one. A missing or mismatched prelude is reported on the console and
//!   to the host; the VM then never starts.
//! * **Main loop** ([`Runtime::step`] / [`Runtime::run`]): serve the host,
//!   run one budgeted slice of the current job ([`Config::slice`]
//!   interpreter steps in the port's RAM-placed loop), and sleep through
//!   [`Platform::wait`] when every task waits for a timer or an event
//!   (waking on transport input too, so Ctrl-C always works).
//! * **Console** ([`console`]): plain text when no host tool is attached
//!   (a banner, program output and the standalone REPL: the parser and
//!   compiler run on the board, ADR 0012), framed tether protocol once a
//!   host tool sends a frame (`port_common::proto`,
//!   `docs/adr/0010-tethered-protocol-and-install.md`).
//! * **Console drop policy** ([`txdrain`], ADR 0018 D5): a TX ring that
//!   discards and counts output when a transport that cannot sense the
//!   host finds nobody reading, so the VM never waits on it.
//! * **REPL** (`runtime::repl`): line editing, commands, multi-line input,
//!   compile in the session VM's environment with `BEGIN`/`constant`
//!   evaluated on the board, out of memory and stack as errors
//!   ([`heap`], [`compile_abort`]).

//! * **Jobs**: a program in a fresh VM (`EXEC`), a REPL line in the
//!   session's VM (its globals persist), the installed program from flash
//!   (XIP). Uncaught exceptions are printed with a backtrace, `END`
//!   phasers run, the exit status follows `microraku`'s rules, and the
//!   board returns to its console: it never hangs or resets silently.
//!   Ctrl-C / `INTERRUPT` stops a job at the next slice.
//! * **Install** (`LOAD_BEGIN` with the install target): the image goes to
//!   the spare slot, is verified, and becomes current by a header flip;
//!   power loss at any point leaves the old program.
//!
//! Rules kept here: ISRs never reach this crate; Rust never calls Raku
//! except through the VM's run loop; every image passes the bytecode
//! verifier (`Vm::load_image`, the store's commit and boot checks)
//! wherever it came from; images in flash run in place.
#![cfg_attr(not(feature = "std"), no_std)]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod console;
pub mod heap;
mod platform;
mod rthal;
mod runtime;
mod session;
pub mod stackfloor;
#[cfg(feature = "sim")]
pub mod sim;
pub mod txdrain;

pub use platform::{BoardInfo, Platform, RustHeap, Transport};
pub use rthal::RtHal;
pub use heap::GuardedHeap;
#[cfg(feature = "standalone-repl")]
pub use runtime::compile_abort;
pub use runtime::{Config, Parts, PartsMut, Runtime, Step, EXIT_INTERRUPTED, IMAGE_VERSION};
pub use session::{GcRegion, ReplState, Session, ROOT_CAPACITY};
