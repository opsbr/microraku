//! Timelines of a program run on a board: the stimuli it receives and the
//! pin writes it makes.
//!
//! On the host, `hal-fake` plays an event script (`at 1.2s pin 15 falling`)
//! on a virtual clock and logs every output-pin write with its virtual time
//! (`microraku --trace-pins`). Tier 1 replays the same script on the board
//! and checks the board's pin writes against the host's log. Both travel in
//! the program suite ([`crate::suite`]) as tables of fixed 16-byte records,
//! encoded here on the host (the suite crate's build script) and read in
//! place on the device, without `alloc` or `core::fmt`:
//!
//! | Record | Bytes |
//! | --- | --- |
//! | [`Stimulus`] | `at_us: u64`, `op: u8`, 0, `index: u16`, `data: u16`, 0, 0 |
//! | [`PinWrite`] | `t_us: u64`, `pin: u16`, `level: u8`, 0 x 5 |
//!
//! All integers are little-endian. Times are microseconds since the program
//! started (the host's virtual clock starts at 0; the board's clock is
//! re-based at the program's start).
//!
//! # Comparing timelines: [`PinCheck`]
//!
//! The host's clock is virtual: it only advances while every task waits,
//! so code takes no time there, and a write lands exactly at the time the
//! program woke up. On the board, code takes time: after a 13 ms
//! start-up a write is 13 ms "late", and a timer started then fires 13 ms
//! later than on the host, forever after. Absolute times therefore cannot
//! agree within a fixed tolerance. With `h` the host's time of a write, `q`
//! the board's, and `busy` the time the board's CPU had spent executing (not
//! sleeping in WFI) since the program started, every write must satisfy
//!
//! ```text
//! h - tolerance  <=  q  <=  h + busy + tolerance
//! ```
//!
//! and the writes must be the same pins and levels in the same order.
//!
//! That proves less than it may seem: the writes happen in the host's
//! order, never before the host's time, and never later than the host's
//! time plus *all* the computation so far. The upper bound is loose.
//! Periodic timers keep an absolute schedule, so computation inside a
//! `whenever` body does not delay later firings, yet all of it counts as
//! slack; after a few bodies (after one collection, in a GC-heavy loop)
//! that slack is many milliseconds. A timer interrupt a few milliseconds
//! late, or one lost tick of a long `Supply.interval`, can pass this check.
//!
//! # Alarm punctuality: [`Punctuality`]
//!
//! The board's own promise, that it acts at the times it was asked to, is
//! therefore checked directly, where it can be measured exactly: when the
//! alarm interrupt applies a due timer firing or scripted stimulus, and when
//! a sleep toward the scheduler's deadline ends, the board records how long
//! after the due time that happened. A late interrupt, a wrong alarm or a
//! sleep past its deadline exceeds [`TOLERANCE_US`] there, in every program
//! that uses timers, stimuli or deadlines, however busy it was before.
//!
//! Neither check sees a lost event unless it changes the output, the pin
//! writes, or (through a later deadline) the punctuality.

/// Bytes per record of either table.
pub const RECORD_BYTES: usize = 16;

/// The tolerance of tier 1, 1 ms (about 7800 instructions at QEMU's
/// `-icount shift=7`): of [`PinCheck`]'s bounds and of [`Punctuality`].
/// Sleeping is exact to the 50 ns timer count there, and an idle board
/// acts on a due alarm within about 120 us (interrupt entry, the handler
/// and, for a deadline, the return from the sleep), so 1 ms has margin and
/// still catches an alarm that is late by a whole millisecond.
pub const TOLERANCE_US: u64 = 1_000;

/// What a [`Stimulus`] does.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Action {
    /// Exactly one edge on an input pin (the pin first moves to the opposite
    /// level silently if needed), as `hal-fake`'s `pin N rising|falling`.
    PinEdge {
        /// The pin.
        pin: u16,
        /// `true` for a rising edge.
        rising: bool,
    },
    /// The outside world drives an input pin to a level; an edge only if the
    /// level changes (`pin N high|low`).
    PinLevel {
        /// The pin.
        pin: u16,
        /// The new level.
        high: bool,
    },
    /// A port-defined event: `SourceId::custom(index)`,
    /// `EventKind::Custom(data)` (`custom INDEX DATA`).
    Custom {
        /// Custom source index.
        index: u16,
        /// Payload.
        data: u16,
    },
}

