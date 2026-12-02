//! The synchronous, VM-facing hardware abstraction layer of microraku.
//!
//! The VM holds one `&mut dyn Hal` and calls it synchronously: non-blocking
//! peripheral calls (set a pin, start a timer, write a UART) plus
//! [`Events::poll_event`] to drain the event queue and
//! [`Events::wait_for_event`] to sleep until something happens. Nothing here
//! is async; ports bridge to Embassy or a C SDK behind this interface (see
//! `docs/adr/0005-hal-and-event-queue.md`).
//!
//! * [`Hal`] combines [`Clock`], [`Pins`], [`Timers`], [`Uart`], [`Mmio`],
//!   [`Console`] and [`Events`]; it is object safe and implemented for every
//!   type that implements all of them.
//! * Optional peripherals default to [`HalError::Unsupported`], so a port
//!   implements only what its board has.
//! * [`EventRing`] is the interrupt-safe queue ISRs push into, synchronised
//!   with `critical-section` only (no atomic CAS), with per-source overflow
//!   counters and purging of stale events.
//! * Reconfiguring a source removes its stale queued events (see "Stale
//!   events" on [`Events`]), so the scheduler never needs to filter them.
//! * [`LineReader`] assembles console input into REPL lines.
//!
//! # Example: a minimal port
//!
//! ```
//! use hal::*;
//!
//! static QUEUE: EventRing<32> = EventRing::new();
//!
//! struct Board { ticks: u64, out: [u8; 64], out_len: usize }
//!
//! impl Clock for Board {
//!     fn now_us(&self) -> u64 { self.ticks }
//! }
//! impl Pins for Board {}   // no GPIO on this board: all Unsupported
//! impl Timers for Board {}
//! impl Uart for Board {}
//! impl Mmio for Board {}
//! impl Console for Board {
//!     fn console_write(&mut self, bytes: &[u8]) {
//!         let n = bytes.len().min(self.out.len() - self.out_len);
//!         self.out[self.out_len..self.out_len + n].copy_from_slice(&bytes[..n]);
//!         self.out_len += n;
//!     }
//! }
//! impl Events for Board {
//!     fn poll_event(&mut self) -> Option<Event> { QUEUE.pop() }
//!     fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
//!         loop {
//!             if deadline_us.is_some_and(|d| self.now_us() >= d) {
//!                 return if QUEUE.is_empty() { Wake::Deadline } else { Wake::Event };
//!             }
//!             // Check the queue and sleep in ONE critical section, so an ISR
//!             // push between the two cannot be missed (see
//!             // `Events::wait_for_event`). Never `if QUEUE.is_empty() { wfi() }`.
//!             let pending = critical_section::with(|cs| {
//!                 let empty = QUEUE.is_empty_in(cs);
//!                 if empty {
//!                     self.ticks += 1; // a real board executes WFI here
//!                 }
//!                 !empty
//!             });
//!             if pending { return Wake::Event; }
//!         }
//!     }
//!     fn events_dropped(&self, source: SourceId) -> u32 { QUEUE.dropped(source) }
//!     fn events_dropped_untracked(&self) -> u32 { QUEUE.dropped_untracked() }
//! }
//!
//! // The VM side only sees `dyn Hal`.
//! fn vm_step(hal: &mut dyn Hal) {
//!     hal.console_write_str("ok 1\n");
//!     assert!(hal.pin_set(25, true) == Err(HalError::Unsupported));
//!     assert!(hal.wait_for_event(Some(10)) == Wake::Deadline);
//! }
//!
//! let mut board = Board { ticks: 0, out: [0; 64], out_len: 0 };
//! vm_step(&mut board);
//! assert_eq!(&board.out[..board.out_len], b"ok 1\n");
//! ```
#![no_std]

mod console;
mod error;
mod event;
mod periph;
mod ring;

pub use console::{Console, LineReader};
pub use error::HalError;
pub use event::{Event, EventKind, Events, SourceId, SourceKind, Wake};
pub use periph::{Clock, Edges, Mmio, PinId, PinMode, Pins, Pull, TimerId, Timers, Uart, UartId};
pub use ring::EventRing;

/// Everything the VM needs from a board, as one object-safe trait.
///
/// Implemented automatically for any type implementing all the parts. The VM
/// stores `&mut dyn Hal`; code that needs only one part (for example a
/// builtin that prints) can take `&mut dyn Console` and receive the `dyn Hal`
/// through trait upcasting.
pub trait Hal: Clock + Pins + Timers + Uart + Mmio + Console + Events {}

impl<T: Clock + Pins + Timers + Uart + Mmio + Console + Events + ?Sized> Hal for T {}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    /// A tiny HAL over an `EventRing`, used to check that the pieces compose.
    struct Mini {
        now: u64,
        queue: EventRing<4>,
        out: Vec<u8>,
        led: bool,
    }

    impl Clock for Mini {
        fn now_us(&self) -> u64 {
            self.now
        }
    }
    impl Pins for Mini {
        fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
            if pin != 25 {
                return Err(HalError::InvalidPin);
            }
            self.led = high;
            Ok(())
        }
    }
    impl Timers for Mini {}
    impl Uart for Mini {}
    impl Mmio for Mini {}
    impl Console for Mini {
        fn console_write(&mut self, bytes: &[u8]) {
            self.out.extend_from_slice(bytes);
        }
    }
    impl Events for Mini {
        fn poll_event(&mut self) -> Option<Event> {
            self.queue.pop()
        }
        fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
            if !self.queue.is_empty() {
                return Wake::Event;
            }
            match deadline_us {
                Some(d) => {
                    self.now = self.now.max(d);
                    Wake::Deadline
                }
                None => Wake::Exhausted,
            }
        }
        fn events_dropped(&self, source: SourceId) -> u32 {
            self.queue.dropped(source)
        }
    }

    fn say(console: &mut dyn Console, s: &str) {
        console.console_write_str(s);
        console.console_write(b"\n");
    }

    #[test]
    fn dyn_hal_dispatches_and_upcasts() {
        let mut m = Mini {
            now: 0,
            queue: EventRing::new(),
            out: Vec::new(),
            led: false,
        };
        let hal: &mut dyn Hal = &mut m;
        hal.pin_set(25, true).unwrap();
        assert_eq!(hal.pin_set(3, true), Err(HalError::InvalidPin));
        say(hal, "hello");
        assert_eq!(hal.wait_for_event(Some(500)), Wake::Deadline);
        assert_eq!(hal.now_us(), 500);
        assert_eq!(hal.wait_for_event(None), Wake::Exhausted);
        assert_eq!(hal.poll_event(), None);
        assert!(m.led);
        assert_eq!(m.out, b"hello\n");

        let src = SourceId::pin(15);
        for t in 0..6 {
            m.queue.push(Event::new(src, EventKind::PinFalling, t));
        }
        let hal: &mut dyn Hal = &mut m;
        assert_eq!(hal.wait_for_event(None), Wake::Event);
        assert_eq!(hal.events_dropped(src), 2);
        let mut n = 0;
        while hal.poll_event().is_some() {
            n += 1;
        }
        assert_eq!(n, 4);
    }
}
