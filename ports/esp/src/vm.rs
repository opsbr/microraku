//! The RAM-placed interpreter loop.
//!
//! docs/design.md, "Interpreter placement": the dispatch loop runs from
//! SRAM, not through the flash cache. `vm-core` exposes the loop as the
//! generic `#[inline(always)]` [`vm_core::run_loop`]; [`run_slice`]
//! instantiates it with this board's HAL inside a function (never
//! inlined) esp-hal's `#[ram]` places in `.rwtext` (instruction RAM, copied there by the
//! bootloader; on the C3 the data-bus view of that SRAM is not executable,
//! so RAM code must go through `.rwtext`, never `.data`: ADR 0018 D3). Only
//! code inlined into it runs from SRAM: every out-of-line function it
//! calls stays in flash. `tools/check-esp-elf` lists those calls and checks
//! them against `ports/esp/ram-func-allow-rv32.txt` (ADR 0018 D12), as
//! `tools/run-qemu` does on tier 1.

use board_runtime::RtHal;
use vm_core::{Status, Vm};

use crate::board::EspBoard;

/// Runs up to `budget` interpreter steps of the started code.
#[esp_hal::ram]
pub fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, EspBoard>, budget: u32) -> Status {
    vm_core::run_loop(vm, hal, budget)
}
