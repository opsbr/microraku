//! [`EventRing`]: the interrupt-safe, fixed-size event queue.

use core::cell::Cell;

use critical_section::{CriticalSection, Mutex};

use crate::event::{Event, SourceId};

/// A fixed-size FIFO of [`Event`]s that interrupt handlers push into and the
/// main loop drains.
///
/// * Synchronises only through [`critical_section`], never atomic
///   compare-and-swap, so it works on cores without CAS (riscv32imc,
///   ESP32-C3) as well as on multi-core chips whose `critical-section`
///   implementation takes a hardware spinlock (RP2350).
/// * Never allocates; `new` is `const`, so a ring can live in a `static`.
/// * When full, the *new* event is dropped and a per-source overflow counter
///   increments ([`dropped`](Self::dropped), Raku `$button.dropped`). Up to
///   `S` distinct sources get their own counter, either reserved in advance
///   with [`track`](Self::track) or claimed on their first drop; drops from
///   further sources are counted in
///   [`dropped_untracked`](Self::dropped_untracked).
/// * [`set_limit`](Self::set_limit) lowers the usable capacity at run time,
///   so a test can provoke overflow with a small queue without a second ring
///   type (tier 1 runs `--event-queue 8` programs this way).
/// * [`purge`](Self::purge) / [`retain`](Self::retain) remove stale events of
///   a reconfigured source; the `*_in` variants (including
///   [`is_empty_in`](Self::is_empty_in) for a race-free sleep) work inside a
///   critical section the caller already holds.
///
/// RAM cost: `16 * N + 6 * S + ~16` bytes.
///
/// ```
/// use hal::{Event, EventKind, EventRing, SourceId};
///
/// static QUEUE: EventRing<2> = EventRing::new();
///
/// // In an ISR:
/// let button = SourceId::pin(15);
/// for t in [100, 200, 300] {
///     QUEUE.push(Event::new(button, EventKind::PinFalling, t));
/// }
///
/// // In the main loop:
/// assert_eq!(QUEUE.pop().map(|e| e.timestamp_us), Some(100));
/// assert_eq!(QUEUE.pop().map(|e| e.timestamp_us), Some(200));
/// assert!(QUEUE.pop().is_none());
/// assert_eq!(QUEUE.dropped(button), 1); // the event at t=300
/// ```
pub struct EventRing<const N: usize, const S: usize = 8> {
    inner: Mutex<Inner<N, S>>,
}

struct Inner<const N: usize, const S: usize> {
    slots: [Cell<Event>; N],
    /// Index of the oldest event.
    head: Cell<usize>,
    /// Number of queued events.
    len: Cell<usize>,
    /// Usable capacity, `1..=N` ([`EventRing::set_limit`]).
    limit: Cell<usize>,
    /// Sources with a drop counter; `SourceId::NONE` marks a free entry.
    drop_sources: [Cell<SourceId>; S],
    drop_counts: [Cell<u32>; S],
    /// Drops from sources that did not fit in the table.
    untracked: Cell<u32>,
}

impl<const N: usize, const S: usize> EventRing<N, S> {
    /// Creates an empty ring. Usable in `static` initialisers.
    pub const fn new() -> Self {
        const { assert!(N > 0, "EventRing capacity must be non-zero") };
        EventRing {
            inner: Mutex::new(Inner {
                slots: [const { Cell::new(Event::EMPTY) }; N],
                head: Cell::new(0),
                len: Cell::new(0),
                limit: Cell::new(N),
                drop_sources: [const { Cell::new(SourceId::NONE) }; S],
                drop_counts: [const { Cell::new(0) }; S],
                untracked: Cell::new(0),
            }),
        }
    }

