//! GC metrics (ADR 0015 D9): per-phase pause times, the worst collection's
//! breakdown, allocation timing while tracing, and the GC interval log that
//! `GC::trace` turns on.
//!
//! Times are in the port's [`PauseClock`](crate::PauseClock) ticks (exact
//! instruction counts on tier 1, microseconds on the host and the boards);
//! without a pause clock nothing is timed and tracing cannot start.
//!
//! The interval log is a ring of [`GcInterval`]s in the **Rust heap**, so
//! tracing never moves a collection. It is allocated fallibly
//! (`try_reserve_exact`) and capped at [`GC_TRACE_MAX`] entries (12 B each),
//! within what a program may take of the Rust heap for temporaries (the
//! board's `rust_heap_limit`, which the host enforces too). A ring that
//! wrapped is incomplete: [`GcTraceView::wrapped`] says so and no MMU is
//! computed from it.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::vm::{PauseClock, Vm};

/// The most entries `GC::trace($n)` may ask for (12 KiB of Rust heap).
pub const GC_TRACE_MAX: usize = 1024;

/// What started a stretch of GC work (the kind of a [`GcInterval`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GcKind {
    /// An allocation (or a list's growth) found no room.
    Alloc,
    /// GC stress mode: before every allocation.
    Stress,
    /// Asked for: `GC::collect`, `VM.request-garbage-collection`, a port.
    Explicit,
}

impl GcKind {
    /// The name `GC::trace-log` gives the kind.
    pub const fn name(self) -> &'static str {
        match self {
            GcKind::Alloc => "alloc",
            GcKind::Stress => "stress",
            GcKind::Explicit => "explicit",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }

    /// The kind of a stored code.
    pub fn from_code(c: u32) -> Option<GcKind> {
        [GcKind::Alloc, GcKind::Stress, GcKind::Explicit]
            .into_iter()
            .find(|k| k.code() == c)
    }
}

/// One collection's phases, in pause-clock ticks (u32: a pause of
/// 2^32 ticks, 214 s at QEMU's 20 MHz, saturates).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct GcPhases {
    /// Marking from the roots, including draining the mark stack.
    pub mark_ticks: u32,
    /// The overflow rescan (objects marked while the mark stack was full).
    pub rescan_ticks: u32,
    /// The sweep.
    pub sweep_ticks: u32,
    /// Objects marked while the mark stack was full.
    pub overflows: u32,
    /// Blocks the overflow rescan examined.
    pub rescan_blocks: u32,
}

impl GcPhases {
    /// The whole pause.
    pub fn total_ticks(&self) -> u64 {
        u64::from(self.mark_ticks) + u64::from(self.rescan_ticks) + u64::from(self.sweep_ticks)
    }
}

/// Collection timing kept by the VM ([`Vm::gc_times`]), in pause-clock
/// ticks. Small (u32 ticks), because the `Vm` lives on the boards' stacks.
#[derive(Clone, Copy, Default)]
pub struct GcTimes {
    /// The longest mark phase (roots, drain and rescan), in ticks.
    pub max_mark_ticks: u32,
    /// The longest sweep, in ticks.
    pub max_sweep_ticks: u32,
    /// The phases of the longest pause.
    pub worst: GcPhases,
    /// The last collection's pause, in ticks.
    pub last_pause_ticks: u32,
    /// The longest single heap allocation (search and claim, no
    /// collection) timed while a trace with allocation timing was on, in
    /// ticks; reset when such a trace starts.
    pub alloc_max_ticks: u32,
}

/// One stretch of GC work in the interval log: ticks since the trace
/// started, and a [`GcKind`] code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GcInterval {
    /// Start, in pause-clock ticks since the trace started (wraps after
    /// 2^32 ticks: 71 minutes at 1 MHz, 214 s at QEMU's 20 MHz).
    pub start: u32,
    /// End, as `start`.
    pub end: u32,
    /// [`GcKind`] code ([`GcKind::from_code`]).
    pub kind: u32,
}

/// A tick count as u32, saturating.
fn tick32(t: u64) -> u32 {
    t.min(u64::from(u32::MAX)) as u32
}

/// Why [`Vm::gc_trace_start`] refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TraceError {
    /// More than [`GC_TRACE_MAX`] entries.
    TooLong,
    /// The port gave the VM no pause clock.
    NoClock,
    /// The Rust heap could not hold the ring.
    NoMemory,
}

impl TraceError {
    /// A one-line message.
    pub fn message(self) -> &'static str {
        match self {
            TraceError::TooLong => "GC::trace: at most 1024 entries",
            TraceError::NoClock => "GC::trace: this port has no GC clock",
            TraceError::NoMemory => "GC::trace: not enough memory for the log",
        }
    }
}

/// The interval log (see the module documentation).
pub(crate) struct GcTrace {
    ring: Vec<GcInterval>,
    cap: usize,
    /// Where the next entry goes once the ring is full.
    next: usize,
    wrapped: bool,
    /// The clock reading the entries count from.
    base: u64,
}

impl GcTrace {
    fn push(&mut self, start: u64, end: u64, kind: GcKind) {
        let rel = |t: u64| t.wrapping_sub(self.base) as u32;
        let e = GcInterval {
            start: rel(start),
            end: rel(end),
            kind: kind.code(),
        };
        if self.ring.len() < self.cap {
            // Within the reserved capacity: never reallocates.
            self.ring.push(e);
        } else {
            self.ring[self.next] = e;
            self.next = (self.next + 1) % self.cap;
            self.wrapped = true;
        }
    }
}

