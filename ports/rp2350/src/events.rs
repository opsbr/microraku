//! The event queue: interrupt-level producers (the timer task, the pin
//! edge tasks) push, the VM drains through `hal::Events::poll_event`
//! (ADR 0005). Pushing never allocates and never runs Raku code.

use critical_section::CriticalSection;
use hal::{Edges, EventKind, EventRing, PinId, SourceId};
use rp2350_logic::pins::PinEvents;

/// Capacity of the queue, as on tier 1 and in `hal-fake`.
pub const QUEUE_CAPACITY: usize = 32;

/// The board's event queue.
pub static EVENTS: EventRing<QUEUE_CAPACITY> = EventRing::new();

/// [`PinEvents`] over [`EVENTS`] inside a critical section the caller
/// already holds.
pub struct InCs<'cs>(pub CriticalSection<'cs>);

impl PinEvents for InCs<'_> {
    fn purge(&mut self, source: SourceId) {
        EVENTS.purge_in(self.0, source);
    }

    fn retain_edges(&mut self, pin: PinId, edges: Edges) {
        let source = SourceId::pin(pin);
        EVENTS.retain_in(self.0, |e| {
            e.source != source
                || match e.kind {
                    EventKind::PinRising => edges.contains(Edges::RISING),
                    EventKind::PinFalling => edges.contains(Edges::FALLING),
                    _ => false,
                }
        });
    }

    fn track(&mut self, source: SourceId) {
        // Takes its own (nested) critical section; embassy-rp's
        // implementation is re-entrant.
        EVENTS.track(source);
    }
}
