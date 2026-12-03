//! The RAM-placed interpreter loop.
//!
//! docs/design.md, "Interpreter placement": on the RP2350 the dispatch loop
//! runs from SRAM, not through the XIP flash cache, or cache misses
//! dominate. `vm-core` exposes the loop as the generic `#[inline(always)]`
//! [`vm_core::run_loop`]; [`run_slice`] instantiates it with this board's
//! HAL inside a function placed in `.data`, which cortex-m-rt copies to
//! SRAM at reset (the same section embassy-rp uses for its flash
//! routines). Only code *inlined* into it runs from SRAM: every
//! out-of-line function it calls (natives, allocation, slow paths) stays
//! in flash behind a linker long-branch thunk. `tools/run-hw` reports
//! `# ram-code-bytes` and checks every such call against
//! `ports/rp2/ram-func-allow.txt`, as `tools/run-qemu` does on tier 1.

use board_runtime::RtHal;
use vm_core::{Status, Vm};

use crate::board::Rp2Board;

/// Runs up to `budget` interpreter steps of the started code.
#[inline(never)]
#[link_section = ".data.ram_func.vm_run_slice"]
pub fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Rp2Board>, budget: u32) -> Status {
    vm_core::run_loop(vm, hal, budget)
}