/// One scripted external stimulus.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Stimulus {
    /// When, in microseconds since the program started.
    pub at_us: u64,
    /// What happens.
    pub action: Action,
}

const OP_RISING: u8 = 1;
const OP_FALLING: u8 = 2;
const OP_HIGH: u8 = 3;
const OP_LOW: u8 = 4;
const OP_CUSTOM: u8 = 5;

fn u64_at(r: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&r[at..at + 8]);
    u64::from_le_bytes(b)
}

fn u16_at(r: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([r[at], r[at + 1]])
}

impl Stimulus {
    /// The record bytes.
    pub fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut r = [0u8; RECORD_BYTES];
        r[..8].copy_from_slice(&self.at_us.to_le_bytes());
        let (op, index, data) = match self.action {
            Action::PinEdge { pin, rising } => {
                (if rising { OP_RISING } else { OP_FALLING }, pin, 0)
            }
            Action::PinLevel { pin, high } => (if high { OP_HIGH } else { OP_LOW }, pin, 0),
            Action::Custom { index, data } => (OP_CUSTOM, index, data),
        };
        r[8] = op;
        r[10..12].copy_from_slice(&index.to_le_bytes());
        r[12..14].copy_from_slice(&data.to_le_bytes());
        r
    }

    /// Decodes one record; `None` for an unknown operation.
    pub fn decode(r: &[u8; RECORD_BYTES]) -> Option<Stimulus> {
        let index = u16_at(r, 10);
        let action = match r[8] {
            OP_RISING | OP_FALLING => Action::PinEdge {
                pin: index,
                rising: r[8] == OP_RISING,
            },
            OP_HIGH | OP_LOW => Action::PinLevel {
                pin: index,
                high: r[8] == OP_HIGH,
            },
            OP_CUSTOM => Action::Custom {
                index,
                data: u16_at(r, 12),
            },
            _ => return None,
        };
        Some(Stimulus {
            at_us: u64_at(r, 0),
            action,
        })
    }
}

/// One output-pin write.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct PinWrite {
    /// When, in microseconds since the program started.
    pub t_us: u64,
    /// The pin.
    pub pin: u16,
    /// The level written.
    pub high: bool,
}

impl PinWrite {
    /// The record bytes.
    pub fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut r = [0u8; RECORD_BYTES];
        r[..8].copy_from_slice(&self.t_us.to_le_bytes());
        r[8..10].copy_from_slice(&self.pin.to_le_bytes());
        r[10] = u8::from(self.high);
        r
    }

    /// Decodes one record; `None` for a level byte other than 0 or 1.
    pub fn decode(r: &[u8; RECORD_BYTES]) -> Option<PinWrite> {
        if r[10] > 1 {
            return None;
        }
        Some(PinWrite {
            t_us: u64_at(r, 0),
            pin: u16_at(r, 8),
            high: r[10] == 1,
        })
    }
}

/// A validated table of records, read in place.
#[derive(Clone, Copy)]
pub struct Table<'a> {
    bytes: &'a [u8],
}

impl<'a> Table<'a> {
    /// The empty table.
    pub const EMPTY: Table<'static> = Table { bytes: &[] };

    /// Checks that `bytes` is whole records that `decode` accepts.
    pub fn new<T>(bytes: &'a [u8], decode: fn(&[u8; RECORD_BYTES]) -> Option<T>) -> Option<Self> {
        if !bytes.len().is_multiple_of(RECORD_BYTES) {
            return None;
        }
        let table = Table { bytes };
        (0..table.len())
            .all(|i| table.record(i).and_then(decode).is_some())
            .then_some(table)
    }

    /// The raw record bytes.
    pub const fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Number of records.
    pub const fn len(&self) -> usize {
        self.bytes.len() / RECORD_BYTES
    }

    /// True when there are no records.
    pub const fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn record(&self, i: usize) -> Option<&'a [u8; RECORD_BYTES]> {
        self.bytes
            .get(i.checked_mul(RECORD_BYTES)?..)?
            .first_chunk()
    }

    /// Record `i` as a stimulus (`None` past the end or if it is not one).
    pub fn stimulus(&self, i: usize) -> Option<Stimulus> {
        self.record(i).and_then(Stimulus::decode)
    }

    /// Record `i` as a pin write (`None` past the end or if it is not one).
    pub fn pin_write(&self, i: usize) -> Option<PinWrite> {
        self.record(i).and_then(PinWrite::decode)
    }
}

