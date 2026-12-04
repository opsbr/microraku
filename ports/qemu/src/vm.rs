//! The VM on the M33: one fresh VM per program, and the RAM-placed
//! dispatch loop.
//!
//! **Interpreter placement** (docs/design.md): `vm-core` exposes its
//! dispatch loop as the generic `#[inline(always)]` [`vm_core::run_loop`],
//! and [`run_slice`] instantiates it with this port's HAL inside a function
//! placed in `.data`, which cortex-m-rt copies to SRAM at reset. Tier 1
//! mirrors the Pico 2 port so code size, call thunks and stack use measured
//! here match the board. Only code *inlined* into `run_slice` runs from
//! SRAM; every out-of-line function it calls (natives, allocation, slow
//! paths) stays in flash and is reached through a linker long-branch thunk.
//! `tools/run-qemu` counts those thunks (`# ram-func-flash-calls`) and
//! checks the targets against `ports/qemu/ram-func-allow.txt`.
//!
//! **Sessions**: [`Session::open`] builds a VM over the static GC region
//! (`crate::heap`) with every builtin installed; dropping it returns the
//! region, so programs never see each other's state.

use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};

use vm_core::{PauseClock, Status, Vm, VmConfig};

use crate::cycles::{self, COUNTS_PER_US};
use crate::hal::QemuHal;
use crate::heap;

// Bounds of the `.data` copy in RAM, from cortex-m-rt's linker script.
extern "C" {
    static __sdata: u32;
    static __edata: u32;
}

/// Interpreter steps per [`run_slice`] call. Between slices the port
/// forwards the VM's standard error; nothing else needs the CPU here.
pub const SLICE: u32 = 100_000;

/// Root-stack capacity, as on a board (`board_runtime::ROOT_CAPACITY`,
/// ADR 0014 D3): a full root stack throws.
pub const ROOT_CAPACITY: usize = 256;

/// Runs up to `budget` interpreter steps of the started code.
///
/// Placed in `.data` so cortex-m-rt copies it (and the dispatch loop inlined
/// into it) to SRAM at reset; the linker adds a long-branch thunk for calls
/// from flash and from it to flash.
#[inline(never)]
#[link_section = ".data.ram_func.vm_run_slice"]
pub fn run_slice(vm: &mut Vm, hal: &mut QemuHal<'_>, budget: u32) -> Status {
    vm_core::run_loop(vm, hal, budget)
}

/// True when [`run_slice`] lives in SRAM (inside the `.data` copy).
pub fn ram_func_ok() -> bool {
    // Linker symbols: only their addresses are meaningful.
    let start = core::ptr::addr_of!(__sdata) as usize;
    let end = core::ptr::addr_of!(__edata) as usize;
    // Clear the Thumb bit to get the code address.
    let addr = (run_slice as usize) & !1;
    (start..end).contains(&addr)
}

/// A VM owning the static GC region; dropping it gives the region back.
pub struct Session {
    vm: ManuallyDrop<Vm>,
}

impl Session {
    /// A fresh VM with every builtin installed, or `None` while another
    /// session holds the GC region.
    pub fn open() -> Option<Session> {
        let heap = heap::take_gc_heap()?;
        let mut vm = Vm::with_heap(
            heap,
            VmConfig {
                // Ignored by `with_heap`: the region's size is the heap's.
                heap_bytes: heap::GC_HEAP_SIZE,
                gc_stress: false,
                root_capacity: ROOT_CAPACITY,
                // The builtins' names read in place from flash.
                builtin_names: Some(builtins::NAMES),
            },
        );
        // GC pauses timed in timer counts (50 ns): the suite turns
        // `Stats::max_pause_ticks` into exact instruction counts
        // (`InsnClock::insns`), which a microsecond reading would round to
        // 7.8-instruction steps that move with the clock's phase.
        // `Stats::max_pause_us` stays in microseconds.
        vm.pause_clock = Some(PauseClock {
            now: cycles::now,
            ticks_per_us: COUNTS_PER_US as u32,
        });
        vm.board = &crate::board::IDENTITY;
        // The idle collector's pause prediction before any pause (ADR 0015
        // D5): about 3 instructions of marking per live byte (react-blink,
        // ADR 0015 step 1) at 128 ns of virtual time each.
        vm.gc_mark_ns_per_byte = 380;
        builtins::install(&mut vm);
        Some(Session {
            vm: ManuallyDrop::new(vm),
        })
    }
}

impl Deref for Session {
    type Target = Vm;
    fn deref(&self) -> &Vm {
        &self.vm
    }
}

impl DerefMut for Session {
    fn deref_mut(&mut self) -> &mut Vm {
        &mut self.vm
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: `self.vm` is dropped exactly once, here, and never used
        // again (the session itself is being dropped).
        unsafe { ManuallyDrop::drop(&mut self.vm) };
        // SAFETY: the VM, and with it the `gc::Heap` that borrowed the GC
        // region, was dropped on the line above.
        unsafe { heap::release_gc_heap() };
    }
}
