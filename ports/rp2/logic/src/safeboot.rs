//! Safe boot: an installed program that keeps crashing the board must not
//! brick it.
//!
//! A Raku program cannot crash the board on its own: its exceptions end
//! the program, a busy loop is interrupted between slices (Ctrl-C works,
//! and the host can `--uninstall`). What can is a bug below Raku: a panic,
//! a fault, or a hang in Rust code that the watchdog ends. If the installed
//! program triggers one at power-up, every boot would run it again.
//!
//! So the firmware counts **crash resets** in watchdog scratch register 0,
//! which survives every reset except power-on and the RUN pin:
//!
//! ```text
//!  31        16 15       8 7         0
//! +------------+----------+-----------+
//! |   0x4D52   |  cause   |  crashes  |
//! +------------+----------+-----------+
//! ```
//!
//! - The panic and HardFault handlers record their [`Cause`] and reset the
//!   chip through the watchdog. A watchdog timeout (the firmware feeds it
//!   from its main loop; see `src/safeboot.rs`) needs no record: the
//!   watchdog's own reset reason says so.
//! - At boot, [`decide`] adds one to `crashes` after a crash reset and
//!   clears it after any other reset. At [`CRASH_LIMIT`] consecutive
//!   crashes the board boots **without autorun** (the console banner says
//!   so) and the count restarts, so the next reset runs the program again.
//! - A board that has been up for [`STABLE_US`] clears the count
//!   ([`stable`]): only crashes in quick succession add up.
//! - A deliberate reset (the console's `reset`, the host's `RESET`) records
//!   [`Cause::Requested`], which clears the count.
//!
//! Power-cycling also clears the scratch register, but then the program
//! autoruns again; safe boot does not depend on it.

/// Consecutive crash resets after which autorun is skipped once.
pub const CRASH_LIMIT: u8 = 3;

/// Uptime after which the crash count is cleared (microseconds).
pub const STABLE_US: u64 = 30_000_000;

/// Marks a scratch value as ours (anything else: a cold boot).
const MAGIC: u32 = 0x4D52;

/// Why the previous boot ended, as recorded in the scratch register.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Cause {
    /// Nothing recorded: power-on, a debugger or `picotool` reset.
    None,
    /// The panic handler.
    Panic,
    /// The HardFault handler (including a stack overflow).
    Fault,
    /// A deliberate reset (`reset` on the console, `RESET` from the host).
    Requested,
}

impl Cause {
    const fn code(self) -> u32 {
        match self {
            Cause::None => 0,
            Cause::Panic => 1,
            Cause::Fault => 2,
            Cause::Requested => 3,
        }
    }

    const fn from_code(c: u32) -> Cause {
        match c {
            1 => Cause::Panic,
            2 => Cause::Fault,
            3 => Cause::Requested,
            _ => Cause::None,
        }
    }
}

/// The scratch register's value recording `cause` with `crashes`.
pub const fn record(cause: Cause, crashes: u8) -> u32 {
    (MAGIC << 16) | (cause.code() << 8) | crashes as u32
}

/// The cause and crash count in a scratch value; a value that is not ours
/// (a cold boot) reads as no cause and no crashes.
pub const fn parse(scratch: u32) -> (Cause, u8) {
    if scratch >> 16 != MAGIC {
        return (Cause::None, 0);
    }
    (Cause::from_code((scratch >> 8) & 0xFF), scratch as u8)
}

/// What the previous boot's end means for this one.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum LastReset {
    /// Not a crash.
    Clean,
    /// A panic.
    Panic,
    /// A HardFault.
    Fault,
    /// The watchdog was not fed: something hung below Raku (on the RP2040
    /// possibly a stack overflow, [`likely_stack_overflow`]).
    Watchdog,
}

impl LastReset {
    /// A short description for the banner.
    pub const fn as_str(self) -> &'static str {
        match self {
            LastReset::Clean => "",
            LastReset::Panic => "a panic",
            LastReset::Fault => "a fault",
            LastReset::Watchdog => "a hang (watchdog)",
        }
    }
}

