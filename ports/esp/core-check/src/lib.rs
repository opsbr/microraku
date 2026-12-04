//! No code: `cargo check -p esp-core-check` in `ports/esp` checks the 8
//! core crates, `port-common` and `board-runtime` as its dependencies
//! (see `Cargo.toml`; ADR 0018 D1's Xtensa line).
#![no_std]

use board_runtime as _;
use builtins as _;
use bytecode as _;
use compiler as _;
use gc as _;
use hal as _;
use parser as _;
use port_common as _;
use prelude as _;
use vm_core as _;
