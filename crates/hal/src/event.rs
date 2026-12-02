//! Event types: what ISRs (or the fake HAL) report to the scheduler.

/// The kind of thing that produced an event.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum SourceKind {
    /// A GPIO pin; the index is the pin number.
    Pin,
    /// A HAL timer; the index is the timer id.
    Timer,
    /// A UART; the index is the UART number.
    Uart,
    /// The console's input; the index is always 0.
    Console,
    /// A port-defined source (a Rust driver inside the port, a PIO program,
    /// ...); the index is port-defined.
    Custom,
    /// Not a valid source ([`SourceId::NONE`] or an unknown kind code).
    Invalid,
}

/// Identifies an event source: a pin, a timer, a UART, the console or a
/// custom source.
///
/// Encoded as a `u16`: the top 4 bits are the kind, the low 12 bits the index
/// (0–4095). The word `0` is [`SourceId::NONE`], which no constructor
/// produces, so tables can use it as an empty marker.
///
/// Indices are therefore limited to [`SourceId::MAX_INDEX`]: a HAL must not
/// expose more than 4096 pins, timers or UARTs. The infallible constructors
/// ([`pin`](Self::pin), [`timer`](Self::timer), ...) check the range only in
/// debug builds and otherwise keep the low 12 bits (so in release builds
/// `pin(4096) == pin(0)`); code that handles untrusted indices (the C ABI)
/// uses [`try_new`](Self::try_new).
///
/// ```
/// use hal::{SourceId, SourceKind};
/// let button = SourceId::pin(15);
/// assert!(button.kind() == SourceKind::Pin);
/// assert_eq!(button.index(), 15);
/// assert!(button != SourceId::timer(15));
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct SourceId(u16);

impl SourceId {
    /// Largest index a source can carry.
    pub const MAX_INDEX: u16 = 0x0FFF;
    /// "No source": never produced by a constructor.
    pub const NONE: SourceId = SourceId(0);

    const KIND_PIN: u16 = 1;
    const KIND_TIMER: u16 = 2;
    const KIND_UART: u16 = 3;
    const KIND_CONSOLE: u16 = 4;
    const KIND_CUSTOM: u16 = 15;

    const fn make(kind: u16, index: u16) -> SourceId {
        debug_assert!(index <= Self::MAX_INDEX);
        SourceId((kind << 12) | (index & Self::MAX_INDEX))
    }

    /// The source for edge events on GPIO `pin` (`pin <= MAX_INDEX`).
    pub const fn pin(pin: u16) -> SourceId {
        Self::make(Self::KIND_PIN, pin)
    }

    /// The source for firings of timer `id` (`id <= MAX_INDEX`).
    pub const fn timer(id: u16) -> SourceId {
        Self::make(Self::KIND_TIMER, id)
    }

    /// The source for bytes received on UART `uart` (`uart <= MAX_INDEX`).
    pub const fn uart(uart: u16) -> SourceId {
        Self::make(Self::KIND_UART, uart)
    }

    /// The source for console input (see [`EventKind::ConsoleRx`]).
    pub const fn console() -> SourceId {
        Self::make(Self::KIND_CONSOLE, 0)
    }

    /// A port-defined source (`index <= MAX_INDEX`).
    pub const fn custom(index: u16) -> SourceId {
        Self::make(Self::KIND_CUSTOM, index)
    }

    /// A source of `kind` with `index`, or `None` if `kind` is
    /// [`SourceKind::Invalid`], `index` exceeds [`MAX_INDEX`](Self::MAX_INDEX),
    /// or `kind` is [`SourceKind::Console`] with a non-zero index.
    ///
    /// ```
    /// use hal::{SourceId, SourceKind};
    /// assert!(SourceId::try_new(SourceKind::Pin, 15) == Some(SourceId::pin(15)));
    /// assert!(SourceId::try_new(SourceKind::Pin, 4096).is_none());
    /// assert!(SourceId::try_new(SourceKind::Invalid, 0).is_none());
    /// ```
    pub const fn try_new(kind: SourceKind, index: u16) -> Option<SourceId> {
        if index > Self::MAX_INDEX {
            return None;
        }
        let code = match kind {
            SourceKind::Pin => Self::KIND_PIN,
            SourceKind::Timer => Self::KIND_TIMER,
            SourceKind::Uart => Self::KIND_UART,
            SourceKind::Console if index == 0 => Self::KIND_CONSOLE,
            SourceKind::Custom => Self::KIND_CUSTOM,
            SourceKind::Console | SourceKind::Invalid => return None,
        };
        Some(SourceId((code << 12) | index))
    }