    /// Maximum number of queued events: the storage size (see also
    /// [`limit`](Self::limit)).
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Sets how many events the ring holds before it drops, clamped to
    /// `1..=N`; `N` (the default) uses all the storage. Events already
    /// queued beyond a lowered limit stay queued; pushes are dropped (and
    /// counted) until the ring has drained below the limit. Meant for tests
    /// and runners that model a smaller queue (like `hal-fake`'s
    /// `queue_capacity`).
    ///
    /// ```
    /// use hal::{Event, EventKind, EventRing, SourceId};
    /// let ring: EventRing<8> = EventRing::new();
    /// ring.set_limit(2);
    /// let s = SourceId::pin(15);
    /// for t in 0..3 {
    ///     ring.push(Event::new(s, EventKind::PinFalling, t));
    /// }
    /// assert_eq!((ring.len(), ring.dropped(s)), (2, 1));
    /// ```
    pub fn set_limit(&self, limit: usize) {
        critical_section::with(|cs| self.inner.borrow(cs).limit.set(limit.clamp(1, N)));
    }

    /// The usable capacity set by [`set_limit`](Self::set_limit) (`N` by
    /// default).
    pub fn limit(&self) -> usize {
        critical_section::with(|cs| self.inner.borrow(cs).limit.get())
    }

    /// Enqueues `event`. Returns `false` (and counts the drop against
    /// `event.source`) when the ring is full. Safe to call from an ISR.
    pub fn push(&self, event: Event) -> bool {
        critical_section::with(|cs| self.push_in(cs, event))
    }

    /// [`push`](Self::push) for callers already inside a critical section.
    pub fn push_in(&self, cs: CriticalSection<'_>, event: Event) -> bool {
        let inner = self.inner.borrow(cs);
        let len = inner.len.get();
        if len >= inner.limit.get() {
            inner.count_drop(event.source);
            return false;
        }
        let tail = (inner.head.get() + len) % N;
        inner.slots[tail].set(event);
        inner.len.set(len + 1);
        true
    }

    /// Dequeues the oldest event, if any.
    pub fn pop(&self) -> Option<Event> {
        critical_section::with(|cs| self.pop_in(cs))
    }

    /// [`pop`](Self::pop) for callers already inside a critical section.
    pub fn pop_in(&self, cs: CriticalSection<'_>) -> Option<Event> {
        let inner = self.inner.borrow(cs);
        let len = inner.len.get();
        if len == 0 {
            return None;
        }
        let head = inner.head.get();
        let event = inner.slots[head].get();
        inner.head.set((head + 1) % N);
        inner.len.set(len - 1);
        Some(event)
    }

    /// Number of queued events.
    pub fn len(&self) -> usize {
        critical_section::with(|cs| self.len_in(cs))
    }

    /// [`len`](Self::len) for callers already inside a critical section.
    pub fn len_in(&self, cs: CriticalSection<'_>) -> usize {
        self.inner.borrow(cs).len.get()
    }

    /// `true` when no event is queued.
    ///
    /// Do not check this and then sleep in two steps: an ISR can push in
    /// between. Use [`is_empty_in`](Self::is_empty_in) and sleep inside the
    /// same critical section (see
    /// [`Events::wait_for_event`](crate::Events::wait_for_event)).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// [`is_empty`](Self::is_empty) for callers already inside a critical
    /// section, typically to decide whether to execute WFI in that section.
    pub fn is_empty_in(&self, cs: CriticalSection<'_>) -> bool {
        self.len_in(cs) == 0
    }

    /// Discards all queued events. Drop counters are kept.
    pub fn clear(&self) {
        critical_section::with(|cs| {
            let inner = self.inner.borrow(cs);
            inner.head.set(0);
            inner.len.set(0);
        })
    }

