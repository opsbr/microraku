//! `vm-core`: microraku's virtual machine.
//!
//! * [`Value`]: the 32-bit tagged word of ADR 0002 (small Int, heap
//!   reference with U/I flags, image reference, immediate).
//! * [`Vm`]: the heap (the `gc` crate, ADR 0003), loaded bytecode images
//!   (verified, linked, executed in place; their mutable state — global
//!   slots and inline caches — lives in RAM side tables), globals, builtin
//!   classes and natives.
//! * The interpreter ([`interp`]): register machine over heap-allocated
//!   frames (no Rust recursion per Raku call), a step-budgeted
//!   [`Vm::run`] returning [`Status`], exceptions with handler tables,
//!   and call requests so Rust builtins never call Raku code directly.
//!   [`run_loop`] is the `#[inline(always)]` entry a port instantiates in a
//!   RAM-placed function.
//! * Coroutines ([`coro`]): one mechanism for `gather`/`take` (lazy
//!   lists), `start`/`await`/`sleep` (tasks, Promises, timers) and
//!   `whenever`; a cooperative scheduler driven from [`Vm::run`]
//!   (`docs/adr/0008-coroutines-and-scheduler.md`). HAL events reach Raku
//!   through subscriptions the scheduler fills ([`events`], ADR 0009).
//! * The object model ([`class`]): class descriptors, type objects (U
//!   flag), C3 MRO, per-call-site inline caches.
//! * Formatting ([`fmt`], [`numfmt`]): Rakudo-compatible `.Str`, `.gist`,
//!   `.raku` and shortest round-trip Num output, without `core::fmt`.
//!
//! Builds `no_std` + `alloc` for the host, Cortex-M33 and RISC-V.
#![no_std]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod class;
pub mod constw;
mod corelib;
pub mod coro;
mod ddmath;
pub mod events;
mod exc;
pub mod fmath;
pub mod fmt;
pub mod gctrace;
pub mod hash;
pub mod idle;
#[cfg(feature = "incremental")]
pub mod incgc;
pub mod interp;
pub mod mmio;
mod musl;
mod names;
pub mod native;
pub mod numfmt;
pub mod object;
pub mod ops;
pub mod value;
pub mod vm;

pub use bytecode::NameTable;
pub use class::Bt;
pub use gctrace::{
    GcIdle, GcInterval, GcKind, GcPhases, GcTimes, GcTraceView, TraceError, GC_TRACE_MAX,
};
pub use interp::{run_loop, Status};
pub use native::{Args, CallReq, ContFn, Ctl, Native, NativeFn};
pub use value::Value;
pub use vm::{
    BoardIdentity, BootError, LoadError, PauseClock, StackCheck, Stats, Vm, VmConfig, VmResult,
    MIN_ROOT_CAPACITY,
};

#[cfg(test)]
mod tests;