/// The first write that broke the rule of the module docs.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub struct Mismatch {
    /// 1-based number of the write.
    pub index: u32,
    /// The host's write (`None`: the host made fewer writes).
    pub expected: Option<PinWrite>,
    /// The board's write (`None`: the board made fewer writes).
    pub got: Option<PinWrite>,
    /// Microseconds the board had spent executing when it wrote.
    pub busy_us: u64,
    /// What is wrong.
    pub why: MismatchKind,
}

/// How a write differed.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum MismatchKind {
    /// Another pin or level, or one write more or fewer.
    Write,
    /// More than the tolerance before the host's time.
    Early,
    /// Later than the host's time plus all computation so far:
    /// `q - busy > h + tolerance`.
    Late,
}

impl MismatchKind {
    /// A short description for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            MismatchKind::Write => "different pin, level or number of writes",
            MismatchKind::Early => "written before the host's time",
            MismatchKind::Late => "later than the host's time plus all computation so far",
        }
    }
}

/// Streaming check of a board's pin writes against the host's (see the
/// module docs for the rule). Remembers the first mismatch and statistics.
///
/// ```
/// use port_common::timeline::{PinCheck, PinWrite, Table};
/// let host = [PinWrite { t_us: 500_000, pin: 25, high: true }.encode()].concat();
/// let table = Table::new(&host, PinWrite::decode).unwrap();
/// let mut check = PinCheck::new(table, 1_000);
/// // 3 ms late, but the board computed for 2.5 ms of it: on schedule.
/// check.write(PinWrite { t_us: 503_000, pin: 25, high: true }, 2_500);
/// assert!(check.mismatch().is_none());
/// assert_eq!(check.max_late_us(), 3_000);
/// ```
pub struct PinCheck<'a> {
    expected: Table<'a>,
    tolerance_us: u64,
    seen: u32,
    mismatch: Option<Mismatch>,
    max_late_us: u64,
}

impl<'a> PinCheck<'a> {
    /// A check against the host's writes, with the given tolerance.
    pub const fn new(expected: Table<'a>, tolerance_us: u64) -> Self {
        PinCheck {
            expected,
            tolerance_us,
            seen: 0,
            mismatch: None,
            max_late_us: 0,
        }
    }

    /// Records the board's next write; `busy_us` is the time the board had
    /// spent executing since the program started.
    pub fn write(&mut self, got: PinWrite, busy_us: u64) {
        let i = self.seen as usize;
        self.seen = self.seen.saturating_add(1);
        let expected = self.expected.pin_write(i);
        if let Some(h) = expected {
            self.max_late_us = self.max_late_us.max(got.t_us.saturating_sub(h.t_us));
        }
        if self.mismatch.is_some() {
            return;
        }
        let why = match expected {
            Some(h) if h.pin != got.pin || h.high != got.high => Some(MismatchKind::Write),
            Some(h) if got.t_us.saturating_add(self.tolerance_us) < h.t_us => {
                Some(MismatchKind::Early)
            }
            Some(h) if got.t_us.saturating_sub(busy_us) > h.t_us + self.tolerance_us => {
                Some(MismatchKind::Late)
            }
            Some(_) => None,
            None => Some(MismatchKind::Write),
        };
        if let Some(why) = why {
            self.mismatch = Some(Mismatch {
                index: self.seen,
                expected,
                got: Some(got),
                busy_us,
                why,
            });
        }
    }

    /// Writes recorded so far.
    pub const fn writes(&self) -> u32 {
        self.seen
    }

    /// The largest `q - h` so far (how far behind the host's virtual clock
    /// the board wrote, computation included).
    pub const fn max_late_us(&self) -> u64 {
        self.max_late_us
    }

    /// The first mismatch, once the program has finished: a broken rule, or
    /// fewer writes than the host made.
    pub fn mismatch(&self) -> Option<Mismatch> {
        if self.mismatch.is_some() {
            return self.mismatch;
        }
        let missing = self.expected.pin_write(self.seen as usize)?;
        Some(Mismatch {
            index: self.seen.saturating_add(1),
            expected: Some(missing),
            got: None,
            busy_us: 0,
            why: MismatchKind::Write,
        })
    }
}

/// What a board was asked to act on at a given time.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Due {
    /// A HAL timer firing (`TimerFired`).
    Timer,
    /// A scripted stimulus ([`Stimulus`]).
    Stimulus,
    /// The end of a sleep toward the scheduler's deadline
    /// (`wait_for_event`).
    Deadline,
}

