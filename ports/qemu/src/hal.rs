//! The VM-facing HAL of the QEMU port (ADR 0005).
//!
//! Tier 1 rehearses the Pico 2 port: the VM core on a Cortex-M33 with the
//! board's event path, on a simulated board (docs/design.md, "Tier 1
//! details"):
//!
//! - **Console**: a program's standard output is compared, byte by byte as
//!   it is written, with the output the host produced from the same image
//!   ([`OutputCheck`]), and optionally echoed into the TAP stream as
//!   `# | ...` comment lines. Nothing is buffered.
//! - **Clock**: microseconds since the program started, from the polled
//!   TIMER0 counter ([`crate::cycles`]), deterministic under `-icount`.
//! - **Pins, timers, events**: [`crate::board`]: 30 simulated GPIOs with
//!   `hal-fake`'s semantics, 16 HAL timers and the program's scripted
//!   stimuli, all delivered by a real interrupt into an `hal::EventRing`;
//!   `wait_for_event` sleeps in WFI. Every output write is checked against
//!   the host's pin log ([`PinCheck`], tolerance
//!   [`timeline::TOLERANCE_US`]).
//! - **UART, MMIO**: unsupported (the trait defaults).
//!
//! The HAL also measures the event path: for every polled event, the time
//! from the event (its timestamp: the moment the alarm interrupt fired) to
//! the poll, and to the next pin write (the first visible action of the
//! `whenever` body that handles it).

use hal::{
    Clock, Console, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull, SourceId,
    TimerId, Timers, Uart, Wake,
};
use port_common::expect::OutputCheck;
use port_common::suite::{Entry, FLAG_LATE_ALARM};
use port_common::tap::CommentLines;
use port_common::timeline::{self, PinCheck, PinWrite, Table};

use crate::board;
use crate::console;
use crate::cycles::COUNTS_PER_US;

/// Prefix of echoed standard-output lines in the TAP stream.
pub const STDOUT_PREFIX: &str = "# | ";

/// How late every alarm fires for a program with the suite's `late-alarm`
/// flag (the runner's self-test): 5 ms, five times the tolerance.
pub const LATE_ALARM_US: u64 = 5_000;

/// Latencies of one kind, in timer counts.
#[derive(Clone, Copy, Default)]
pub struct Latency {
    /// How many were measured.
    pub count: u32,
    /// The longest.
    pub max: u64,
    /// Their sum.
    pub total: u64,
}

impl Latency {
    fn add(&mut self, counts: u64) {
        self.count = self.count.saturating_add(1);
        self.max = self.max.max(counts);
        self.total = self.total.saturating_add(counts);
    }

    /// The mean (0 when none was measured).
    pub fn mean(&self) -> u64 {
        self.total / u64::from(self.count.max(1))
    }
}

/// What the event path cost during one program, in timer counts. An event
/// is "acted on" when a pin write follows it before the next event is
/// polled: in a `whenever` body that writes a pin first, that is the time
/// from the interrupt to the body's first visible action.
#[derive(Clone, Copy, Default)]
pub struct EventStats {
    /// Events polled by the VM.
    pub events: u32,
    /// Longest time from an event to its poll.
    pub poll_max: u64,
    /// Event to poll, for events that woke the CPU from WFI: interrupt,
    /// wake-up and the scheduler's drain.
    pub idle_to_poll: Latency,
    /// Event to pin write, for every event acted on.
    pub to_write: Latency,
    /// The same for events that woke the CPU from WFI: the latency of an
    /// idle board, without the time an event waited for busy code to
    /// reach the scheduler.
    pub idle_to_write: Latency,
}

/// The HAL a program runs against.
pub struct QemuHal<'a> {
    check: OutputCheck<'a>,
    echo: Option<CommentLines<console::Console>>,
    pins: PinCheck<'a>,
    stats: EventStats,
    /// Timestamp (counts) of the last polled event not yet followed by a
    /// pin write, and whether it woke the CPU.
    unanswered: Option<(u64, bool)>,
}

