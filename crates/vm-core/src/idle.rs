//! Idle-time GC work (ADR 0015 D5): what [`Vm::idle`] does while every
//! coroutine waits.
//!
//! When [`Vm::run`] returns [`Status::NeedsEvent`](crate::Status), every
//! port calls `vm.idle(hal)` before `hal.wait_for_event(vm.next_deadline())`;
//! when it returns true something became runnable and the port runs
//! instead of waiting. The policy lives here, so all ports share it:
//!
//! 1. **Stop at once when work is pending.** The HAL has no
//!    non-destructive "event pending" query, so `idle` drains it
//!    ([`Vm::poll_hal`]) before each step and stops when the run queue is
//!    not empty.
//! 2. **Sweep.** A pending lazy sweep (ADR 0015 D4) is finished a chunk at
//!    a time, checking as in 1 between chunks. Always on: the sweep is
//!    owed anyway.
//! 3. **Collect** only when `GC::idle` is on, no sweep is pending, and
//!    * the net allocation since the last collection is at least ¾ of what
//!      the last completed sweep left free (near exhaustion: at most about
//!      1.33× the collections exhaustion alone would make), and
//!    * the time to the next deadline (the scheduler's timers and the HAL
//!      timers of `Supply.interval`, [`Vm::next_hal_due`]) is at least
//!      max(10 ms, 2 × the predicted pause); no deadline at all is
//!      unbounded slack. The prediction is the longest of the last four
//!      pauses, or with none yet the bytes in use × the port's mark rate
//!      ([`Vm::gc_mark_ns_per_byte`]). Espruino's rule: collect at idle only
//!      with a spare 10 ms before the next timer.
//!
//!    A collection that outlasts its slack counts as an overrun
//!    (`gc-idle-overruns`); an edge that arrives during it waits for it.

use hal::Hal;

use crate::gctrace::GcKind;
use crate::vm::Vm;

/// The least slack an idle collection needs, in µs.
pub const IDLE_MIN_SLACK_US: u64 = 10_000;

/// Whether idle collection is on in a new VM (`GC::idle`); decided by the
/// board A/B of ADR 0015 D5 (status notes).
pub const IDLE_COLLECT_DEFAULT: bool = false;

impl Vm {
    /// Idle-time GC work while every coroutine waits (see the module
    /// documentation). Returns true when a coroutine became runnable: the
    /// port then runs the VM instead of waiting.
    pub fn idle(&mut self, hal: &mut dyn Hal) -> bool {
        // The incremental prototype (ADR 0015 D8): a marking in progress
        // goes on at idle first; its sweep follows below.
        #[cfg(feature = "incremental")]
        if self.idle_increments(hal) {
            return true;
        }
        if self.idle_sweep(hal) {
            return true;
        }
        if !self.gc_idle.on {
            return false;
        }
        let Some(slack) = self.idle_slack(hal) else {
            return false;
        };
        let t0 = hal.now_us();
        self.collect_as(GcKind::Idle);
        self.gc_idle.runs = self.gc_idle.runs.saturating_add(1);
        if hal.now_us().saturating_sub(t0) > slack {
            self.gc_idle.overruns = self.gc_idle.overruns.saturating_add(1);
        }
        // The collection left its sweep pending: sweep it here too.
        self.idle_sweep(hal)
    }

    /// Steps 1 and 2: polls, then sweeps chunks until the sweep is done or
    /// something became runnable (true). Logs one interval of kind
    /// [`GcKind::Sweep`] for the chunks run.
    fn idle_sweep(&mut self, hal: &mut dyn Hal) -> bool {
        let clock = self.pause_clock.map(|c| c.now);
        let mut first = None;
        let mut last = 0;
        let runnable = loop {
            self.poll_hal(hal);
            if !self.run_head.is_empty() {
                break true;
            }
            if !self.heap.sweep_pending() {
                break false;
            }
            let t = clock.map_or(0, |f| f());
            first.get_or_insert(t);
            self.heap.sweep_chunk();
            self.gc_idle.sweep_chunks = self.gc_idle.sweep_chunks.saturating_add(1);
            last = clock.map_or(0, |f| f());
        };
        if let Some(start) = first {
            self.log_interval(start, last, GcKind::Sweep);
        }
        runnable
    }

    /// Step 3's conditions: near exhaustion and enough slack. Returns the
    /// slack (µs; `u64::MAX` when nothing is due) when a collection may
    /// run.
    fn idle_slack(&self, hal: &mut dyn Hal) -> Option<u64> {
        let hs = self.heap.stats();
        if hs.sweep_pending {
            return None;
        }
        let free_last = hs.limit.saturating_sub(hs.live_last) as u64;
        if hs.allocated_since_gc.saturating_mul(4) < free_last.saturating_mul(3) {
            return None;
        }
        let due = match (self.next_deadline(), self.next_hal_due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let slack = match due {
            Some(d) => d.saturating_sub(hal.now_us()),
            None => u64::MAX,
        };
        let need = IDLE_MIN_SLACK_US.max(2 * u64::from(self.predicted_pause_us()));
        (slack >= need).then_some(slack)
    }

    /// The pause an idle collection is expected to take, in µs: the
    /// longest of the last four, or before any the bytes in use at the
    /// port's mark rate.
    pub fn predicted_pause_us(&self) -> u32 {
        let longest = self.gc_idle.recent.iter().copied().max().unwrap_or(0);
        if longest > 0 {
            return self.ticks_to_us(longest.into());
        }
        let ns = self.heap.used() as u64 * u64::from(self.gc_mark_ns_per_byte);
        (ns / 1000).min(u64::from(u32::MAX)) as u32
    }

    /// Idle collection on or off (`GC::idle`).
    pub fn set_gc_idle(&mut self, on: bool) {
        self.gc_idle.on = on;
    }

    /// The idle-time record: switch, collections, overruns, sweep chunks.
    pub fn gc_idle(&self) -> crate::gctrace::GcIdle {
        self.gc_idle
    }
}