/// Whether a [`decide`]d boot follows a likely stack overflow: on the
/// RP2040 an overflow locks the core up and only the watchdog ends it, so
/// it reads as a [`LastReset::Watchdog`] reset, told from a hang by a
/// disturbed stack paint (`crate::stackpaint`). Counted as a crash exactly
/// as the hang it otherwise is (the decision is unchanged); a cold boot's
/// SRAM never holds the paint, so only a watchdog reset asks.
pub const fn likely_stack_overflow(d: &Decision, paint_disturbed: bool) -> bool {
    matches!(d.last, LastReset::Watchdog) && paint_disturbed
}

/// The boot decision.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Decision {
    /// Run the installed program (false: safe boot).
    pub autorun: bool,
    /// How the previous boot ended.
    pub last: LastReset,
    /// Consecutive crash resets so far (including the last one).
    pub crashes: u8,
    /// The value to write to the scratch register now.
    pub scratch: u32,
}

/// Decides this boot from the scratch register and whether the watchdog
/// timed out (the watchdog's `REASON.TIMER` bit).
pub fn decide(scratch: u32, watchdog_timed_out: bool) -> Decision {
    let (cause, count) = parse(scratch);
    let last = match cause {
        Cause::Panic => LastReset::Panic,
        Cause::Fault => LastReset::Fault,
        Cause::Requested => LastReset::Clean,
        Cause::None if watchdog_timed_out && scratch >> 16 == MAGIC => LastReset::Watchdog,
        Cause::None => LastReset::Clean,
    };
    let crashes = match last {
        LastReset::Clean => 0,
        _ => count.saturating_add(1),
    };
    let autorun = crashes < CRASH_LIMIT;
    // Safe boot restarts the count: the next reset runs the program again.
    let kept = if autorun { crashes } else { 0 };
    Decision {
        autorun,
        last,
        crashes,
        scratch: record(Cause::None, kept),
    }
}

/// Whether the previous boot ended in a watchdog timeout: the watchdog's
/// `REASON.TIMER`, and a reset that went through the PSM (`psm_reset`).
///
/// On the RP2040 a core-only reset (`AIRCR.SYSRESETREQ`: probe-rs, the
/// `SCB::sys_reset` fallback) clears neither `REASON` nor the scratch
/// registers (datasheet §2.4, §2.13.1), so after one watchdog reset every
/// later core-only reset would count as another crash; the firmware tells
/// them apart by a peripheral it uses that is still held in reset after a
/// PSM reset (`src/chip/rp2040.rs`, UNVERIFIED on silicon). The RP2350
/// passes `true`.
pub const fn watchdog_fired(reason_timer: bool, psm_reset: bool) -> bool {
    reason_timer && psm_reset
}