    /// Rebuilds a source from its raw encoding (for example across the C ABI).
    pub const fn from_raw(raw: u16) -> SourceId {
        SourceId(raw)
    }

    /// The raw `u16` encoding.
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// What kind of source this is.
    pub const fn kind(self) -> SourceKind {
        match self.0 >> 12 {
            Self::KIND_PIN => SourceKind::Pin,
            Self::KIND_TIMER => SourceKind::Timer,
            Self::KIND_UART => SourceKind::Uart,
            Self::KIND_CONSOLE => SourceKind::Console,
            Self::KIND_CUSTOM => SourceKind::Custom,
            _ => SourceKind::Invalid,
        }
    }

    /// The pin number, timer id, UART number or custom index (0 for the
    /// console).
    pub const fn index(self) -> u16 {
        self.0 & Self::MAX_INDEX
    }
}

/// What happened.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum EventKind {
    /// A listened-to input pin went from low to high.
    PinRising,
    /// A listened-to input pin went from high to low.
    PinFalling,
    /// A timer reached its deadline (once for one-shot timers, every period
    /// for periodic ones).
    TimerFired,
    /// A byte arrived on a listened-to UART.
    UartRx(u8),
    /// Console input became available while the console is listened to
    /// ([`Console::console_listen`](crate::Console::console_listen)). Carries
    /// no data: read the bytes with
    /// [`Console::console_read`](crate::Console::console_read). Each arrival
    /// produces at least one event; a HAL may coalesce arrivals.
    ConsoleRx,
    /// A port-defined event with a small payload.
    Custom(u16),
}

/// One entry of the event queue.
///
/// 16 bytes, `Copy`, no heap data: ISRs build these and push them into an
/// [`EventRing`](crate::EventRing).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct Event {
    /// Monotonic time of the occurrence, in microseconds (same clock as
    /// [`Clock::now_us`](crate::Clock::now_us)).
    pub timestamp_us: u64,
    /// Who produced the event.
    pub source: SourceId,
    /// What happened.
    pub kind: EventKind,
}

impl Event {
    /// A placeholder value used to initialise fixed-size buffers.
    pub const EMPTY: Event = Event {
        timestamp_us: 0,
        source: SourceId::NONE,
        kind: EventKind::Custom(0),
    };

    /// Builds an event.
    pub const fn new(source: SourceId, kind: EventKind, timestamp_us: u64) -> Event {
        Event {
            timestamp_us,
            source,
            kind,
        }
    }
}

/// Why [`Events::wait_for_event`] returned.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum Wake {
    /// At least one event is ready for [`Events::poll_event`].
    Event,
    /// The deadline passed with no event pending.
    Deadline,
    /// No event is pending, no deadline was given, and the HAL knows that
    /// nothing can ever arrive (no pending timers, script exhausted). Only
    /// virtual-time HALs such as `hal-fake` return this; the scheduler treats
    /// it as "the `react` block can never make progress".
    Exhausted,
}

/// Event delivery: the scheduler's side of the queue.
///
/// # Stale events
///
/// Every call that changes what a source reports removes that source's
/// no-longer-wanted events from the queue before it returns, so the
/// scheduler never sees a firing of a timer it has since cancelled or
/// restarted, or an edge it has stopped listening for:
///
/// | Call | Removes queued events of |
/// | --- | --- |
/// | [`timer_start`](crate::Timers::timer_start), [`timer_cancel`](crate::Timers::timer_cancel) | that timer |
/// | [`pin_configure`](crate::Pins::pin_configure) | that pin |
/// | [`pin_listen`](crate::Pins::pin_listen) | that pin, for edges not in the new set |
/// | [`uart_listen`](crate::Uart::uart_listen)`(_, false)` | that UART (the bytes are discarded) |
/// | [`console_listen`](crate::Console::console_listen)`(false)` | the console (input stays readable) |
///
/// Board ports implement this with [`EventRing::purge`] /
/// [`EventRing::retain`](crate::EventRing::retain).
///
/// [`EventRing::purge`]: crate::EventRing::purge
pub trait Events {
    /// Removes and returns the oldest pending event, or `None`. Never blocks.
    fn poll_event(&mut self) -> Option<Event>;

