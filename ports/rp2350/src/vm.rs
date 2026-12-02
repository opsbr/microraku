//! VM integration point (placeholder until `vm-core` is usable).
//!
//! docs/design.md, "Interpreter placement": on the RP2350 the dispatch loop
//! must run from SRAM, not through the XIP flash cache, or cache misses
//! dominate. `vm-core` exposes the loop as a generic function, and the port
//! instantiates it inside its own RAM-placed function, so the core crates
//! never carry target-specific attributes. [`run_slice`] is that function.
//!
//! Only code *inlined* into [`run_slice`] lands in SRAM. `#[inline]` is a hint
//! that `opt-level = "z"` + LTO often declines for a large loop, which would
//! leave the hot loop in flash while the `ram-func` smoke case (it checks
//! only this wrapper's address) still passes. Hence two rules:
//! - `vm-core`'s dispatch entry point and its per-opcode helpers (decode, GC
//!   barrier, call-request handling) are `#[inline(always)]`. That attribute
//!   is target-neutral, so it is allowed in the core crates.
//! - The runner checks the link: `tools/run-hw` / `tools/run-qemu` print
//!   `# ram-code-bytes` and `# ram-func-flash-calls: N` (each linker thunk
//!   from SRAM code to a flash function, named by `# ram-func-flash-call:`).
//!   A `budgets.toml` ratchet should hold N at a small allow-list (slow
//!   paths such as allocation and error reporting may stay in flash).
//!
//! To integrate:
//! 1. Uncomment the core-crate path dependencies in `Cargo.toml`.
//! 2. Implement the `hal` traits over Embassy in a `board` module; the HAL is
//!    synchronous, so Embassy tasks feed the VM's event ring and the VM polls.
//! 3. Replace the body of [`run_slice`] with the `vm-core` dispatch call
//!    (inlined here, so its code lands in RAM), and drive it from the console
//!    task in `main.rs`: compiled bytecode arrives over USB CDC (tethered
//!    REPL) or is read in place from `layout::PROGRAM_SLOTS`.
//! 4. Watch `# ram-code-bytes` and `# ram-func-flash-calls` in the runner's
//!    size report: everything inlined into `run_slice` is copied from flash
//!    to SRAM at boot and costs SRAM (counted in `ram-static-bytes`) as well
//!    as flash; every flash call left in it is a cache miss on the hot path.

use core::hint::black_box;

// Bounds of the `.data` copy in RAM, from cortex-m-rt's linker script.
extern "C" {
    static __sdata: u32;
    static __edata: u32;
}

/// Runs up to `budget` interpreter steps and returns how many ran.
///
/// `.data.ram_func` is the section embassy-rp uses for its own flash
/// routines: cortex-m-rt copies `.data` to SRAM at reset, and the linker adds
/// a long-branch veneer for calls from flash.
#[inline(never)]
#[link_section = ".data.ram_func.vm_run_slice"]
pub fn run_slice(budget: u32) -> u32 {
    let mut steps = 0;
    while steps < black_box(budget) {
        steps += 1;
    }
    steps
}

/// True when [`run_slice`] lives in SRAM and runs correctly from there.
pub fn ram_func_ok() -> bool {
    // Linker symbols: only their addresses are meaningful.
    let start = core::ptr::addr_of!(__sdata) as usize;
    let end = core::ptr::addr_of!(__edata) as usize;
    // Clear the Thumb bit to get the code address.
    let addr = (run_slice as usize) & !1;
    (start..end).contains(&addr) && run_slice(1000) == 1000
}
