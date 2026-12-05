//! Safe boot (ADR 0014; port-neutral since ADR 0018 D3): an installed
//! program that keeps crashing the board must not brick it.
//!
//! A Raku program cannot crash the board on its own: its exceptions end
//! the program, a busy loop is interrupted between slices (Ctrl-C works,
//! and the host can `--uninstall`). What can is a bug below Raku: a panic,
//! a fault, a stack overflow, or a hang in Rust code that the watchdog
//! ends. If the installed program triggers one at power-up, every boot
//! would run it again.
//!
//! So a port keeps a **crash record**, one word in memory that survives
//! the resets a crash causes (the RP2's watchdog scratch register 0, a
//! word of `.uninit` RAM under QEMU, RTC/LP RAM with a checksum on the
//! ESP32s):
//!
//! ```text
//!  31        16 15       8 7         0
//! +------------+----------+-----------+
//! |   0x4D52   |  cause   |  crashes  |
//! +------------+----------+-----------+
//! ```
//!
//! - The panic and fault handlers record their [`Cause`] and reset the
//!   chip. A watchdog timeout needs no record: the chip's reset reason
//!   says so.
//! - At boot the port maps its chip's reset reason onto a [`ResetKind`],
//!   and [`decide`] adds one to `crashes` after a crash reset and clears
//!   it after any other reset. At [`CRASH_LIMIT`] consecutive crashes the
//!   board boots **without autorun** (the console banner says so) and the
//!   count restarts, so the next reset runs the program again.
//! - A board that has been up for [`STABLE_US`] clears the count
//!   ([`stable`]): only crashes in quick succession add up.
//! - A deliberate reset (the console's `reset`, the host's `RESET`)
//!   records [`Cause::Requested`], which clears the count.
//!
//! Power-cycling also clears the record, but then the program autoruns
//! again; safe boot does not depend on it.

/// Consecutive crash resets after which autorun is skipped once.
pub const CRASH_LIMIT: u8 = 3;

/// Uptime after which the crash count is cleared (microseconds).
pub const STABLE_US: u64 = 30_000_000;

/// The watchdog period both firmware ports start (microseconds; ADR 0014,
/// ADR 0018 D10): generous next to the longest thing the main loop does
/// without feeding it (a slice, a collection, a flash sector erase). The
/// RP2040's `LOAD` is twice this (erratum RP2040-E1), its period this.
/// `xtask board`'s `watchdog_ms`, which tools/run-hw's deliberate hang
/// ([`crate::proto::test::HANG`]) is timed against.
pub const WATCHDOG_US: u32 = 8_000_000;

/// Marks a record as ours (anything else: a cold boot).
const MAGIC: u32 = 0x4D52;

/// Why the previous boot ended, as recorded in the crash record.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum Cause {
    /// Nothing recorded: power-on, a debugger or host reset.
    None,
    /// The panic handler.
    Panic,
    /// The fault handler (on the RP2350 including a stack overflow, which
    /// `MSPLIM` turns into a fault).
    Fault,
    /// A deliberate reset (`reset` on the console, `RESET` from the host).
    Requested,
    /// A stack overflow caught by a backstop that can tell (the ESP32s'
    /// debug triggers and monitors, ADR 0018 D9).
    Overflow,
}

impl Cause {
    const fn code(self) -> u32 {
        match self {
            Cause::None => 0,
            Cause::Panic => 1,
            Cause::Fault => 2,
            Cause::Requested => 3,
            Cause::Overflow => 4,
        }
    }

    const fn from_code(c: u32) -> Cause {
        match c {
            1 => Cause::Panic,
            2 => Cause::Fault,
            3 => Cause::Requested,
            4 => Cause::Overflow,
            _ => Cause::None,
        }
    }
}

/// The crash record recording `cause` with `crashes`.
pub const fn record(cause: Cause, crashes: u8) -> u32 {
    (MAGIC << 16) | (cause.code() << 8) | crashes as u32
}

/// The cause and crash count in a record; a value that is not ours (a
/// cold boot) reads as no cause and no crashes.
pub const fn parse(record: u32) -> (Cause, u8) {
    if !is_ours(record) {
        return (Cause::None, 0);
    }
    (Cause::from_code((record >> 8) & 0xFF), record as u8)
}

const fn is_ours(record: u32) -> bool {
    record >> 16 == MAGIC
}

