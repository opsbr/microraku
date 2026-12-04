//! `tether`: the host side of microraku's tethered board link
//! (`docs/adr/0010-tethered-protocol-and-install.md`, user guide
//! `docs/board.md`).
//!
//! Until the compiler fits on the board, the host compiles and the board
//! runs (`docs/design.md`, "Tethered REPL"). This crate is everything the
//! host needs for that, used by `microraku --board PORT` (`port-host`):
//!
//! * [`transport`]: serial devices (raw mode via `stty`), TCP (QEMU's
//!   `-serial tcp`) and Unix sockets; `--board auto`; `--hard-reset`.
//! * [`lines`]: the modem lines DTR and RTS, set only together (ADR 0018
//!   D5).
//! * [`usb`]: USB identities of ttys from sysfs (ESP boards are
//!   `303a:1001`).
//! * [`link`]: the reliable request/reply link (COBS frames with CRC-32,
//!   sequence numbers, retransmission on timeouts and NAKs).
//! * [`client`]: the board commands (handshake with version checks, run a
//!   program or a REPL line with streamed output, install, uninstall,
//!   info, interrupt, reset).
//! * [`front`]: the compiler front end with the board's environment.
//! * [`ceval`]: the compile-time VM of tethered compiles (`constant`
//!   tables computed here, ADR 0016 D8).
//! * [`session`]: the tethered REPL and the CLI actions.
//! * [`sigint`]: Ctrl-C while a program runs.
//! * [`transcript`]: the shared REPL transcripts (`t/repl`) and their
//!   driver for a board's plain console (the standalone REPL, ADR 0012).
//!
//! The wire format itself lives in `port_common::proto`, shared with the
//! board runtime (`ports/common/runtime`).

pub mod ceval;
pub mod client;
pub mod front;
pub mod lines;
pub mod link;
pub mod session;
pub mod sigint;
pub mod transcript;
pub mod transport;
pub mod usb;


pub use client::{Board, Captured, Error, JobEnd, Output, StdOutput};
pub use front::{FrontEnd, ReplStep};
pub use link::{Link, LinkConfig, LinkError, LinkStats};
pub use transport::HostTransport;
