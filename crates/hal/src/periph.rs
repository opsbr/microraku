//! Peripheral traits: clock, pins, timers, UART and MMIO.
//!
//! Every call is synchronous and non-blocking. Optional peripherals have
//! default methods that return [`HalError::Unsupported`], so a port only
//! implements what its board has (the QEMU port, for example, has no pins).

use crate::error::HalError;

/// A GPIO pin number, at most [`SourceId::MAX_INDEX`](crate::SourceId::MAX_INDEX).
pub type PinId = u16;
/// A HAL timer id, `0..timer_slots()`. Allocated by the VM.
pub type TimerId = u16;
/// A UART number (`uart0` = 0), at most [`SourceId::MAX_INDEX`](crate::SourceId::MAX_INDEX).
pub type UartId = u16;

/// Pin direction.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum PinMode {
    /// Input; read with [`Pins::pin_read`], edges via [`Pins::pin_listen`].
    Input,
    /// Push-pull output, initially low.
    Output,
}

/// Internal pull resistor.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum Pull {
    /// Floating.
    None,
    /// Pull-up (idle level high).
    Up,
    /// Pull-down (idle level low).
    Down,
}

/// Which edges of an input pin produce events. A tiny bit set.
///
/// ```
/// use hal::Edges;
/// assert!(Edges::BOTH.contains(Edges::FALLING));
/// assert!(!Edges::RISING.contains(Edges::FALLING));
/// assert!(Edges::RISING | Edges::FALLING == Edges::BOTH);
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct Edges(u8);

impl Edges {
    /// No events (stop listening).
    pub const NONE: Edges = Edges(0);
    /// Low-to-high transitions.
    pub const RISING: Edges = Edges(1);
    /// High-to-low transitions.
    pub const FALLING: Edges = Edges(2);
    /// Both directions.
    pub const BOTH: Edges = Edges(3);

    /// `true` if every edge in `other` is also in `self`.
    pub const fn contains(self, other: Edges) -> bool {
        self.0 & other.0 == other.0
    }

    /// `true` for [`Edges::NONE`].
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The raw bits (bit 0 = rising, bit 1 = falling).
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Builds a set from raw bits; unknown bits are ignored.
    pub const fn from_bits(bits: u8) -> Edges {
        Edges(bits & 3)
    }
}

impl core::ops::BitOr for Edges {
    type Output = Edges;
    fn bitor(self, rhs: Edges) -> Edges {
        Edges(self.0 | rhs.0)
    }
}

/// The monotonic clock.
pub trait Clock {
    /// Microseconds since boot (or since the fake HAL was created). Never
    /// decreases; 64 bits so it does not wrap in practice.
    fn now_us(&self) -> u64;
}

/// GPIO pins. Levels are `bool` (`true` = high).
pub trait Pins {
    /// Sets the direction and pull of `pin`. Reconfiguring a pin stops edge
    /// events for it and removes its queued ones.
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        let _ = (pin, mode, pull);
        Err(HalError::Unsupported)
    }

    /// Drives an output pin. [`HalError::WrongMode`] if `pin` is not an output.
    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        let _ = (pin, high);
        Err(HalError::Unsupported)
    }

    /// Reads a pin: the input level for inputs, the driven level for outputs.
    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        let _ = pin;
        Err(HalError::Unsupported)
    }

    /// Inverts an output pin and returns the new level.
    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        let _ = pin;
        Err(HalError::Unsupported)
    }

    /// Changes the pull resistor of an input pin without reconfiguring it:
    /// unlike [`pin_configure`](Self::pin_configure), listening and queued
    /// events stay. An edge the new pull causes (a floating input pulled
    /// the other way) is an ordinary edge event. [`HalError::WrongMode`] if
    /// `pin` is not a configured input.
    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        let _ = (pin, pull);
        Err(HalError::Unsupported)
    }

    /// Chooses which edges of an input pin push events with source
    /// [`SourceId::pin(pin)`](crate::SourceId::pin). [`Edges::NONE`] stops.
    ///
    /// Queued events of this pin for edges not in `edges` are removed, so
    /// none arrive after this call; queued events for edges still listened to
    /// stay.
    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        let _ = (pin, edges);
        Err(HalError::Unsupported)
    }
}

/// One-shot and periodic timers that push [`EventKind::TimerFired`]
/// (source [`SourceId::timer(id)`](crate::SourceId::timer)).
///
/// [`EventKind::TimerFired`]: crate::EventKind::TimerFired
pub trait Timers {
    /// Number of timer ids this HAL supports; valid ids are `0..timer_slots()`.
    /// At most `SourceId::MAX_INDEX + 1` (4096), so every id has a distinct
    /// [`SourceId`](crate::SourceId).
    fn timer_slots(&self) -> u16 {
        0
    }

