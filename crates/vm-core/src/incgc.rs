//! The VM side of the incremental SATB marking prototype (ADR 0015 D8;
//! the `incremental` feature, tier 1 and the host only, never in firmware
//! in M7): the root snapshot, allocation assists, idle increments, their
//! timing and the GC-stress run with an increment at every allocation.
//!
//! The heap side (barrier, allocate-black, increments, pacing) is
//! `gc::Heap::inc_*`. The VM adds what needs its roots or its clock:
//!
//! * **Snapshot** ([`GcKind::MarkStart`]): `Heap::inc_start`, then every
//!   Rust-side root shaded (`for_each_root!`, the list a stop-the-world
//!   collection marks). Rust code holds no unrooted values where a step
//!   runs: at allocations and in the scheduler's idle hook, as for any
//!   collection.
//! * **Assists** ([`GcKind::Assist`]): an allocation the heap stops
//!   (`AllocError::Incremental`) runs one increment of
//!   `Heap::inc_assist_budget` words, then retries.
//! * **Idle increments** ([`GcKind::Increment`]): [`Vm::idle`] runs
//!   quantum-sized increments while nothing is runnable, polling between
//!   them.
//! * Every step is one interval of the GC log (`GC::trace`), so the MMU
//!   counts it, and the longest is [`IncTimes::slice_max_ticks`] (the
//!   gate's "slice").
//! * A collection while marking (memory ran out first, an explicit one)
//!   finishes the marking stop-the-world in `Heap::begin_collection`
//!   (`IncStats::fallbacks`).

use hal::Hal;

use crate::gctrace::GcKind;
use crate::vm::{for_each_root, Vm};

/// Words a GC-stress increment traces (one per allocation).
const STRESS_STEP_WORDS: usize = 16;

/// The incremental prototype's timing record ([`Vm::inc_times`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct IncTimes {
    /// The longest snapshot or increment, in pause-clock ticks.
    pub slice_max_ticks: u32,
    /// Its kind ([`GcKind`] code).
    pub slice_max_kind: u32,
    /// The longest root snapshot, in ticks.
    pub start_max_ticks: u32,
    /// Snapshots, assists and idle increments run.
    pub starts: u32,
    /// Assists run.
    pub assists: u32,
    /// Idle increments run.
    pub idle_steps: u32,
}

impl Vm {
    /// Turns the incremental prototype on or off (off by default; with it
    /// off the VM collects stop-the-world as without the feature, the
    /// barrier's compares still compiled in).
    pub fn set_gc_incremental(&mut self, on: bool) {
        self.heap.set_incremental(on);
    }

    /// The incremental prototype's timing record.
    pub fn inc_times(&self) -> IncTimes {
        self.inc_times
    }

    /// One step of the incremental collector: the root snapshot when no
    /// marking runs, else an increment (an assist's budget for
    /// [`GcKind::Assist`], a quantum for [`GcKind::Increment`]); ends the
    /// marking when it completes. Timed and logged as one interval.
    pub fn gc_inc_step(&mut self, kind: GcKind) {
        let clock = self.pause_clock.map(|c| c.now);
        let t0 = clock.map_or(0, |f| f());
        let logged = if !self.heap.inc_active() {
            self.inc_snapshot();
            self.inc_times.starts = self.inc_times.starts.saturating_add(1);
            GcKind::MarkStart
        } else {
            let budget = if kind == GcKind::Assist {
                self.inc_times.assists = self.inc_times.assists.saturating_add(1);
                self.heap.inc_assist_budget()
            } else {
                self.inc_times.idle_steps = self.inc_times.idle_steps.saturating_add(1);
                gc::QUANTUM_UNITS
            };
            if self.heap.inc_step(budget) {
                self.inc_end();
            }
            kind
        };
        if let Some(f) = clock {
            let t1 = f();
            let d = (t1.saturating_sub(t0)).min(u64::from(u32::MAX)) as u32;
            let it = &mut self.inc_times;
            if d >= it.slice_max_ticks {
                it.slice_max_ticks = d;
                it.slice_max_kind = logged as u32;
            }
            if logged == GcKind::MarkStart {
                it.start_max_ticks = it.start_max_ticks.max(d);
            }
            self.log_interval(t0, t1, logged);
        }
    }

