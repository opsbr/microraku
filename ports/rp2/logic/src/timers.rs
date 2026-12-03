//! [`TimerTable`]: the schedule behind `hal::Timers`.
//!
//! Semantics are `hal-fake`'s (ADR 0005), which the QEMU port also follows,
//! because the host's output is the reference:
//!
//! - ids `0..N`; `start(id, delay, period)` replaces whatever that id was
//!   doing; delay 0 fires at once; period 0 is a one-shot;
//! - periodic timers keep an **absolute** schedule (`start + delay +
//!   k * period`), so time spent in `whenever` bodies never accumulates as
//!   drift;
//! - every firing is a `TimerFired` event stamped with its *scheduled* time
//!   (what an ISR would stamp on entry), in time order, ties in id order;
//! - a periodic timer whose next firing would pass the end of the 64-bit
//!   clock stops.
//!
//! The firmware keeps one table in a `critical_section::Mutex` and fires
//! it from an Embassy task that sleeps until [`TimerTable::next_due`] with
//! `embassy_time::Timer::at` (the RP2350's TIMER0 alarm interrupt).

use hal::{Event, EventKind, HalError, SourceId, TimerId};

#[derive(Clone, Copy)]
struct Soft {
    /// Next firing, HAL microseconds.
    next_us: u64,
    /// 0: one-shot.
    period_us: u64,
}

/// `N` HAL timers.
pub struct TimerTable<const N: usize> {
    slots: [Option<Soft>; N],
}

impl<const N: usize> Default for TimerTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TimerTable<N> {
    /// Every timer stopped.
    pub const fn new() -> Self {
        TimerTable { slots: [None; N] }
    }

    /// Number of timer ids (`Timers::timer_slots`).
    pub const fn slots(&self) -> u16 {
        N as u16
    }

    fn slot(id: TimerId) -> Result<usize, HalError> {
        let i = usize::from(id);
        if i < N {
            Ok(i)
        } else {
            Err(HalError::InvalidTimer)
        }
    }

    /// `Timers::timer_start` at HAL time `now_us`. The caller removes the
    /// timer's queued events (ADR 0005, "No stale events").
    pub fn start(
        &mut self,
        id: TimerId,
        now_us: u64,
        delay_us: u64,
        period_us: u64,
    ) -> Result<(), HalError> {
        let i = Self::slot(id)?;
        let next_us = now_us
            .checked_add(delay_us)
            .ok_or(HalError::InvalidConfig)?;
        self.slots[i] = Some(Soft { next_us, period_us });
        Ok(())
    }