/// Why the chip reset, port-neutral (ADR 0018 D3): each port maps its
/// chip's reset reasons onto these (D10's table for the ESP32s;
/// `rp2_logic::safeboot::reset_kind` for the RP2).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum ResetKind {
    /// Power was applied: the record is meaningless, never a crash.
    PowerOn,
    /// The firmware reset the chip (our reset, or a panic or fault path,
    /// which writes the record first), or a reset the chip cannot tell
    /// from one: the record decides.
    Software,
    /// The host reset the chip (a debugger, espflash's line reset,
    /// `--hard-reset`): not a crash.
    Host,
    /// A watchdog was not fed: a crash (a hang below Raku) when the record
    /// is ours, whatever cause it holds but [`Cause::Requested`].
    Watchdog,
    /// The supply dipped: not a crash, but the banner says so.
    BrownOut,
    /// Anything else: not a crash.
    Other,
}

/// What the previous boot's end means for this one.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum LastReset {
    /// Not a crash.
    Clean,
    /// A panic.
    Panic,
    /// A fault.
    Fault,
    /// A stack overflow a backstop caught ([`Cause::Overflow`]).
    Overflow,
    /// The watchdog was not fed: something hung below Raku (on the RP2040
    /// possibly a stack overflow, [`likely_stack_overflow`]).
    Watchdog,
    /// A brown-out reset: not a crash.
    BrownOut,
}

impl LastReset {
    /// A short description for the banner.
    pub const fn as_str(self) -> &'static str {
        match self {
            LastReset::Clean => "",
            LastReset::Panic => "a panic",
            LastReset::Fault => "a fault",
            LastReset::Overflow => "a stack overflow",
            LastReset::Watchdog => "a hang (watchdog)",
            LastReset::BrownOut => "a brown-out",
        }
    }

    /// Whether it counts towards [`CRASH_LIMIT`].
    pub const fn is_crash(self) -> bool {
        !matches!(self, LastReset::Clean | LastReset::BrownOut)
    }
}

/// Whether a [`decide`]d boot follows a likely stack overflow: on the
/// RP2040 an overflow locks the core up and only the watchdog ends it, so
/// it reads as a [`LastReset::Watchdog`] reset, told from a hang by a
/// disturbed stack paint (`rp2_logic::stackpaint`). Counted as a crash
/// exactly as the hang it otherwise is (the decision is unchanged); a cold
/// boot's SRAM never holds the paint, so only a watchdog reset asks.
pub const fn likely_stack_overflow(d: &Decision, paint_disturbed: bool) -> bool {
    matches!(d.last, LastReset::Watchdog) && paint_disturbed
}

/// The boot decision.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct Decision {
    /// Run the installed program (false: safe boot).
    pub autorun: bool,
    /// How the previous boot ended.
    pub last: LastReset,
    /// Consecutive crash resets so far (including the last one).
    pub crashes: u8,
    /// The value to write to the crash record now.
    pub record: u32,
}

/// Decides this boot from the crash record `word` and why the chip reset.
pub fn decide(word: u32, kind: ResetKind) -> Decision {
    let (cause, count) = parse(word);
    let recorded = match cause {
        Cause::Panic => Some(LastReset::Panic),
        Cause::Fault => Some(LastReset::Fault),
        Cause::Overflow => Some(LastReset::Overflow),
        Cause::None | Cause::Requested => None,
    };
    let last = match (kind, recorded) {
        (ResetKind::Software | ResetKind::Watchdog, Some(l)) => l,
        (ResetKind::Watchdog, None) if is_ours(word) && !matches!(cause, Cause::Requested) => {
            LastReset::Watchdog
        }
        (ResetKind::BrownOut, _) => LastReset::BrownOut,
        _ => LastReset::Clean,
    };
    let crashes = if last.is_crash() {
        count.saturating_add(1)
    } else {
        0
    };
    let autorun = crashes < CRASH_LIMIT;
    // Safe boot restarts the count: the next reset runs the program again.
    let kept = if autorun { crashes } else { 0 };
    Decision {
        autorun,
        last,
        crashes,
        record: record(Cause::None, kept),
    }
}