    /// The root snapshot: the heap's part, then the VM's roots.
    fn inc_snapshot(&mut self) {
        self.heap.inc_start();
        for_each_root!(self, w => self.heap.inc_shade_root(w));
    }

    /// Marking is complete: in GC-stress runs check that everything
    /// reachable is marked (the gate's end-of-mark verification) and every
    /// heap invariant; then end it (the sweep stays lazy).
    fn inc_end(&mut self) {
        if self.heap.stress() && cfg!(any(debug_assertions, feature = "gc-stress")) {
            let mut bad = None;
            for_each_root!(self, w => {
                if let Err(e) = self.heap.inc_verify_root(w) {
                    bad.get_or_insert(e);
                }
            });
            if let Some(e) = bad.or(self.heap.inc_verify_closed().err()) {
                panic!("gc-stress: a reachable object is unmarked at the end of an incremental marking: {e:?}");
            }
        }
        self.heap.inc_finish();
        if self.heap.stress() && cfg!(any(debug_assertions, feature = "gc-stress")) {
            if let Err(e) = self.heap.verify() {
                panic!("gc-stress: heap invariant broken after an incremental marking: {e:?}");
            }
        }
    }

    /// The fallback when memory runs out while marking: the marking
    /// finishes stop-the-world, timed as a collection (kind
    /// [`GcKind::Alloc`]: its pause counts in the maxima).
    pub(crate) fn inc_complete_as_fallback(&mut self) {
        let clock = self.pause_clock.map(|c| c.now);
        let t0 = clock.map_or(0, |f| f());
        let s = self.heap.inc_complete();
        if let Some(f) = clock {
            let t1 = f();
            self.note_collection(GcKind::Alloc, [t0, t0, t1, t1, t1], s.mark_overflows, 0);
        }
    }

    /// GC stress with the prototype on: start a marking if none runs,
    /// else one small increment (so every allocation interleaves with
    /// marking).
    pub(crate) fn inc_stress_step(&mut self) {
        if !self.heap.inc_active() {
            self.heap.finish_sweep();
            self.gc_inc_step(GcKind::Assist);
            return;
        }
        if self.heap.inc_step(STRESS_STEP_WORDS) {
            self.inc_end();
        }
        if self.heap.stress() && cfg!(any(debug_assertions, feature = "gc-stress")) {
            if let Err(e) = self.heap.verify() {
                panic!("gc-stress: heap invariant broken during an incremental marking: {e:?}");
            }
        }
    }

    /// The heap asked for a step before an allocation or growth `f`: runs
    /// it and retries, at most four times while it keeps asking; when
    /// memory runs out (or it keeps asking) a stop-the-world collection
    /// (which abandons a marking in progress) and one more try.
    pub(crate) fn inc_retry<T>(
        &mut self,
        mut f: impl FnMut(&mut gc::Heap) -> Result<T, gc::AllocError>,
    ) -> Result<T, gc::AllocError> {
        for _ in 0..4 {
            self.gc_inc_step(GcKind::Assist);
            match f(&mut self.heap) {
                Err(gc::AllocError::Incremental) => {}
                Err(gc::AllocError::NoSpace | gc::AllocError::Limit) => break,
                r => return r,
            }
        }
        self.collect_as(GcKind::Alloc);
        f(&mut self.heap)
    }

    /// [`Vm::idle`]'s part: quantum-sized increments while a marking runs
    /// and nothing is runnable, polling between them. Returns true when
    /// something became runnable.
    pub(crate) fn idle_increments(&mut self, hal: &mut dyn Hal) -> bool {
        while self.heap.inc_active() {
            self.poll_hal(hal);
            if !self.run_head.is_empty() {
                return true;
            }
            self.gc_inc_step(GcKind::Increment);
        }
        false
    }
}
