//! Virtual time and exact instruction counts from a polled 32-bit timer.
//!
//! QEMU has no DWT cycle counter. The SSE-200 in the AN505 has two CMSDK APB
//! timers clocked by the 20 MHz main clock; this module runs TIMER0 as a
//! free-running 32-bit down-counter (one count = [`NS_PER_COUNT`] ns of
//! virtual time, a wrap every 2^32 counts, about 214 s of virtual time or
//! 1.6e9 guest instructions at `shift=7`). With `-icount shift=N` QEMU
//! advances virtual time by exactly 2^N ns per guest instruction, so
//! everything here is deterministic run to run.
//!
//! **No interrupts.** The timer's interrupt stays disabled and wraps are
//! found by polling: every [`now`] compares the counter with the previous
//! reading, and a larger value means it wrapped once in between. Callers
//! must therefore read the clock at least once per wrap period; the suite
//! does so between interpreter slices (`suite::run_to_end`), which are
//! orders of magnitude shorter, and a sleep never lasts longer than half a
//! wrap (`crate::alarm::MAX_COUNTS`). The board's alarm interrupt
//! (`crate::board`) reads the clock too, so [`now`] runs in a critical
//! section: an interrupt between reading the counter and storing it would
//! otherwise make the older reading look like a wrap. The earlier SysTick clock (24 bits, a wrap
//! every 6.5M instructions) needed an exception handler, and the handler's
//! own instructions landed inside measured regions whenever a wrap did,
//! which depended on everything that had run before: `vm-boot` measured
//! 3,506,217 or 3,506,227 instructions depending on the suite. Polling adds
//! no instructions behind a measurement's back.
//!
//! **Exact instruction counts.** A measurement of `c` counts covers between
//! `c - 1` and `c + 1` counts of virtual time, depending on where the start
//! fell between two ticks (which depends on everything that ran before). If
//! one instruction lasts more than two counts (`2^N > 2 * NS_PER_COUNT`,
//! i.e. `shift >= 7`), that error is under half an instruction, and rounding
//! gives the exact instruction count of the measured code whatever the
//! phase: the `# icount` ratchets (`budgets.toml [qemu]`) do not move when a
//! program is added before another. [`InsnClock::calibrate`] measures 2^N at
//! boot and says whether counts are exact. With `shift=0` (1 ns per
//! instruction) counts are only good to about ±100 instructions.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

/// The AN505 main clock in QEMU (`mps2-tz`: SYSCLK = 20 MHz); the CMSDK
/// timers count on it.
pub const CORE_HZ: u64 = 20_000_000;

/// Virtual nanoseconds per timer count.
pub const NS_PER_COUNT: u64 = 1_000_000_000 / CORE_HZ;

/// Timer counts per microsecond.
pub const COUNTS_PER_US: u64 = CORE_HZ / 1_000_000;

/// The idle collector's pause prediction before any pause (ADR 0015 D5):
/// about 3 instructions of marking per live byte (react-blink, ADR 0015
/// step 1) at 128 ns of virtual time each (`-icount shift=7`).
pub const GC_MARK_NS_PER_BYTE: u32 = 380;

/// CMSDK APB TIMER0 of the SSE-200, Secure alias (the core runs Secure;
/// `memory.x`). Registers: CTRL, VALUE, RELOAD, INTSTATUS/INTCLEAR.
const TIMER0: usize = 0x5000_0000;
const CTRL: usize = TIMER0;
const VALUE: usize = TIMER0 + 0x04;
const RELOAD: usize = TIMER0 + 0x08;
/// CTRL bit 0: count. Bit 3 (interrupt enable) stays clear.
const CTRL_ENABLE: u32 = 1;

/// Iterations of the calibration loop in [`InsnClock::calibrate`]: two
/// instructions each, so its virtual duration is many thousands of counts
/// for any shift and the measured ns per instruction rounds exactly.
const CALIBRATION_ITERATIONS: u32 = 200_000;

/// Counter value at the previous [`now`].
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
/// Wraps seen so far.
static WRAPS: AtomicU32 = AtomicU32::new(0);

fn read(reg: usize) -> u32 {
    // SAFETY: `reg` is one of TIMER0's word-aligned registers, which are
    // always mapped on the AN505; reading them has no side effects.
    unsafe { read_volatile(reg as *const u32) }
}

fn write(reg: usize, value: u32) {
    // SAFETY: as in `read`; TIMER0 belongs to this module alone, and its
    // registers only control the timer.
    unsafe { write_volatile(reg as *mut u32, value) }
}

/// Starts TIMER0 as a free-running counter on the main clock, without
/// interrupts.
pub fn start() {
    write(CTRL, 0);
    write(RELOAD, u32::MAX);
    write(VALUE, u32::MAX);
    LAST.store(u32::MAX, Ordering::Relaxed);
    WRAPS.store(0, Ordering::Relaxed);
    write(CTRL, CTRL_ENABLE);
}

/// Timer counts since [`start`]. Monotonic as long as it is called at least
/// once per wrap period (see the module docs).
pub fn now() -> u64 {
    // Single core: inside the critical section nothing else touches these
    // statics, so plain loads and stores (no read-modify-write atomics) are
    // race-free, also against the alarm interrupt that reads the clock.
    critical_section::with(|_| {
        let current = read(VALUE);
        let mut wraps = WRAPS.load(Ordering::Relaxed);
        // A down-counter: a value above the last one means it passed zero.
        if current > LAST.load(Ordering::Relaxed) {
            wraps = wraps.wrapping_add(1);
            WRAPS.store(wraps, Ordering::Relaxed);
        }
        LAST.store(current, Ordering::Relaxed);
        (u64::from(wraps) << 32) + u64::from(u32::MAX - current)
    })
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
            // SAFETY: a register-only countdown loop (`subs` + `bne`, two
            // instructions per iteration); it touches no memory and no stack.
            unsafe {
                core::arch::asm!(
                    "2:",
                    "subs {n}, #1",
                    "bne 2b",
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