/// The record once the board has been up for [`STABLE_US`]: crashes no
/// longer count as consecutive.
pub const fn stable() -> u32 {
    record(Cause::None, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_boot_autoruns() {
        for kind in [ResetKind::PowerOn, ResetKind::Software, ResetKind::Other] {
            let d = decide(0, kind);
            assert_eq!(d.last, LastReset::Clean);
            assert!(d.autorun);
            assert_eq!(parse(d.record), (Cause::None, 0));
        }
        // Garbage is a cold boot too, even with a watchdog reason left
        // over from a previous firmware.
        assert_eq!(
            decide(0xDEAD_BEEF, ResetKind::Watchdog).last,
            LastReset::Clean
        );
    }

    #[test]
    fn three_quick_crashes_skip_autorun_once() {
        for crash in [Cause::Panic, Cause::Fault, Cause::Overflow] {
            let mut r = decide(0, ResetKind::PowerOn).record;
            for n in 1..CRASH_LIMIT {
                let (_, c) = parse(r);
                let d = decide(record(crash, c), ResetKind::Software);
                assert!(d.autorun, "crash {n}");
                assert_eq!(d.crashes, n);
                r = d.record;
            }
            let (_, c) = parse(r);
            let d = decide(record(crash, c), ResetKind::Software);
            assert_eq!(d.crashes, CRASH_LIMIT);
            assert!(!d.autorun);
            assert!(d.last.is_crash());
            // The count restarts: the next reset autoruns again.
            assert!(decide(d.record, ResetKind::Software).autorun);
        }
        assert_eq!(
            decide(record(Cause::Overflow, 0), ResetKind::Software).last,
            LastReset::Overflow
        );
    }

    #[test]
    fn watchdog_hangs_count_as_crashes() {
        let mut d = decide(stable(), ResetKind::Watchdog);
        for _ in 1..CRASH_LIMIT {
            assert_eq!(d.last, LastReset::Watchdog);
            assert!(d.autorun);
            d = decide(d.record, ResetKind::Watchdog);
        }
        assert!(!d.autorun);
        // A recorded cause wins over the watchdog's reason; a requested
        // reset is not a hang.
        let d = decide(record(Cause::Panic, 0), ResetKind::Watchdog);
        assert_eq!(d.last, LastReset::Panic);
        let d = decide(record(Cause::Requested, 2), ResetKind::Watchdog);
        assert_eq!((d.last, d.crashes), (LastReset::Clean, 0));
    }

    /// Resets that are never crashes clear the count whatever the record
    /// says; a brown-out is reported.
    #[test]
    fn host_power_and_brown_out_resets() {
        for kind in [ResetKind::PowerOn, ResetKind::Host, ResetKind::Other] {
            let d = decide(record(Cause::Panic, 2), kind);
            assert_eq!((d.last, d.crashes, d.autorun), (LastReset::Clean, 0, true));
        }
        let d = decide(record(Cause::Panic, 2), ResetKind::BrownOut);
        assert_eq!(
            (d.last, d.crashes, d.autorun),
            (LastReset::BrownOut, 0, true)
        );
        assert!(!LastReset::BrownOut.is_crash());
        assert_eq!(LastReset::BrownOut.as_str(), "a brown-out");
    }

    #[test]
    fn a_stable_period_or_a_requested_reset_clears_the_count() {
        let d = decide(record(Cause::Panic, 1), ResetKind::Software);
        assert_eq!(d.crashes, 2);
        let d = decide(record(Cause::Panic, parse(stable()).1), ResetKind::Software);
        assert_eq!(d.crashes, 1);
        let d = decide(record(Cause::Requested, 2), ResetKind::Software);
        assert_eq!((d.crashes, d.autorun), (0, true));
        assert_eq!(
            decide(record(Cause::None, 2), ResetKind::Software).crashes,
            0
        );
    }

    #[test]
    fn a_disturbed_paint_turns_a_hang_into_a_likely_overflow() {
        let hang = decide(stable(), ResetKind::Watchdog);
        assert!(likely_stack_overflow(&hang, true));
        assert!(!likely_stack_overflow(&hang, false));
        assert_eq!((hang.crashes, hang.autorun), (1, true));
        for d in [
            decide(0, ResetKind::Software),
            decide(record(Cause::Panic, 0), ResetKind::Software),
            decide(record(Cause::Fault, 0), ResetKind::Watchdog),
            decide(record(Cause::Requested, 0), ResetKind::Watchdog),
        ] {
            assert!(!likely_stack_overflow(&d, true), "{d:?}");
        }
    }

    #[test]
    fn record_round_trips() {
        for cause in [
            Cause::None,
            Cause::Panic,
            Cause::Fault,
            Cause::Requested,
            Cause::Overflow,
        ] {
            for n in [0u8, 1, 200, 255] {
                assert_eq!(parse(record(cause, n)), (cause, n));
            }
        }
        assert_eq!(
            decide(record(Cause::Panic, 255), ResetKind::Software).crashes,
            255
        );
    }
}