    /// Sleeps until an event is pending or `now_us() >= deadline_us`.
    ///
    /// `None` means no deadline. Returns immediately with [`Wake::Event`] when
    /// an event is already pending. The host fake advances its virtual clock
    /// instead of sleeping. Spurious wake-ups are handled inside the
    /// implementation, so the result is always accurate.
    ///
    /// # Sleeping without losing a wake-up (board ports)
    ///
    /// Checking the queue and then executing WFI is racy: an ISR that pushes
    /// between the check and the WFI leaves its event unhandled until some
    /// unrelated interrupt arrives, which on a tickless board may be never.
    /// Check and sleep inside **one** interrupt-masked section instead:
    ///
    /// ```ignore
    /// let pending = critical_section::with(|cs| {
    ///     let empty = QUEUE.is_empty_in(cs);
    ///     if empty {
    ///         arm_alarm(deadline_us); // a wake-up interrupt for the deadline
    ///         cortex_m::asm::wfi();   // or riscv::asm::wfi()
    ///     }
    ///     !empty
    /// });
    /// ```
    ///
    /// With interrupts masked (PRIMASK on Cortex-M, `mstatus.MIE` on
    /// RISC-V), WFI still wakes on a *pending* enabled interrupt; its ISR runs
    /// when the section ends and the loop checks again. This relies on the
    /// `critical-section` implementation only masking interrupts. A
    /// multi-core implementation that also takes a hardware spinlock (RP2350
    /// with both cores running) must not sleep while holding it, or the other
    /// core can never push; such ports leave the section, sleep with WFE, and
    /// have producers execute SEV after pushing.
    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake;

    /// How many events from `source` were dropped because the queue was full
    /// (Raku: `$button.dropped`). Cumulative, saturating at `u32::MAX`.
    ///
    /// Exact for sources that have a counter of their own (board ports
    /// reserve one with [`EventRing::track`] when the VM subscribes). A source
    /// without one reports 0 and its drops are counted in
    /// [`events_dropped_untracked`](Self::events_dropped_untracked), so the
    /// result is a lower bound whenever that is non-zero.
    ///
    /// [`EventRing::track`]: crate::EventRing::track
    fn events_dropped(&self, source: SourceId) -> u32;

    /// Drops that could not be attributed to a source because the HAL's
    /// counter table was full. Non-zero means some
    /// [`events_dropped`](Self::events_dropped) results are too low; the VM
    /// can warn. Defaults to 0, right for HALs with unbounded tables.
    fn events_dropped_untracked(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_encoding_roundtrips() {
        let cases = [
            (SourceId::pin(0), SourceKind::Pin, 0),
            (SourceId::pin(47), SourceKind::Pin, 47),
            (SourceId::timer(3), SourceKind::Timer, 3),
            (SourceId::uart(1), SourceKind::Uart, 1),
            (SourceId::console(), SourceKind::Console, 0),
            (
                SourceId::custom(SourceId::MAX_INDEX),
                SourceKind::Custom,
                0xFFF,
            ),
        ];
        for (s, kind, index) in cases {
            assert_eq!(s.kind(), kind);
            assert_eq!(s.index(), index);
            assert_ne!(s, SourceId::NONE);
            assert_eq!(SourceId::from_raw(s.raw()), s);
            assert_eq!(SourceId::try_new(kind, index), Some(s));
        }
    }

    #[test]
    fn none_and_unknown_kinds_are_invalid() {
        assert_eq!(SourceId::NONE.kind(), SourceKind::Invalid);
        assert_eq!(SourceId::from_raw(0x7001).kind(), SourceKind::Invalid);
    }

    #[test]
    fn sources_of_different_kinds_differ() {
        assert_ne!(SourceId::pin(1), SourceId::timer(1));
        assert_ne!(SourceId::timer(1), SourceId::uart(1));
        assert_ne!(SourceId::uart(1), SourceId::custom(1));
        assert_ne!(SourceId::uart(0), SourceId::console());
    }

    #[test]
    fn try_new_checks_kind_and_range() {
        type Maker = fn(u16) -> SourceId;
        let makers: [(SourceKind, Maker); 4] = [
            (SourceKind::Pin, SourceId::pin),
            (SourceKind::Timer, SourceId::timer),
            (SourceKind::Uart, SourceId::uart),
            (SourceKind::Custom, SourceId::custom),
        ];
        for (kind, make) in makers {
            assert_eq!(SourceId::try_new(kind, 0), Some(make(0)));
            assert_eq!(
                SourceId::try_new(kind, SourceId::MAX_INDEX),
                Some(make(SourceId::MAX_INDEX))
            );
            assert_eq!(SourceId::try_new(kind, SourceId::MAX_INDEX + 1), None);
            assert_eq!(SourceId::try_new(kind, u16::MAX), None);
        }
        assert_eq!(SourceId::try_new(SourceKind::Console, 1), None);
        assert_eq!(SourceId::try_new(SourceKind::Invalid, 0), None);
    }

    #[test]
    fn event_is_small() {
        assert_eq!(core::mem::size_of::<Event>(), 16);
        assert_eq!(core::mem::size_of::<SourceId>(), 2);
    }
}