impl<'a> QemuHal<'a> {
    /// A HAL for code that must print nothing and touch no pin (the
    /// prelude): no script, no expected writes.
    pub fn quiet() -> QemuHal<'static> {
        board::start(Table::EMPTY, 0, 0);
        QemuHal::with(b"", false, Table::EMPTY)
    }

    /// The HAL for a suite program: its expected output (echoed when
    /// `echo`), its event script and queue size, and the host's pin writes.
    /// The board's clock starts at 0 here.
    pub fn for_program(entry: &Entry<'static>, echo: bool) -> QemuHal<'static> {
        let hal = QemuHal::with(entry.expect, echo, entry.pins);
        let skew = if entry.has(FLAG_LATE_ALARM) {
            LATE_ALARM_US
        } else {
            0
        };
        board::start(entry.stimuli, entry.event_queue, skew);
        hal
    }

    fn with(expected: &'a [u8], echo: bool, pins: Table<'a>) -> Self {
        Self {
            check: OutputCheck::new(expected),
            echo: echo.then(|| CommentLines::new(console::Console::open(), STDOUT_PREFIX)),
            pins: PinCheck::new(pins, timeline::TOLERANCE_US),
            stats: EventStats::default(),
            unanswered: None,
        }
    }

    /// The output comparison so far.
    pub fn check(&self) -> &OutputCheck<'a> {
        &self.check
    }

    /// The pin-write comparison so far.
    pub fn pin_check(&self) -> &PinCheck<'a> {
        &self.pins
    }

    /// The event path's measurements so far.
    pub fn event_stats(&self) -> EventStats {
        self.stats
    }

    /// Ends the echoed output; returns false when the program's output did
    /// not end with a newline (one was added to keep the TAP stream valid).
    pub fn finish_echo(&mut self) -> bool {
        self.echo.as_mut().is_none_or(CommentLines::finish)
    }

    /// Logs an output write with the board's time and checks it.
    fn wrote(&mut self, pin: PinId, high: bool) {
        let now = board::now_counts();
        if let Some((at, woke)) = self.unanswered.take() {
            let d = now.saturating_sub(at);
            self.stats.to_write.add(d);
            if woke {
                self.stats.idle_to_write.add(d);
            }
        }
        let busy = now.saturating_sub(board::idle_counts());
        self.pins.write(
            PinWrite {
                t_us: now / COUNTS_PER_US,
                pin,
                high,
            },
            busy / COUNTS_PER_US,
        );
    }
}

impl Drop for QemuHal<'_> {
    fn drop(&mut self) {
        // Nothing of this program may fire during the next one.
        board::stop();
    }
}

impl Clock for QemuHal<'_> {
    fn now_us(&self) -> u64 {
        board::now_us()
    }
}

impl Pins for QemuHal<'_> {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        board::pin_configure(pin, mode, pull)
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        board::pin_set(pin, high)?;
        self.wrote(pin, high);
        Ok(())
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        board::pin_read(pin)
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        let high = board::pin_toggle(pin)?;
        self.wrote(pin, high);
        Ok(high)
    }

    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        board::pin_listen(pin, edges)
    }

    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        board::pin_pull(pin, pull)
    }
}

impl Timers for QemuHal<'_> {
    fn timer_slots(&self) -> u16 {
        board::TIMER_SLOTS
    }

    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        board::timer_start(id, delay_us, period_us)
    }

    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        board::timer_cancel(id)
    }
}

impl Uart for QemuHal<'_> {}

/// The simulated RP2350 registers ([`board::mmio_read32`]); pin writes
/// they cause go to the pin log like `pin_set`'s.
impl Mmio for QemuHal<'_> {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        board::mmio_read32(addr)
    }

    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        let (mut wrote, levels) = board::mmio_write32(addr, value)?;
        // Pins in increasing order, as hal-fake logs them.
        while wrote != 0 {
            let pin = wrote.trailing_zeros() as PinId;
            self.wrote(pin, levels >> pin & 1 != 0);
            wrote &= wrote - 1;
        }
        Ok(())
    }
}

impl Console for QemuHal<'_> {
    fn console_write(&mut self, bytes: &[u8]) {
        self.check.feed(bytes);
        if let Some(echo) = self.echo.as_mut() {
            echo.write(bytes);
        }
    }
}

impl Events for QemuHal<'_> {
    fn poll_event(&mut self) -> Option<Event> {
        let ev = board::EVENTS.pop()?;
        let at = ev.timestamp_us.saturating_mul(COUNTS_PER_US);
        let s = &mut self.stats;
        s.events = s.events.saturating_add(1);
        s.poll_max = s.poll_max.max(board::now_counts().saturating_sub(at));
        let (slept, woke) = board::last_sleep();
        let from_idle = slept <= at && at <= woke;
        if from_idle {
            s.idle_to_poll.add(board::now_counts().saturating_sub(at));
        }
        self.unanswered = Some((at, from_idle));
        Some(ev)
    }

    /// Sleeps in WFI until the alarm interrupt queues an event or the
    /// deadline passes ([`board::wait`]); [`Wake::Exhausted`] without a
    /// deadline when no timer is running and the script is played out.
    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        board::wait(deadline_us)
    }

    fn events_dropped(&self, source: SourceId) -> u32 {
        board::EVENTS.dropped(source)
    }

    fn events_dropped_untracked(&self) -> u32 {
        board::EVENTS.dropped_untracked()
    }
}