    /// Starts (or restarts) timer `id`: first firing `delay_us` after now,
    /// then every `period_us` if it is non-zero (0 = one-shot).
    ///
    /// Periodic timers keep an absolute schedule (`start + delay + k *
    /// period`), so handling latency does not accumulate drift. A delay of 0
    /// fires at the current time (Raku's `Supply.interval` emits at once).
    ///
    /// Queued firings of a previous run of `id` are removed, so every
    /// `TimerFired` from `id` polled after this call belongs to this run.
    /// Returns [`HalError::InvalidConfig`] if the first firing time would
    /// overflow the 64-bit clock. A periodic timer whose next firing would
    /// overflow simply stops.
    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        let _ = (id, delay_us, period_us);
        Err(HalError::Unsupported)
    }

    /// Stops timer `id` and removes its queued firings, so none are polled
    /// after this call. Returns whether it was running.
    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        let _ = id;
        Err(HalError::Unsupported)
    }
}

/// Non-blocking UARTs.
pub trait Uart {
    /// Sets the baud rate (8N1).
    fn uart_configure(&mut self, uart: UartId, baud: u32) -> Result<(), HalError> {
        let _ = (uart, baud);
        Err(HalError::Unsupported)
    }

    /// Queues as many bytes as fit in the transmit buffer and returns how many
    /// were taken (possibly 0). Never blocks.
    fn uart_write(&mut self, uart: UartId, bytes: &[u8]) -> Result<usize, HalError> {
        let _ = (uart, bytes);
        Err(HalError::Unsupported)
    }

    /// Copies already-received bytes into `buf` and returns the count
    /// (possibly 0). Never blocks. While listening, received bytes are
    /// delivered as events instead and this returns only bytes that arrived
    /// before listening started.
    fn uart_read(&mut self, uart: UartId, buf: &mut [u8]) -> Result<usize, HalError> {
        let _ = (uart, buf);
        Err(HalError::Unsupported)
    }

    /// When `enable`, each received byte pushes [`EventKind::UartRx`] with
    /// source [`SourceId::uart(uart)`](crate::SourceId::uart).
    ///
    /// Disabling removes this UART's queued `UartRx` events; their bytes are
    /// discarded (they were already handed to the event path).
    ///
    /// [`EventKind::UartRx`]: crate::EventKind::UartRx
    fn uart_listen(&mut self, uart: UartId, enable: bool) -> Result<(), HalError> {
        let _ = (uart, enable);
        Err(HalError::Unsupported)
    }
}

/// 32-bit memory-mapped register access, the backend of `repr('MMIO')`.
///
/// The trait is safe: implementations validate `addr` (an allow-list on the
/// board, a simulated register map on the host) and return
/// [`HalError::BadAddress`] rather than faulting.
pub trait Mmio {
    /// Reads the 32-bit register at `addr` (must be 4-byte aligned).
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        let _ = addr;
        Err(HalError::Unsupported)
    }

    /// Writes the 32-bit register at `addr` (must be 4-byte aligned).
    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        let _ = (addr, value);
        Err(HalError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Bare;
    impl Pins for Bare {}
    impl Timers for Bare {}
    impl Uart for Bare {}
    impl Mmio for Bare {}

    #[test]
    fn defaults_report_unsupported() {
        let mut b = Bare;
        assert_eq!(
            b.pin_configure(0, PinMode::Output, Pull::None),
            Err(HalError::Unsupported)
        );
        assert_eq!(b.pin_set(0, true), Err(HalError::Unsupported));
        assert_eq!(b.pin_read(0), Err(HalError::Unsupported));
        assert_eq!(b.pin_toggle(0), Err(HalError::Unsupported));
        assert_eq!(b.pin_listen(0, Edges::BOTH), Err(HalError::Unsupported));
        assert_eq!(b.timer_slots(), 0);
        assert_eq!(b.timer_start(0, 1, 0), Err(HalError::Unsupported));
        assert_eq!(b.timer_cancel(0), Err(HalError::Unsupported));
        assert_eq!(b.uart_configure(0, 115_200), Err(HalError::Unsupported));
        assert_eq!(b.uart_write(0, b"x"), Err(HalError::Unsupported));
        assert_eq!(b.uart_read(0, &mut [0; 1]), Err(HalError::Unsupported));
        assert_eq!(b.uart_listen(0, true), Err(HalError::Unsupported));
        assert_eq!(b.mmio_read32(0), Err(HalError::Unsupported));
        assert_eq!(b.mmio_write32(0, 0), Err(HalError::Unsupported));
    }

    #[test]
    fn edges_bitset() {
        assert!(Edges::NONE.is_empty());
        assert!(Edges::BOTH.contains(Edges::RISING));
        assert!(Edges::BOTH.contains(Edges::NONE));
        assert!(!Edges::FALLING.contains(Edges::BOTH));
        assert_eq!(Edges::from_bits(0xFF), Edges::BOTH);
        assert_eq!(Edges::RISING.bits(), 1);
    }
}
