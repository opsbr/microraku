//! [`EdgeBudget`]: how often the pin edge tasks may re-arm, all pins
//! together, so a fast signal on a listened pin cannot starve the VM.
//!
//! Every edge interrupt wakes a pin's edge task in the interrupt executor,
//! which runs before anything in thread mode (the VM, the tether server,
//! the watchdog feed). Re-arming right away lets the next edge interrupt
//! again: a listened pin driven at 1 MHz (a PWM slice routed to it through
//! `repr('MMIO')` is enough, no wires) kept the CPU in interrupts until the
//! watchdog reset the board. So the tasks share one budget: up to [`BURST`]
//! wake-ups at once, then one per [`INTERVAL_US`] on average (a generic
//! cell rate algorithm). A task over budget sleeps until its slot before
//! re-arming; edges in the meantime stay in the pin's latch and merge
//! (the latch holds one rising and one falling edge, and `edges_since`
//! reports the level), as two edges before the task runs always did.
//!
//! The budget is far above what the event path can use: a VM `.edges`
//! body costs about 0.8 ms on a Pico 2 and the event ring holds 32 events,
//! so at 20,000 wake-ups per second the ring is full long before the
//! budget matters, and only a storm is slowed down.

/// Average spacing of edge-task wake-ups once the burst is spent (µs).
pub const INTERVAL_US: u64 = 50;

/// Wake-ups allowed back to back before the spacing applies.
pub const BURST: u64 = 64;

/// The shared re-arm budget of the edge tasks (see the module docs). Its
/// times are microseconds since boot: the HAL clock restarts at 0 with
/// every program, which would leave a budget spent by an earlier program
/// in the future.
#[derive(Clone, Copy, Debug, Default)]
pub struct EdgeBudget {
    /// The theoretical arrival time of the next wake-up (µs).
    tat: u64,
}

impl EdgeBudget {
    /// A full budget.
    pub const fn new() -> EdgeBudget {
        EdgeBudget { tat: 0 }
    }

    /// Takes one wake-up at time `now_us`: `0` if the task may re-arm at
    /// once, else how many µs it must wait first. A waiting task's slot is
    /// reserved, so tasks that wait together re-arm one interval apart.
    pub fn take(&mut self, now_us: u64) -> u64 {
        let tolerance = (BURST - 1) * INTERVAL_US;
        let t = self.tat.max(now_us);
        self.tat = t + INTERVAL_US;
        (t - now_us).saturating_sub(tolerance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_passes_then_wake_ups_are_spaced() {
        let mut b = EdgeBudget::new();
        let now = 1_000_000;
        for _ in 0..BURST {
            assert_eq!(b.take(now), 0);
        }
        // Over budget at the same instant: each next one waits one more
        // interval.
        assert_eq!(b.take(now), INTERVAL_US);
        assert_eq!(b.take(now), 2 * INTERVAL_US);
    }

    #[test]
    fn a_slow_signal_never_waits() {
        // 100 Hz PWM (both edges) and a 40-edge flood made by pull flips
        // 89 µs apart (t/hw/edges.raku) stay inside the budget.
        let mut b = EdgeBudget::new();
        for i in 0..1000u64 {
            assert_eq!(b.take(5_000 + i * 5_000), 0);
        }
        let mut b = EdgeBudget::new();
        for i in 0..40u64 {
            assert_eq!(b.take(10_000 + i * 89), 0);
        }
    }

    #[test]
    fn a_storm_is_held_to_the_average_rate() {
        // A wake-up every µs (a 1 MHz signal): after the burst, the time
        // taken over N wake-ups is N intervals.
        let mut b = EdgeBudget::new();
        let mut now = 0u64;
        let n = 10_000;
        for _ in 0..n {
            now += 1 + b.take(now);
        }
        let expected = (n - BURST) * INTERVAL_US;
        assert!(now >= expected && now <= expected + n, "{now}");
    }

    #[test]
    fn the_budget_refills_while_idle() {
        let mut b = EdgeBudget::new();
        for _ in 0..2 * BURST {
            b.take(0);
        }
        assert!(b.take(0) > 0);
        // Long enough idle: a full burst again.
        let later = 1_000_000;
        for _ in 0..BURST {
            assert_eq!(b.take(later), 0);
        }
    }
}
