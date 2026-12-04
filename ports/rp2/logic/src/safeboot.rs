//! Safe boot on the RP2 boards: the port-neutral policy
//! (`port_common::safeboot`, ADR 0018 D3) over watchdog scratch register 0,
//! which survives every reset except power-on and the RUN pin, and the
//! RP2's reset reasons mapped onto [`ResetKind`].
//!
//! - The panic and HardFault handlers record their [`Cause`] and reset the
//!   chip through the watchdog (the firmware, `src/safeboot.rs`). A
//!   watchdog timeout (the firmware feeds it from its main loop) needs no
//!   record: the watchdog's `REASON.TIMER` says so ([`watchdog_fired`]).
//! - The RP2 cannot tell a power-on from a software or debugger reset by
//!   its reset reason, so everything but a watchdog timeout maps to
//!   [`ResetKind::Software`] ([`reset_kind`]), where the record decides: a
//!   power-on or RUN-pin reset clears the scratch register, which then
//!   reads as no record.

pub use port_common::safeboot::{
    likely_stack_overflow, parse, record, stable, Cause, Decision, LastReset, ResetKind,
    CRASH_LIMIT, STABLE_US,
};

/// The RP2's reset reason as a [`ResetKind`]: a watchdog timeout
/// ([`watchdog_fired`]), or a reset the record decides.
pub const fn reset_kind(watchdog_timed_out: bool) -> ResetKind {
    if watchdog_timed_out {
        ResetKind::Watchdog
    } else {
        ResetKind::Software
    }
}

/// Decides this boot from the scratch register and whether the watchdog
/// timed out (the watchdog's `REASON.TIMER` bit).
pub fn decide(scratch: u32, watchdog_timed_out: bool) -> Decision {
    port_common::safeboot::decide(scratch, reset_kind(watchdog_timed_out))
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
        assert_eq!(parse(d.record), (Cause::None, 0));
        // Garbage in the register is a cold boot too, even with a
        // watchdog reason left over from a previous firmware.
        assert!(boot(0xDEAD_BEEF, true).autorun);
        assert_eq!(boot(0xDEAD_BEEF, true).last, LastReset::Clean);
    }

    #[test]
    fn three_quick_crashes_skip_autorun_once() {
        let mut s = boot(0, false).record;
        for n in 1..CRASH_LIMIT {
            // The panic handler records its cause, keeping the count.
            let (_, c) = parse(s);
            let d = boot(record(Cause::Panic, c), false);
            assert!(d.autorun, "crash {n}");
            assert_eq!(d.crashes, n);
            s = d.record;
        }
        let (_, c) = parse(s);
        let d = boot(record(Cause::Fault, c), false);
        assert_eq!(d.last, LastReset::Fault);
        assert_eq!(d.crashes, CRASH_LIMIT);
        assert!(!d.autorun);
        // The count restarts: the next reset autoruns again.
        assert!(boot(d.record, false).autorun);
    }

    #[test]
    fn watchdog_hangs_count_as_crashes() {
        let mut s = boot(0, false).record;
        let mut d = boot(s, true);
        for _ in 1..CRASH_LIMIT {
            assert_eq!(d.last, LastReset::Watchdog);
            assert!(d.autorun);
            s = d.record;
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
        let s = boot(0, false).record;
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
            d = boot(d.record, true);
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
        let d = decide(d.record, watchdog_fired(true, false));
        assert_eq!((d.last, d.crashes), (LastReset::Clean, 0));
        assert!(d.autorun);
        assert!(!watchdog_fired(false, true));
        assert!(!watchdog_fired(false, false));
    }
}