    /// `Timers::timer_cancel`: whether the timer was running. The caller
    /// removes its queued events.
    pub fn cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        let i = Self::slot(id)?;
        Ok(self.slots[i].take().is_some())
    }

    /// Stops every timer.
    pub fn clear(&mut self) {
        self.slots = [None; N];
    }

    /// True while some timer runs.
    pub fn any_running(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    /// The earliest scheduled firing.
    pub fn next_due(&self) -> Option<u64> {
        self.slots.iter().flatten().map(|t| t.next_us).min()
    }

    /// The earliest firing due at `now_us`, ties in id order.
    fn earliest_due(&self, now_us: u64) -> Option<(usize, u64)> {
        let mut best: Option<(usize, u64)> = None;
        for (i, t) in self.slots.iter().enumerate() {
            if let Some(t) = t {
                if t.next_us <= now_us && best.is_none_or(|(_, b)| t.next_us < b) {
                    best = Some((i, t.next_us));
                }
            }
        }
        best
    }

    /// Fires every firing due at `now_us`, in time order (ties in id
    /// order), as `TimerFired` events stamped with their scheduled times,
    /// and returns how many were offered to `push`.
    ///
    /// `push` returns false when the event queue rejected the event (it
    /// was full and counted the drop). A periodic timer then skips its
    /// remaining missed firings and resumes on its schedule after `now_us`:
    /// a board that comes back from a long pause (a collection, a flash
    /// erase) never loops through thousands of missed firings of a fast
    /// timer while interrupts are masked. Without a rejection every missed
    /// firing is delivered, as on the host.
    pub fn fire_due(&mut self, now_us: u64, mut push: impl FnMut(Event) -> bool) -> u32 {
        let mut fired = 0u32;
        while let Some((i, at)) = self.earliest_due(now_us) {
            let Some(t) = self.slots[i] else { break };
            let source = SourceId::timer(i as u16);
            let accepted = push(Event::new(source, EventKind::TimerFired, at));
            fired = fired.saturating_add(1);
            self.slots[i] = if t.period_us == 0 {
                None
            } else {
                match at.checked_add(t.period_us) {
                    None => None,
                    Some(next) if accepted || next > now_us => Some(Soft { next_us: next, ..t }),
                    Some(next) => {
                        // Skip to the first firing after `now_us`.
                        let behind = (now_us - next) / t.period_us + 1;
                        behind
                            .checked_mul(t.period_us)
                            .and_then(|d| next.checked_add(d))
                            .map(|next_us| Soft { next_us, ..t })
                    }
                }
            };
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn fire<const N: usize>(t: &mut TimerTable<N>, now: u64) -> Vec<(u16, u64)> {
        let mut v = Vec::new();
        t.fire_due(now, |e| {
            assert_eq!(e.kind, EventKind::TimerFired);
            v.push((e.source.index(), e.timestamp_us));
            true
        });
        v
    }

    #[test]
    fn one_shot_fires_once_at_its_time() {
        let mut t = TimerTable::<4>::new();
        t.start(1, 100, 50, 0).unwrap();
        assert_eq!(t.next_due(), Some(150));
        assert!(fire(&mut t, 149).is_empty());
        assert_eq!(fire(&mut t, 160), [(1, 150)]);
        assert_eq!(t.next_due(), None);
        assert!(!t.any_running());
    }

    #[test]
    fn delay_zero_fires_at_once() {
        let mut t = TimerTable::<2>::new();
        t.start(0, 1000, 0, 500).unwrap();
        assert_eq!(fire(&mut t, 1000), [(0, 1000)]);
        assert_eq!(t.next_due(), Some(1500));
    }

    #[test]
    fn periodic_keeps_an_absolute_schedule_when_late() {
        let mut t = TimerTable::<2>::new();
        t.start(0, 0, 100, 100).unwrap();
        // Woken 250 us late: every missed firing, at its scheduled time.
        assert_eq!(fire(&mut t, 350), [(0, 100), (0, 200), (0, 300)]);
        assert_eq!(t.next_due(), Some(400));
    }

    #[test]
    fn time_order_with_ties_in_id_order() {
        let mut t = TimerTable::<3>::new();
        t.start(2, 0, 10, 0).unwrap();
        t.start(0, 0, 20, 0).unwrap();
        t.start(1, 0, 10, 10).unwrap();
        assert_eq!(fire(&mut t, 20), [(1, 10), (2, 10), (0, 20), (1, 20)]);
    }

    #[test]
    fn restart_and_cancel() {
        let mut t = TimerTable::<2>::new();
        t.start(0, 0, 10, 0).unwrap();
        t.start(0, 5, 100, 0).unwrap();
        assert!(fire(&mut t, 50).is_empty());
        assert!(t.cancel(0).unwrap());
        assert!(!t.cancel(0).unwrap());
        assert!(fire(&mut t, 1000).is_empty());
    }

    #[test]
    fn bad_ids_and_overflow() {
        let mut t = TimerTable::<2>::new();
        assert_eq!(t.start(2, 0, 1, 0), Err(HalError::InvalidTimer));
        assert_eq!(t.cancel(9), Err(HalError::InvalidTimer));
        assert_eq!(t.start(0, u64::MAX, 1, 0), Err(HalError::InvalidConfig));
        assert_eq!(t.slots(), 2);
    }

    #[test]
    fn periodic_stops_at_the_end_of_time() {
        let mut t = TimerTable::<1>::new();
        t.start(0, u64::MAX - 10, 5, 100).unwrap();
        assert_eq!(fire(&mut t, u64::MAX), [(0, u64::MAX - 5)]);
        assert!(!t.any_running());
    }

    #[test]
    fn a_full_queue_makes_a_fast_timer_skip_ahead() {
        let mut t = TimerTable::<1>::new();
        t.start(0, 0, 1, 1).unwrap();
        // 1 us period, woken 1 s late, the queue takes 3 events.
        let mut taken = 0;
        let offered = t.fire_due(1_000_000, |_| {
            taken += 1;
            taken <= 3
        });
        assert_eq!(offered, 4);
        assert_eq!(t.next_due(), Some(1_000_001));
    }

    #[test]
    fn clear_stops_everything() {
        let mut t = TimerTable::<3>::new();
        t.start(0, 0, 1, 1).unwrap();
        t.start(2, 0, 1, 0).unwrap();
        t.clear();
        assert_eq!(t.next_due(), None);
    }
}