/// The scratch value once the board has been up for [`STABLE_US`]:
/// crashes no longer count as consecutive.
pub const fn stable() -> u32 {
    record(Cause::None, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates a boot: returns the decision and the new scratch value.
    fn boot(scratch: u32, wd: bool) -> Decision {
        decide(scratch, wd)
    }

    #[test]
    fn cold_boot_autoruns() {
        let d = boot(0, false);
        assert_eq!(d.last, LastReset::Clean);
        assert!(d.autorun);
        assert_eq!(parse(d.scratch), (Cause::None, 0));
        // Garbage in the register is a cold boot too, even with a
        // watchdog reason left over from a previous firmware.
        assert!(boot(0xDEAD_BEEF, true).autorun);
        assert_eq!(boot(0xDEAD_BEEF, true).last, LastReset::Clean);
    }

    #[test]
    fn three_quick_crashes_skip_autorun_once() {
        let mut s = boot(0, false).scratch;
        for n in 1..CRASH_LIMIT {
            // The panic handler records its cause, keeping the count.
            let (_, c) = parse(s);
            let d = boot(record(Cause::Panic, c), false);
            assert!(d.autorun, "crash {n}");
            assert_eq!(d.crashes, n);
            s = d.scratch;
        }
        let (_, c) = parse(s);
        let d = boot(record(Cause::Fault, c), false);
        assert_eq!(d.last, LastReset::Fault);
        assert_eq!(d.crashes, CRASH_LIMIT);
        assert!(!d.autorun);
        // The count restarts: the next reset autoruns again.
        assert!(boot(d.scratch, false).autorun);
    }

    #[test]
    fn watchdog_hangs_count_as_crashes() {
        let mut s = boot(0, false).scratch;
        let mut d = boot(s, true);
        for _ in 1..CRASH_LIMIT {
            assert_eq!(d.last, LastReset::Watchdog);
            assert!(d.autorun);
            s = d.scratch;
            d = boot(s, true);
        }
        assert!(!d.autorun);
    }

    #[test]
    fn a_stable_period_or_a_requested_reset_clears_the_count() {
        let d = boot(record(Cause::Panic, 1), false);
        assert_eq!(d.crashes, 2);
        // Up for a while: the next crash is the first again.
        let d = boot(record(Cause::Panic, parse(stable()).1), false);
        assert_eq!(d.crashes, 1);
        let d = boot(record(Cause::Requested, 2), false);
        assert_eq!(d.crashes, 0);
        assert!(d.autorun);
        // A debugger reset (nothing recorded, no watchdog) is not a crash.
        assert_eq!(boot(record(Cause::None, 2), false).crashes, 0);
    }

    #[test]
    fn a_disturbed_paint_turns_a_hang_into_a_likely_overflow() {
        let s = boot(0, false).scratch;
        let hang = boot(s, true);
        assert_eq!(hang.last, LastReset::Watchdog);
        assert!(likely_stack_overflow(&hang, true));
        assert!(!likely_stack_overflow(&hang, false));
        // Counted as the hang it is: one crash, autorun still on.
        assert_eq!((hang.crashes, hang.autorun), (1, true));
        // Only a watchdog reset asks: a cold boot, a panic, a fault or a
        // requested reset keeps its reading whatever SRAM holds.
        for d in [
            boot(0, false),
            boot(record(Cause::Panic, 0), false),
            boot(record(Cause::Fault, 0), true),
            boot(record(Cause::Requested, 0), true),
        ] {
            assert!(!likely_stack_overflow(&d, true), "{d:?}");
        }
        // Repeated overflows reach safe boot like repeated hangs.
        let mut d = boot(s, true);
        for _ in 1..CRASH_LIMIT {
            d = boot(d.scratch, true);
        }
        assert!(likely_stack_overflow(&d, true));
        assert!(!d.autorun);
    }

    #[test]
    fn record_round_trips() {
        for cause in [Cause::None, Cause::Panic, Cause::Fault, Cause::Requested] {
            for n in [0u8, 1, 200, 255] {
                assert_eq!(parse(record(cause, n)), (cause, n));
            }
        }
        assert_eq!(boot(record(Cause::Panic, 255), false).crashes, 255);
    }

    #[test]
    fn a_core_only_reset_after_a_watchdog_reset_is_not_a_crash() {
        // A watchdog reset: REASON.TIMER, through the PSM.
        let d = decide(stable(), watchdog_fired(true, true));
        assert_eq!((d.last, d.crashes), (LastReset::Watchdog, 1));
        // Then a probe-rs reset on the RP2040: REASON.TIMER is still set
        // and scratch 0 still has the magic, but only the core was reset.
        let d = decide(d.scratch, watchdog_fired(true, false));
        assert_eq!((d.last, d.crashes), (LastReset::Clean, 0));
        assert!(d.autorun);
        assert!(!watchdog_fired(false, true));
        assert!(!watchdog_fired(false, false));
    }
}