    /// Removes every queued event from `source`, keeping the order of the
    /// rest, and returns how many were removed. Ports call this when a source
    /// is reconfigured (see "Stale events" on [`Events`](crate::Events)).
    ///
    /// ```
    /// use hal::{Event, EventKind, EventRing, SourceId};
    /// let ring: EventRing<4> = EventRing::new();
    /// let (t, b) = (SourceId::timer(0), SourceId::pin(15));
    /// ring.push(Event::new(t, EventKind::TimerFired, 1));
    /// ring.push(Event::new(b, EventKind::PinFalling, 2));
    /// assert_eq!(ring.purge(t), 1); // timer 0 was cancelled
    /// assert!(ring.pop().map(|e| e.source) == Some(b));
    /// ```
    pub fn purge(&self, source: SourceId) -> usize {
        critical_section::with(|cs| self.purge_in(cs, source))
    }

    /// [`purge`](Self::purge) for callers already inside a critical section.
    pub fn purge_in(&self, cs: CriticalSection<'_>, source: SourceId) -> usize {
        self.retain_in(cs, |e| e.source != source)
    }

    /// Keeps only the queued events for which `keep` returns `true`,
    /// preserving their order, and returns how many were removed.
    ///
    /// Runs in one critical section of `O(N)` steps; `keep` must be short.
    pub fn retain(&self, keep: impl FnMut(&Event) -> bool) -> usize {
        critical_section::with(|cs| self.retain_in(cs, keep))
    }

    /// [`retain`](Self::retain) for callers already inside a critical section.
    pub fn retain_in(
        &self,
        cs: CriticalSection<'_>,
        mut keep: impl FnMut(&Event) -> bool,
    ) -> usize {
        let inner = self.inner.borrow(cs);
        let head = inner.head.get();
        let len = inner.len.get();
        let mut kept = 0;
        for i in 0..len {
            let event = inner.slots[(head + i) % N].get();
            if keep(&event) {
                // `kept <= i`, so this never overwrites an unread slot.
                inner.slots[(head + kept) % N].set(event);
                kept += 1;
            }
        }
        inner.len.set(kept);
        len - kept
    }

    /// Reserves a drop counter for `source`, so its drops are always counted
    /// exactly by [`dropped`](Self::dropped) even if many other sources
    /// overflow first. Ports call it when the VM subscribes to a source that
    /// Raku can query (`pin_listen`, `uart_listen`). Returns `false` if the
    /// table of `S` counters is full (or `source` is [`SourceId::NONE`]);
    /// calling it again for a tracked source is harmless.
    pub fn track(&self, source: SourceId) -> bool {
        critical_section::with(|cs| self.inner.borrow(cs).slot(source).is_some())
    }

    /// Events from `source` dropped so far because the ring was full.
    ///
    /// Exact for sources with a counter: those reserved with
    /// [`track`](Self::track) and the first `S` distinct sources to overflow.
    /// Other sources report 0; their drops are in
    /// [`dropped_untracked`](Self::dropped_untracked).
    pub fn dropped(&self, source: SourceId) -> u32 {
        critical_section::with(|cs| {
            let inner = self.inner.borrow(cs);
            match inner.find(source) {
                Some(i) => inner.drop_counts[i].get(),
                None => 0,
            }
        })
    }

    /// Drops from sources that did not get a counter of their own.
    pub fn dropped_untracked(&self) -> u32 {
        critical_section::with(|cs| self.inner.borrow(cs).untracked.get())
    }

    /// All drops, from every source (saturating).
    pub fn total_dropped(&self) -> u32 {
        critical_section::with(|cs| {
            let inner = self.inner.borrow(cs);
            inner
                .drop_counts
                .iter()
                .fold(inner.untracked.get(), |acc, c| acc.saturating_add(c.get()))
        })
    }

    /// Resets every drop counter and frees the counter table.
    pub fn reset_dropped(&self) {
        critical_section::with(|cs| {
            let inner = self.inner.borrow(cs);
            for (s, c) in inner.drop_sources.iter().zip(&inner.drop_counts) {
                s.set(SourceId::NONE);
                c.set(0);
            }
            inner.untracked.set(0);
        })
    }
}

