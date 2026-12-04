//! Virtual time and exact instruction counts from `virt`'s machine timer.
//!
//! The CLINT's `mtime` counts at 10 MHz (QEMU's RISC-V timebase: one count
//! = [`NS_PER_COUNT`] ns of virtual time) and is 64 bits wide, so unlike
//! the AN505's 32-bit timer it never wraps and needs no polling. It is
//! read through the `time`/`timeh` CSRs (Zicntr; QEMU wires them to the
//! CLINT), a few instructions and no interrupt, so nothing runs behind a
//! measurement's back. With `-icount shift=N` QEMU advances virtual time by
//! exactly 2^N ns per guest instruction, so everything here is
//! deterministic run to run.
//!
//! **Exact instruction counts** follow ports/qemu's rule
//! (`ports/qemu/src/cycles.rs`): a measurement of `c` counts covers
//! between `c - 1` and `c + 1` counts of virtual time; if one instruction
//! lasts more than two counts (`2^N > 2 * NS_PER_COUNT`, i.e. `shift >= 8`
//! for 100 ns counts), the error is under half an instruction and rounding
//! gives the exact count whatever the phase. runners.toml's `[qemu.rv32]
//! icount = "shift=8,sleep=off"` is that (ADR 0018 D12).

use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

/// `virt`'s timebase: `mtime` counts per second.
pub const CORE_HZ: u64 = 10_000_000;

/// Virtual nanoseconds per timer count.
pub const NS_PER_COUNT: u64 = 1_000_000_000 / CORE_HZ;

/// Timer counts per microsecond.
pub const COUNTS_PER_US: u64 = CORE_HZ / 1_000_000;

/// The idle collector's pause prediction before any pause (ADR 0015 D5):
/// the M33 lane's 3 instructions of marking per live byte at 256 ns of
/// virtual time each (`-icount shift=8`).
pub const GC_MARK_NS_PER_BYTE: u32 = 770;

/// Iterations of the calibration loop in [`InsnClock::calibrate`]: two
/// instructions each, so its virtual duration is many thousands of counts
/// for any shift and the measured ns per instruction rounds exactly.
const CALIBRATION_ITERATIONS: u32 = 200_000;

/// `mtime` at [`start`], split in two words (32-bit atomics only: the
/// rv32imc lane has no 64-bit or read-modify-write atomics).
static EPOCH_LO: AtomicU32 = AtomicU32::new(0);
static EPOCH_HI: AtomicU32 = AtomicU32::new(0);

/// The raw 64-bit `mtime`: high, low, high again until the high word did
/// not change in between.
pub fn mtime() -> u64 {
    loop {
        let (hi, lo, hi2): (u32, u32, u32);
        // SAFETY: reads the `timeh`/`time` CSRs (always readable in
        // machine mode); no memory access.
        unsafe {
            asm!(
                "csrr {0}, timeh",
                "csrr {1}, time",
                "csrr {2}, timeh",
                out(reg) hi,
                out(reg) lo,
                out(reg) hi2,
                options(nomem, nostack),
            );
        }
        if hi == hi2 {
            return (u64::from(hi) << 32) | u64::from(lo);
        }
    }
}

/// Starts the clock at 0.
pub fn start() {
    let now = mtime();
    EPOCH_LO.store(now as u32, Ordering::Relaxed);
    EPOCH_HI.store((now >> 32) as u32, Ordering::Relaxed);
}

/// Timer counts since [`start`].
pub fn now() -> u64 {
    let epoch = (u64::from(EPOCH_HI.load(Ordering::Relaxed)) << 32)
        | u64::from(EPOCH_LO.load(Ordering::Relaxed));
    mtime().wrapping_sub(epoch)
}

/// Runs `f` and returns its result with the counts it took.
pub fn measure<T>(f: impl FnOnce() -> T) -> (T, u64) {
    let start = now();
    let value = f();
    (value, now().saturating_sub(start))
}

/// Turns counts (and virtual time) into guest instruction counts.
#[derive(Clone, Copy)]
pub struct InsnClock {
    /// Virtual nanoseconds per guest instruction (2^shift under icount).
    ns_per_insn: u64,
}

impl InsnClock {
    /// Measures the virtual time per instruction by timing a loop of known
    /// length. Without `-icount` the result is meaningless (and may be 0).
    pub fn calibrate() -> InsnClock {
        let ((), counts) = measure(|| {
            // SAFETY: a register-only countdown loop (`addi` + `bnez`, two
            // instructions per iteration); it touches no memory and no stack.
            unsafe {
                asm!(
                    "2:",
                    "addi {n}, {n}, -1",
                    "bnez {n}, 2b",
                    n = inout(reg) CALIBRATION_ITERATIONS => _,
                    options(nomem, nostack),
                );
            }
        });
        let insns = 2 * u64::from(CALIBRATION_ITERATIONS);
        // Round to nearest; the few instructions around the loop vanish in it.
        InsnClock {
            ns_per_insn: (counts * NS_PER_COUNT + insns / 2) / insns,
        }
    }

    /// Virtual nanoseconds per instruction (0 if the clock did not run).
    pub fn ns_per_insn(&self) -> u64 {
        self.ns_per_insn
    }

    /// True when [`insns`](Self::insns) is exact (see the module docs).
    pub fn exact(&self) -> bool {
        self.ns_per_insn > 2 * NS_PER_COUNT
    }

    /// Guest instructions in `counts` timer counts, rounded to nearest.
    pub fn insns(&self, counts: u64) -> u64 {
        self.ns_to_insns(counts * NS_PER_COUNT)
    }

    fn ns_to_insns(&self, ns: u64) -> u64 {
        if self.ns_per_insn == 0 {
            return 0;
        }
        (ns + self.ns_per_insn / 2) / self.ns_per_insn
    }
}