impl Due {
    /// A short name for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Due::Timer => "timer",
            Due::Stimulus => "stimulus",
            Due::Deadline => "deadline",
        }
    }
}

/// One action of the board: what was due, when, and how late it acted.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Late {
    /// What was due.
    pub due: Due,
    /// When it was due, microseconds since the program started.
    pub at_us: u64,
    /// How long after that the board acted, in nanoseconds.
    pub late_ns: u64,
}

/// How punctually a board acted on its timers, stimuli and deadlines
/// during one program (see the module docs): its latest action and how many
/// were recorded. Kept in state the board shares with its interrupt, so it
/// is `Copy`, const-constructible and never allocates.
///
/// ```
/// use port_common::timeline::{Due, Punctuality, TOLERANCE_US};
/// let mut p = Punctuality::NEW;
/// p.record(Due::Timer, 500_000, 3_000);
/// p.record(Due::Deadline, 600_000, 119_000);
/// assert!(p.violation(TOLERANCE_US).is_none());
/// p.record(Due::Timer, 700_000, 5_000_000);
/// let late = p.violation(TOLERANCE_US).unwrap();
/// assert!(late.due == Due::Timer && late.at_us == 700_000);
/// ```
#[derive(Clone, Copy)]
pub struct Punctuality {
    worst: Option<Late>,
    count: u32,
}

impl Punctuality {
    /// Nothing recorded yet.
    pub const NEW: Punctuality = Punctuality {
        worst: None,
        count: 0,
    };

    /// Records that `due`, due at `at_us`, was acted on `late_ns`
    /// nanoseconds after that.
    pub fn record(&mut self, due: Due, at_us: u64, late_ns: u64) {
        self.count = self.count.saturating_add(1);
        if self.worst.is_none_or(|w| late_ns > w.late_ns) {
            self.worst = Some(Late {
                due,
                at_us,
                late_ns,
            });
        }
    }

    /// Actions recorded.
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// The latest action (the first of equals).
    pub const fn worst(&self) -> Option<Late> {
        self.worst
    }