/// A read-only view of the interval log, oldest entry first.
pub struct GcTraceView<'a> {
    older: &'a [GcInterval],
    newer: &'a [GcInterval],
    /// Entries were overwritten: the log is incomplete.
    pub wrapped: bool,
    /// The ring's size, as `GC::trace($n)` asked.
    pub capacity: usize,
    /// Pause-clock ticks per microsecond.
    pub ticks_per_us: u32,
}

impl<'a> GcTraceView<'a> {
    /// The entries, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = GcInterval> + 'a {
        self.older.iter().chain(self.newer.iter()).copied()
    }

    /// Entry `i`, counting from the oldest.
    pub fn get(&self, i: usize) -> Option<GcInterval> {
        match self.older.get(i) {
            Some(e) => Some(*e),
            None => self.newer.get(i - self.older.len()).copied(),
        }
    }

    /// Number of entries held.
    pub fn len(&self) -> usize {
        self.older.len() + self.newer.len()
    }

    /// No entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Vm {
    /// Starts the GC interval log with room for `n` entries (dropping any
    /// earlier log), or stops it when `n` is 0. With `time_allocs`, every
    /// heap allocation is timed too ([`GcTimes::alloc_max_ticks`], reset
    /// here), at two clock reads each; ports that measure instruction
    /// counts leave it off.
    /// A refused request (too long, no clock) leaves the current log as it
    /// is; one that runs out of memory has dropped it.
    pub fn gc_trace_start(&mut self, n: usize, time_allocs: bool) -> Result<(), TraceError> {
        if n > GC_TRACE_MAX {
            return Err(TraceError::TooLong);
        }
        let clock = match self.pause_clock {
            Some(c) => c,
            None if n == 0 => PauseClock::micros(|| 0),
            None => return Err(TraceError::NoClock),
        };
        // Free the old ring before reserving the new one.
        self.gc_trace = None;
        self.heap.set_alloc_watch(false);
        if n == 0 {
            return Ok(());
        }
        let mut ring = Vec::new();
        ring.try_reserve_exact(n)
            .map_err(|_| TraceError::NoMemory)?;
        let trace = GcTrace {
            ring,
            cap: n,
            next: 0,
            wrapped: false,
            base: (clock.now)(),
        };
        // Boxed (the `Vm` lives on the boards' stacks), fallibly too.
        let mut cell = Vec::new();
        cell.try_reserve_exact(1)
            .map_err(|_| TraceError::NoMemory)?;
        cell.push(trace);
        let boxed: Box<[GcTrace; 1]> = cell
            .into_boxed_slice()
            .try_into()
            .map_err(|_| TraceError::NoMemory)?;
        self.gc_trace = Some(boxed);
        if time_allocs {
            self.heap.set_alloc_watch(true);
            self.gc_times.alloc_max_ticks = 0;
        }
        Ok(())
    }

    /// The interval log, if tracing.
    pub fn gc_trace(&self) -> Option<GcTraceView<'_>> {
        let t = &self.gc_trace.as_ref()?[0];
        let (newer, older) = t.ring.split_at(t.next);
        Some(GcTraceView {
            older,
            newer,
            wrapped: t.wrapped,
            capacity: t.cap,
            ticks_per_us: self.pause_clock.map_or(1, |c| c.ticks_per_us.max(1)),
        })
    }

    /// Records a timed collection: `t` are the clock readings at its start,
    /// after the roots were marked, after the rescan and after the sweep;
    /// then its mark-stack overflows and the blocks the rescan examined.
    /// Out of line: a collection can start at the deepest point of the
    /// Rust stack (an allocation inside nested formatting), so the
    /// collection's own frame stays small.
    #[inline(never)]
    pub(crate) fn note_collection(
        &mut self,
        kind: GcKind,
        t: [u64; 4],
        overflows: u32,
        rescan_blocks: u32,
    ) {
        let p = GcPhases {
            mark_ticks: tick32(t[1].saturating_sub(t[0])),
            rescan_ticks: tick32(t[2].saturating_sub(t[1])),
            sweep_ticks: tick32(t[3].saturating_sub(t[2])),
            overflows,
            rescan_blocks,
        };
        let pause = t[3].saturating_sub(t[0]);
        self.max_pause_ticks = self.max_pause_ticks.max(pause);
        let us = self.ticks_to_us(pause);
        self.heap.record_pause(us);
        let g = &mut self.gc_times;
        // `>=`: the first collection sets it even when it took 0 ticks.
        if pause >= g.worst.total_ticks() {
            g.worst = p;
        }
        g.max_mark_ticks = g
            .max_mark_ticks
            .max(p.mark_ticks.saturating_add(p.rescan_ticks));
        g.max_sweep_ticks = g.max_sweep_ticks.max(p.sweep_ticks);
        g.last_pause_ticks = tick32(pause);
        if let Some(tr) = &mut self.gc_trace {
            tr[0].push(t[0], t[3], kind);
        }
    }

    /// `ticks` of the pause clock in microseconds (0 without one).
    pub fn ticks_to_us(&self, ticks: u64) -> u32 {
        match self.pause_clock {
            Some(c) => (ticks / u64::from(c.ticks_per_us.max(1))).min(u32::MAX as u64) as u32,
            None => 0,
        }
    }

    /// One heap allocation, timed (only while a trace times allocations).
    #[cold]
    #[inline(never)]
    pub(crate) fn timed_heap_alloc(
        &mut self,
        header: gc::Header,
        payload_bytes: usize,
    ) -> Result<gc::Ref, gc::AllocError> {
        let now = self.pause_clock.map(|c| c.now);
        let t0 = now.map_or(0, |f| f());
        let r = self.heap.alloc_watched(header, payload_bytes);
        let dt = tick32(now.map_or(0, |f| f()).saturating_sub(t0));
        if dt > self.gc_times.alloc_max_ticks {
            self.gc_times.alloc_max_ticks = dt;
        }
        r
    }
}