impl<const N: usize, const S: usize> Default for EventRing<N, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize, const S: usize> Inner<N, S> {
    /// The counter slot of `source` (`NONE` never has one).
    fn find(&self, source: SourceId) -> Option<usize> {
        if source == SourceId::NONE {
            return None;
        }
        self.drop_sources.iter().position(|s| s.get() == source)
    }

    /// The counter slot of `source`, claiming a free one if needed.
    fn slot(&self, source: SourceId) -> Option<usize> {
        self.find(source).or_else(|| {
            if source == SourceId::NONE {
                return None;
            }
            let free = self
                .drop_sources
                .iter()
                .position(|s| s.get() == SourceId::NONE)?;
            self.drop_sources[free].set(source);
            Some(free)
        })
    }

    fn count_drop(&self, source: SourceId) {
        let counter = match self.slot(source) {
            Some(i) => &self.drop_counts[i],
            None => &self.untracked,
        };
        counter.set(counter.get().saturating_add(1));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::event::EventKind;
    use std::sync::Arc;
    use std::vec::Vec;

    fn ev(source: SourceId, t: u64) -> Event {
        Event::new(source, EventKind::TimerFired, t)
    }

    #[test]
    fn fifo_order_and_wraparound() {
        let ring: EventRing<3> = EventRing::new();
        let s = SourceId::timer(0);
        assert!(ring.is_empty());
        assert_eq!(ring.capacity(), 3);
        // Push/pop many times so head wraps several times.
        let mut next_out = 0;
        for t in 0..20u64 {
            assert!(ring.push(ev(s, t)));
            if t % 2 == 1 {
                assert_eq!(ring.pop().unwrap().timestamp_us, next_out);
                assert_eq!(ring.pop().unwrap().timestamp_us, next_out + 1);
                next_out += 2;
            }
        }
        assert!(ring.is_empty());
        assert_eq!(ring.pop(), None);
        assert_eq!(ring.total_dropped(), 0);
    }

    #[test]
    fn full_ring_drops_newest_and_counts_per_source() {
        let ring: EventRing<2> = EventRing::new();
        let a = SourceId::pin(15);
        let b = SourceId::uart(0);
        assert!(ring.push(ev(a, 1)));
        assert!(ring.push(ev(a, 2)));
        assert_eq!(ring.len(), 2);
        assert!(!ring.push(ev(a, 3)));
        assert!(!ring.push(ev(b, 4)));
        assert!(!ring.push(ev(b, 5)));
        assert_eq!(ring.dropped(a), 1);
        assert_eq!(ring.dropped(b), 2);
        assert_eq!(ring.dropped(SourceId::timer(9)), 0);
        assert_eq!(ring.total_dropped(), 3);
        // The oldest events survive.
        assert_eq!(ring.pop().unwrap().timestamp_us, 1);
        assert_eq!(ring.pop().unwrap().timestamp_us, 2);
        // Space again: pushes succeed and counters persist.
        assert!(ring.push(ev(a, 6)));
        assert_eq!(ring.dropped(a), 1);
    }

    #[test]
    fn counter_table_overflow_goes_to_untracked() {
        let ring: EventRing<1, 2> = EventRing::new();
        ring.push(ev(SourceId::pin(0), 0));
        for p in 1..=4 {
            ring.push(ev(SourceId::pin(p), 0));
        }
        assert_eq!(ring.dropped(SourceId::pin(1)), 1);
        assert_eq!(ring.dropped(SourceId::pin(2)), 1);
        assert_eq!(ring.dropped(SourceId::pin(3)), 0);
        assert_eq!(ring.dropped_untracked(), 2);
        assert_eq!(ring.total_dropped(), 4);
        // Tracked sources keep counting.
        ring.push(ev(SourceId::pin(1), 0));
        assert_eq!(ring.dropped(SourceId::pin(1)), 2);
    }

    #[test]
    fn zero_sized_counter_table_counts_everything_untracked() {
        let ring: EventRing<1, 0> = EventRing::new();
        ring.push(ev(SourceId::pin(0), 0));
        ring.push(ev(SourceId::pin(0), 0));
        assert_eq!(ring.dropped(SourceId::pin(0)), 0);
        assert_eq!(ring.dropped_untracked(), 1);
    }

    #[test]
    fn reset_and_clear() {
        let ring: EventRing<1> = EventRing::new();
        let s = SourceId::timer(1);
        ring.push(ev(s, 0));
        ring.push(ev(s, 1));
        assert_eq!(ring.dropped(s), 1);
        ring.clear();
        assert!(ring.is_empty());
        assert_eq!(ring.dropped(s), 1, "clear keeps counters");
        ring.reset_dropped();
        assert_eq!(ring.dropped(s), 0);
        assert_eq!(ring.total_dropped(), 0);
        assert!(ring.push(ev(s, 2)));
    }

    #[test]
    fn none_source_is_never_tracked() {
        let ring: EventRing<1> = EventRing::new();
        ring.push(ev(SourceId::NONE, 0));
        ring.push(ev(SourceId::NONE, 0));
        assert_eq!(ring.dropped(SourceId::NONE), 0);
        assert_eq!(ring.dropped_untracked(), 1);
    }

    #[test]
    fn push_in_and_pop_in_share_one_critical_section() {
        let ring: EventRing<4> = EventRing::new();
        let s = SourceId::custom(7);
        critical_section::with(|cs| {
            assert!(ring.push_in(cs, Event::new(s, EventKind::Custom(1), 10)));
            assert!(ring.push_in(cs, Event::new(s, EventKind::Custom(2), 11)));
            assert_eq!(ring.pop_in(cs).unwrap().kind, EventKind::Custom(1));
        });
        assert_eq!(ring.pop().unwrap().kind, EventKind::Custom(2));
    }

    #[test]
    fn len_in_and_is_empty_in_see_pushes_in_the_same_section() {
        let ring: EventRing<2> = EventRing::new();
        critical_section::with(|cs| {
            assert!(ring.is_empty_in(cs));
            assert_eq!(ring.len_in(cs), 0);
            ring.push_in(cs, ev(SourceId::pin(1), 0));
            assert!(!ring.is_empty_in(cs));
            assert_eq!(ring.len_in(cs), 1);
        });
        assert_eq!(ring.len(), 1);
    }

    fn drain(ring: &EventRing<4>) -> Vec<(SourceId, u64)> {
        core::iter::from_fn(|| ring.pop())
            .map(|e| (e.source, e.timestamp_us))
            .collect()
    }

    #[test]
    fn purge_removes_one_source_and_keeps_order_across_wraparound() {
        let ring: EventRing<4> = EventRing::new();
        let (a, b) = (SourceId::timer(0), SourceId::pin(15));
        // Move head to the middle so the live region wraps.
        ring.push(ev(a, 0));
        ring.push(ev(a, 0));
        ring.pop();
        ring.pop();
        for (s, t) in [(a, 1), (b, 2), (a, 3), (b, 4)] {
            assert!(ring.push(ev(s, t)));
        }
        assert_eq!(ring.purge(a), 2);
        assert_eq!(ring.len(), 2);
        // Space freed by the purge is reusable, after the survivors.
        assert!(ring.push(ev(a, 5)));
        assert!(ring.push(ev(b, 6)));
        assert!(!ring.push(ev(b, 7)));
        assert_eq!(drain(&ring), [(b, 2), (b, 4), (a, 5), (b, 6)]);
        assert_eq!(ring.purge(a), 0);
        assert_eq!(ring.dropped(b), 1, "purging does not count as dropping");
    }

    #[test]
    fn retain_in_filters_by_kind() {
        let ring: EventRing<4> = EventRing::new();
        let p = SourceId::pin(3);
        ring.push(Event::new(p, EventKind::PinRising, 1));
        ring.push(Event::new(p, EventKind::PinFalling, 2));
        ring.push(Event::new(p, EventKind::PinRising, 3));
        let removed =
            critical_section::with(|cs| ring.retain_in(cs, |e| e.kind != EventKind::PinRising));
        assert_eq!(removed, 2);
        assert_eq!(drain(&ring), [(p, 2)]);
        assert_eq!(ring.retain(|_| false), 0);
    }

    #[test]
    fn tracked_sources_keep_exact_counts_when_the_table_fills() {
        // One counter, reserved for the button before a timer overflows.
        let ring: EventRing<1, 1> = EventRing::new();
        let button = SourceId::pin(15);
        assert!(ring.track(button));
        assert!(ring.track(button), "tracking twice is harmless");
        assert!(!ring.track(SourceId::uart(0)), "table full");
        assert!(!ring.track(SourceId::NONE));
        ring.push(ev(SourceId::timer(0), 0));
        ring.push(ev(SourceId::timer(1), 0));
        ring.push(ev(button, 0));
        assert_eq!(ring.dropped(button), 1);
        assert_eq!(ring.dropped(SourceId::timer(1)), 0);
        assert_eq!(ring.dropped_untracked(), 1);
    }

    #[test]
    fn a_lowered_limit_drops_early_and_can_be_restored() {
        let ring: EventRing<4> = EventRing::new();
        let s = SourceId::pin(15);
        assert_eq!(ring.limit(), 4);
        ring.set_limit(2);
        assert_eq!(ring.limit(), 2);
        assert!(ring.push(ev(s, 1)));
        assert!(ring.push(ev(s, 2)));
        assert!(!ring.push(ev(s, 3)));
        assert_eq!(ring.dropped(s), 1);
        // Lowering below the queued count keeps what is queued.
        ring.set_limit(1);
        assert_eq!(ring.len(), 2);
        assert!(!ring.push(ev(s, 4)));
        assert_eq!(ring.pop().unwrap().timestamp_us, 1);
        assert!(!ring.push(ev(s, 5)), "still at the limit");
        ring.set_limit(0);
        assert_eq!(ring.limit(), 1, "clamped to at least one");
        ring.set_limit(99);
        assert_eq!(ring.limit(), 4, "clamped to the storage");
        for t in 6..9 {
            assert!(ring.push(ev(s, t)));
        }
        assert!(!ring.push(ev(s, 9)));
        assert_eq!(ring.dropped(s), 4);
    }

    #[test]
    fn works_in_a_static() {
        static RING: EventRing<4> = EventRing::new();
        RING.push(ev(SourceId::pin(2), 5));
        assert_eq!(RING.pop().unwrap().source, SourceId::pin(2));
    }

    #[test]
    fn concurrent_producers_lose_nothing_but_overflow() {
        // Producers on other threads stand in for ISRs; the std
        // critical-section impl serialises them like interrupt masking would.
        const PER_THREAD: u64 = 500;
        let ring: Arc<EventRing<64>> = Arc::new(EventRing::new());
        let threads: Vec<_> = (0..4u16)
            .map(|p| {
                let ring = Arc::clone(&ring);
                std::thread::spawn(move || {
                    for t in 0..PER_THREAD {
                        ring.push(ev(SourceId::pin(p), t));
                    }
                })
            })
            .collect();
        let mut seen = [0u64; 4];
        let mut last = [None::<u64>; 4];
        let mut done = false;
        while !done {
            done = threads.iter().all(std::thread::JoinHandle::is_finished);
            while let Some(e) = ring.pop() {
                let p = e.source.index() as usize;
                // Per-producer order is preserved.
                if let Some(prev) = last[p] {
                    assert!(e.timestamp_us > prev);
                }
                last[p] = Some(e.timestamp_us);
                seen[p] += 1;
            }
        }
        for t in threads {
            t.join().unwrap();
        }
        for p in 0..4u16 {
            let dropped = u64::from(ring.dropped(SourceId::pin(p)));
            assert_eq!(seen[p as usize] + dropped, PER_THREAD);
        }
    }
}