    /// The latest action, if it was more than `tolerance_us` late.
    pub fn violation(&self, tolerance_us: u64) -> Option<Late> {
        self.worst
            .filter(|w| w.late_ns > tolerance_us.saturating_mul(1_000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn w(t_us: u64, pin: u16, high: bool) -> PinWrite {
        PinWrite { t_us, pin, high }
    }

    fn table(writes: &[PinWrite]) -> Vec<u8> {
        writes.iter().flat_map(PinWrite::encode).collect()
    }

    #[test]
    fn records_round_trip() {
        let stimuli = [
            Stimulus {
                at_us: 1_200_000,
                action: Action::PinEdge {
                    pin: 15,
                    rising: false,
                },
            },
            Stimulus {
                at_us: u64::MAX,
                action: Action::PinEdge {
                    pin: 4095,
                    rising: true,
                },
            },
            Stimulus {
                at_us: 0,
                action: Action::PinLevel { pin: 3, high: true },
            },
            Stimulus {
                at_us: 7,
                action: Action::PinLevel {
                    pin: 3,
                    high: false,
                },
            },
            Stimulus {
                at_us: 9,
                action: Action::Custom {
                    index: 1,
                    data: 0xBEEF,
                },
            },
        ];
        let bytes: Vec<u8> = stimuli.iter().flat_map(Stimulus::encode).collect();
        let t = Table::new(&bytes, Stimulus::decode).unwrap();
        assert_eq!(t.len(), stimuli.len());
        for (i, s) in stimuli.iter().enumerate() {
            assert_eq!(t.stimulus(i).as_ref(), Some(s));
        }
        assert_eq!(t.stimulus(stimuli.len()), None);

        let writes = [w(0, 25, true), w(u64::MAX, 0, false)];
        let bytes = table(&writes);
        let t = Table::new(&bytes, PinWrite::decode).unwrap();
        assert_eq!(t.pin_write(1), Some(writes[1]));
    }

    #[test]
    fn bad_tables_are_rejected() {
        assert!(Table::new(&[0; 15], Stimulus::decode).is_none());
        // Op 0 is not an operation.
        assert!(Table::new(&[0; 16], Stimulus::decode).is_none());
        let mut r = w(1, 2, true).encode();
        r[10] = 2;
        assert!(Table::new(&r, PinWrite::decode).is_none());
        assert!(Table::new(&[], PinWrite::decode).unwrap().is_empty());
    }

    #[test]
    fn on_schedule_writes_pass() {
        let host = table(&[
            w(0, 25, true),
            w(500_000, 25, false),
            w(1_000_000, 25, true),
        ]);
        let mut c = PinCheck::new(Table::new(&host, PinWrite::decode).unwrap(), TOLERANCE_US);
        // Start-up computation: 13 ms late, all of it busy.
        c.write(w(13_000, 25, true), 13_000);
        // A timer started after start-up: everything shifted by 13 ms plus
        // 0.4 ms of handling.
        c.write(w(513_400, 25, false), 13_500);
        c.write(w(1_013_400, 25, true), 14_000);
        assert!(c.mismatch().is_none());
        assert_eq!(c.writes(), 3);
        assert_eq!(c.max_late_us(), 13_400);
    }

    #[test]
    fn later_than_all_computation_fails() {
        let host = table(&[w(500_000, 25, true)]);
        let mut c = PinCheck::new(Table::new(&host, PinWrite::decode).unwrap(), TOLERANCE_US);
        // 5 ms late with only 2 ms of computation: slept 3 ms too long.
        c.write(w(505_000, 25, true), 2_000);
        let m = c.mismatch().unwrap();
        assert_eq!((m.index, m.why), (1, MismatchKind::Late));
        assert_eq!(m.busy_us, 2_000);
    }

    #[test]
    fn early_wrong_extra_and_missing_writes_fail() {
        let host = table(&[w(500_000, 25, true), w(600_000, 25, false)]);
        let t = Table::new(&host, PinWrite::decode).unwrap();

        let mut c = PinCheck::new(t, TOLERANCE_US);
        c.write(w(498_000, 25, true), 0);
        assert_eq!(c.mismatch().unwrap().why, MismatchKind::Early);

        let mut c = PinCheck::new(t, TOLERANCE_US);
        c.write(w(500_000, 24, true), 0);
        assert_eq!(c.mismatch().unwrap().why, MismatchKind::Write);

        let mut c = PinCheck::new(t, TOLERANCE_US);
        c.write(w(500_000, 25, true), 0);
        let m = c.mismatch().unwrap();
        assert_eq!((m.index, m.got, m.why), (2, None, MismatchKind::Write));
        assert_eq!(m.expected, Some(w(600_000, 25, false)));

        let mut c = PinCheck::new(t, TOLERANCE_US);
        c.write(w(500_000, 25, true), 0);
        c.write(w(600_000, 25, false), 0);
        c.write(w(700_000, 25, true), 0);
        let m = c.mismatch().unwrap();
        assert_eq!((m.index, m.expected), (3, None));
        // The first mismatch is kept.
        c.write(w(0, 1, true), 0);
        assert_eq!(c.mismatch().unwrap().index, 3);
    }

    #[test]
    fn within_tolerance_either_way() {
        let host = table(&[w(500_000, 25, true), w(600_000, 25, true)]);
        let mut c = PinCheck::new(Table::new(&host, PinWrite::decode).unwrap(), TOLERANCE_US);
        c.write(w(499_001, 25, true), 0);
        c.write(w(601_000, 25, true), 0);
        assert!(c.mismatch().is_none());
    }

    #[test]
    fn punctuality_keeps_the_latest_and_checks_the_tolerance() {
        let mut p = Punctuality::NEW;
        assert!(p.worst().is_none() && p.violation(0).is_none());
        p.record(Due::Stimulus, 1_000, 50);
        p.record(Due::Timer, 2_000, 119_150);
        p.record(Due::Deadline, 3_000, 119_150);
        assert_eq!(p.count(), 3);
        let w = p.worst().unwrap();
        assert_eq!((w.due, w.at_us, w.late_ns), (Due::Timer, 2_000, 119_150));
        assert!(p.violation(TOLERANCE_US).is_none());
        // Exactly the tolerance passes; one nanosecond more does not.
        p.record(Due::Deadline, 4_000, 1_000_000);
        assert!(p.violation(TOLERANCE_US).is_none());
        p.record(Due::Deadline, 5_000, 1_000_001);
        assert_eq!(p.violation(TOLERANCE_US).unwrap().at_us, 5_000);
        assert_eq!(Due::Deadline.as_str(), "deadline");
    }
}
