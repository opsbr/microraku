//! Incremental SATB marking: the prototype of ADR 0015 D8 (the
//! `incremental` feature; tier 1 and the host only, never in firmware in
//! M7).
//!
//! * **Snapshot.** [`Heap::inc_start`] finishes a pending lazy sweep,
//!   raises the store check's threshold (`check_top`) and `set_reg`'s
//!   (`reg_top`) to `n_blocks` and shades the heap's own roots (the root
//!   stack, the emergency reserve, the dirty immortal objects); the VM then
//!   shades its Rust-side roots with [`Heap::inc_shade_root`]. Shading
//!   marks an object and records it in a grey list in the Rust heap (not
//!   on the 64-entry mark stack, where a few hundred roots would overflow
//!   into the rescan). Roots overwritten later need no barrier: their old
//!   values were shaded here.
//! * **Barrier.** While marking, every store into a heap object
//!   ([`Heap::set_word`], [`Heap::try_set_word`], and [`Heap::set_reg`] for
//!   frames) shades the word it overwrites (Yuasa's deletion barrier).
//!   Freeing an object ([`Heap::free`], a relocating or shrinking
//!   [`Heap::grow`]) shades the traced words it drops and removes the mark
//!   stack's entries in the released blocks; [`Heap::set_scan`] shades the
//!   words that leave the traced range. New objects are black (MARK).
//! * **Increments.** [`Heap::inc_step`] runs up to a budget of units:
//!   the mark stack (resumable entries, ADR 0015 D2), then the grey list,
//!   then the overflow range as a resumable rescan cursor. It reports when
//!   marking is complete; [`Heap::inc_finish`] then ends it (the sweep
//!   stays lazy).
//! * **Pacing.** Marking starts when free memory falls below the headroom
//!   `(limit - live_last) / 2` (Kalibera's eq. 2); while it runs, an
//!   allocation that passes `assist_at` (every [`ASSIST_BYTES`] of net
//!   allocation) fails with [`AllocError::Incremental`](crate::AllocError::Incremental) and the VM runs an
//!   assist of [`Heap::inc_assist_budget`] units, paid per byte allocated
//!   since the last step at a rate that ends marking when half of the free
//!   memory at its start is used; what a quantum cannot pay is owed, and
//!   the next allocation assists again. Both points share the allocation
//!   fast path's one compare (`alloc_limit`). A collection while marking
//!   (memory ran out first, or an explicit one) abandons the marking and
//!   counts a fallback.
//! * **Units.** A step's budget counts a traced word as 1 and a newly
//!   marked object as [`OBJECT_UNITS`] (its entry: a table walk for its
//!   size), so a quantum's time does not depend on how many of the words
//!   are references.

use alloc::vec::Vec;

use crate::heap::{AllocWork, Heap, VerifyError, HEAD, MARK, MARK_STACK_LEN};
use crate::value::is_heap_ref;

/// Net bytes allocated between two assists while marking.
pub const ASSIST_BYTES: usize = 2048;

/// The most units one increment runs: the quantum q of ADR 0015 D8, about
/// 0.5 ms on the Pico 2 (~48k instructions; measured on tier 1 at ~10-12
/// instructions per unit).
pub const QUANTUM_UNITS: usize = 2048;

/// Units charged for an object marked (on top of its words).
pub const OBJECT_UNITS: usize = 4;

/// The least units an assist runs.
const MIN_STEP_UNITS: usize = 64;

/// Sweep chunks an allocation runs when a marking is due but the last
/// collection's lazy sweep is not finished (the snapshot waits for it).
const START_SWEEP_CHUNKS: usize = 4;

/// The incremental marker's state.
#[derive(Default)]
pub(crate) struct Inc {
    /// Incremental marking on ([`Heap::set_incremental`]).
    pub(crate) enabled: bool,
    /// A marking is in progress.
    pub(crate) active: bool,
    /// Marked objects not traced yet (blocks), from the snapshot.
    grey: Vec<u32>,
    /// The resumable overflow rescan: (cursor, last block).
    rescan: Option<(usize, usize)>,
    /// `used` above which an allocation starts a marking.
    pub(crate) start_at: usize,
    /// `used` above which an allocation assists the marking.
    pub(crate) assist_at: usize,
    used_start: usize,
    /// `used` when the last marking ended: with the bytes its sweep freed,
    /// the live estimate (allocations during a lazy sweep are not live
    /// data of that marking).
    pub(crate) used_mark_end: usize,
    /// Bytes of the immortal prefix (never traced).
    pub(crate) sealed: usize,
    goal: usize,
    work_est: u64,
    work_done: u64,
    /// `used` at the last step (assists pay for the bytes since).
    used_last_step: usize,
    /// Units owed: what the bytes allocated asked for beyond a quantum.
    debt: u64,
    pub(crate) stats: IncStats,
}

/// What the incremental marker did ([`Heap::inc_stats`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct IncStats {
    /// Markings completed incrementally.
    pub cycles: u32,
    /// Markings finished stop-the-world (memory ran out first, or a
    /// collection was asked for while marking).
    pub fallbacks: u32,
    /// Increments run (assists and idle steps).
    pub steps: u32,
    /// Net bytes allocated during the longest-allocating marking
    /// (`used` minus `used` at its start, at the end or a fallback): the
    /// A of Kalibera's eq. 2.
    pub alloc_max: usize,
    /// The least free memory (`limit - used`) at a marking's start.
    pub headroom_min: usize,
    /// The most bytes in use at a marking's start.
    pub used_start_max: usize,
    /// The largest live estimate at a marking's start (the L of
    /// Kalibera's eq. 2: `used` at the end of the last marking minus what
    /// its sweep freed).
    pub live_max: usize,
    /// Units run by the last completed marking.
    pub work_last: u64,
    /// The most units one marking ran.
    pub work_max: u64,
    /// Objects the barrier shaded (stores, frees, scan shrinks).
    pub barrier_shades: u64,
    /// The longest grey list after a snapshot.
    pub grey_max: usize,
    /// Blocks the resumable rescan examined.
    pub rescan_blocks: u64,
}

impl Heap {
    /// Turns incremental marking on or off. Off (the default), the heap
    /// collects stop-the-world as without the feature; the barrier's
    /// compares stay compiled in (they are what the gate's fast-path cost
    /// measures).
    pub fn set_incremental(&mut self, on: bool) {
        self.inc.enabled = on;
        if on && !self.inc.active {
            let live = if self.collections == 0 {
                self.used
            } else {
                self.live_last
            };
            self.inc_set_start_at(live);
        }
        self.update_alloc_limit();
    }

    /// Whether incremental marking is on.
    pub fn incremental(&self) -> bool {
        self.inc.enabled
    }

    /// Whether an incremental marking is in progress.
    #[inline]
    pub fn inc_active(&self) -> bool {
        self.inc.active
    }

    /// The incremental marker's counters.
    pub fn inc_stats(&self) -> IncStats {
        self.inc.stats
    }

    /// The incremental prototype's part of `alloc_limit`.
    #[inline]
    pub(crate) fn inc_limit(&self) -> usize {
        if !self.inc.enabled {
            usize::MAX
        } else if self.inc.active {
            self.inc.assist_at
        } else {
            self.inc.start_at
        }
    }

    /// A sweep completed: the next marking starts when free memory falls
    /// below `(limit - L) / 2`, L the live estimate of the last marking
    /// (`used` at its end minus what its sweep freed; `live_last` counts
    /// what was allocated during a lazy sweep too).
    pub(crate) fn inc_sweep_done(&mut self) {
        if self.inc.enabled && !self.inc.active {
            let live = self.inc_live();
            self.inc_set_start_at(live);
        }
    }

    /// The live estimate of the last marking.
    fn inc_live(&self) -> usize {
        self.inc
            .used_mark_end
            .saturating_sub(self.sweep_freed * crate::BLOCK_BYTES)
            .min(self.live_last)
    }

    fn inc_set_start_at(&mut self, live: usize) {
        let h = self.limit();
        self.inc.start_at = h - h.saturating_sub(live) * 3 / 4;
    }

    /// `room_for`'s hook: whether an allocation of `bytes` must wait for
    /// a step (start or assist). A start that finds the last lazy sweep
    /// unfinished sweeps a few chunks inside the allocation instead (the
    /// snapshot comes once it is done). Past the limit it says no: the
    /// allocation fails as usual and the VM's collection finishes the
    /// marking stop-the-world.
    pub(crate) fn inc_wants_step(&mut self, bytes: usize, work: &mut AllocWork) -> bool {
        if !self.inc.enabled || self.used + bytes > self.limit() {
            return false;
        }
        // `used` before this allocation: after a step the retry passes
        // whatever its size.
        if self.inc.active {
            return self.used > self.inc.assist_at;
        }
        if self.used <= self.inc.start_at {
            return false;
        }
        for _ in 0..START_SWEEP_CHUNKS {
            if !self.sweep_pending() {
                break;
            }
            self.sweep_chunk_timed(work);
        }
        !self.sweep_pending() && self.used > self.inc.start_at
    }

    /// Starts an incremental marking (the root snapshot's heap part):
    /// finishes a pending lazy sweep, turns the barrier on, and shades the
    /// root stack, the emergency reserve and the dirty immortal objects.
    /// The VM shades its own roots next ([`inc_shade_root`](Self::inc_shade_root)).
    ///
    /// # Panics
    ///
    /// During a collection.
    pub fn inc_start(&mut self) {
        assert!(!self.marking, "gc: incremental start during a collection");
        self.finish_sweep();
        self.marking = true;
        self.msp = 0;
        self.ovf_lo = usize::MAX;
        self.ovf_hi = 0;
        self.overflows = 0;
        self.rescan_blocks = 0;
        let free = self.limit().saturating_sub(self.used);
        let live = if self.collections == 0 {
            self.used
        } else {
            self.inc_live()
        };
        let inc = &mut self.inc;
        inc.active = true;
        inc.grey.clear();
        inc.rescan = None;
        inc.used_start = self.used;
        inc.goal = self.used + free / 4;
        // Units to run: the last marking's, or half the words of the
        // live estimate outside the immortal prefix if that is more.
        let est = (live.saturating_sub(inc.sealed) / 8) as u64;
        inc.work_est = inc.stats.work_last.max(est);
        inc.work_done = 0;
        inc.debt = 0;
        inc.used_last_step = self.used;
        inc.stats.headroom_min = if inc.stats.cycles + inc.stats.fallbacks == 0 {
            free
        } else {
            inc.stats.headroom_min.min(free)
        };
        inc.stats.used_start_max = inc.stats.used_start_max.max(self.used);
        inc.stats.live_max = inc.stats.live_max.max(live);
        self.check_top = self.n_blocks;
        self.reg_top = self.n_blocks;
        self.black_from = 0;
        for i in 0..self.roots.len() {
            let w = self.roots[i];
            self.inc_shade_root(w);
        }
        let e = self.emergency;
        self.inc_shade_root(e);
        self.inc_shade_dirty();
        self.inc.assist_at = self.used + ASSIST_BYTES;
        self.update_alloc_limit();
    }

    /// Shades a root of the snapshot: marks the object and records it in
    /// the grey list (or, if the Rust heap is short, on the mark stack,
    /// overflowing into the rescan).
    pub fn inc_shade_root(&mut self, w: u32) {
        let Some(b) = self.mark_new(w) else {
            return;
        };
        if self.inc.grey.try_reserve(1).is_ok() {
            self.inc.grey.push(b as u32);
            self.inc.stats.grey_max = self.inc.stats.grey_max.max(self.inc.grey.len());
        } else {
            self.inc_push(b);
        }
    }

    /// The dirty immortal objects' newer children, shaded as roots; a
    /// dirty bit whose object no longer refers to a newer one is cleared
    /// (as `trace_dirty` does for a stop-the-world collection).
    fn inc_shade_dirty(&mut self) {
        for k in 0..self.seal.len() / 2 {
            let mut d = self.seal[2 * k + 1];
            while d != 0 {
                let j = d.trailing_zeros() as usize;
                d &= d - 1;
                let b = k * 32 + j;
                let base = b * 4 + 1;
                let mut keep = false;
                for i in base..base + self.traced_words(b) {
                    let w = self.mem[i];
                    if is_heap_ref(w) && !self.is_immortal((w >> 4) as usize) {
                        keep = true;
                        self.inc_shade_root(w);
                    }
                }
                if !keep {
                    self.seal[2 * k + 1] &= !(1 << j);
                }
            }
        }
    }

    /// The deletion barrier (out of line, only while marking): shades the
    /// word at `idx` that a store is about to overwrite.
    #[cold]
    #[inline(never)]
    pub(crate) fn satb(&mut self, idx: usize) {
        let old = self.mem[idx];
        self.inc_shade(old);
    }

    /// Shades `w` if it names a white object: marks it and pushes its
    /// entry (overflowing into the rescan when the stack is full).
    pub(crate) fn inc_shade(&mut self, w: u32) {
        if let Some(b) = self.mark_new(w) {
            self.inc.stats.barrier_shades += 1;
            self.inc_push(b);
        }
    }

    fn inc_push(&mut self, b: usize) {
        if self.msp < MARK_STACK_LEN {
            self.mark_stack[self.msp] = self.traced_range(b);
            self.msp += 1;
        } else {
            self.overflows = self.overflows.saturating_add(1);
            self.ovf_lo = self.ovf_lo.min(b);
            self.ovf_hi = self.ovf_hi.max(b);
        }
    }

    /// Shades the traced payload words `from..` of the object at `b`
    /// (about to be freed, relocated or shrunk).
    pub(crate) fn inc_shade_words(&mut self, b: usize, from: usize) {
        let base = b * 4 + 1;
        for i in from..self.traced_words(b) {
            let w = self.mem[base + i];
            self.inc_shade(w);
        }
    }

    /// Blocks `from..to` are released: no mark-stack entry may trace them.
    /// An entry inside them is emptied; one reaching into them (a shrunk
    /// object's) ends where they start.
    pub(crate) fn inc_clamp_entries(&mut self, from: usize, to: usize) {
        let (lo, hi) = ((from * 4) as u32, (to * 4) as u32);
        for e in &mut self.mark_stack[..self.msp] {
            if e[0] < hi && e[1] > lo {
                e[1] = if e[0] >= lo { e[0] } else { lo };
            }
        }
    }

    /// `drain` with a budget of units: stops with the top entry's position
    /// saved when `left` reaches 0.
    fn drain_some(&mut self, left: &mut usize) {
        'entries: while self.msp > 0 {
            let top = self.msp - 1;
            let [mut i, end] = self.mark_stack[top];
            while i < end {
                if *left == 0 {
                    self.mark_stack[top][0] = i;
                    return;
                }
                *left -= 1;
                let w = self.mem[i as usize];
                i += 1;
                let Some(b) = self.mark_new(w) else {
                    continue;
                };
                *left = left.saturating_sub(OBJECT_UNITS);
                let child = self.traced_range(b);
                if i == end {
                    self.mark_stack[top] = child;
                    continue 'entries;
                }
                if self.msp < MARK_STACK_LEN {
                    self.mark_stack[top][0] = i;
                    self.mark_stack[self.msp] = child;
                    self.msp += 1;
                    continue 'entries;
                }
                self.overflows = self.overflows.saturating_add(1);
                self.ovf_lo = self.ovf_lo.min(b);
                self.ovf_hi = self.ovf_hi.max(b);
            }
            self.msp = top;
        }
    }

    /// One increment: runs up to `budget` units (the mark stack, then the
    /// grey list, then the overflow rescan, which resumes where it
    /// stopped). Returns true when marking is complete (nothing left to
    /// trace); [`inc_finish`](Self::inc_finish) then ends it.
    pub fn inc_step(&mut self, budget: usize) -> bool {
        debug_assert!(self.inc.active);
        let mut left = budget;
        let done = loop {
            if self.msp > 0 {
                self.drain_some(&mut left);
                if left == 0 {
                    break false;
                }
                continue;
            }
            if self.ovf_lo <= self.ovf_hi {
                // New overflows join the rescan; if they lie below its
                // cursor it goes back to them (as `rescan_overflowed`).
                let (lo, hi) = (self.ovf_lo, self.ovf_hi);
                self.ovf_lo = usize::MAX;
                self.ovf_hi = 0;
                self.inc.rescan = Some(match self.inc.rescan {
                    None => (lo, hi),
                    Some((cur, h)) => (cur.min(lo), h.max(hi)),
                });
            }
            if let Some(b) = self.inc.grey.pop() {
                left = left.saturating_sub(OBJECT_UNITS);
                let b = b as usize;
                // A grey object freed since is FREE or TAIL now; reused,
                // it is a new (black) object, harmless to trace.
                if self.atb_get(b) == MARK {
                    let r = self.traced_range(b);
                    if r[0] < r[1] {
                        self.mark_stack[0] = r;
                        self.msp = 1;
                    }
                }
                if left == 0 {
                    break false;
                }
                continue;
            }
            if let Some((mut cur, hi)) = self.inc.rescan {
                while cur <= hi && left > 0 {
                    left -= 1;
                    self.inc.stats.rescan_blocks += 1;
                    let b = cur;
                    cur += 1;
                    if self.atb_get(b) == MARK && !self.is_immortal(b) {
                        left = left.saturating_sub(OBJECT_UNITS);
                        let r = self.traced_range(b);
                        if r[0] < r[1] {
                            self.mark_stack[0] = r;
                            self.msp = 1;
                            break;
                        }
                    }
                }
                self.inc.rescan = (cur <= hi).then_some((cur, hi));
                if left == 0 {
                    break false;
                }
                continue;
            }
            break true;
        };
        let used = (budget - left) as u64;
        let inc = &mut self.inc;
        inc.work_done += used;
        inc.stats.steps = inc.stats.steps.saturating_add(1);
        inc.stats.alloc_max = inc
            .stats
            .alloc_max
            .max(self.used.saturating_sub(inc.used_start));
        inc.debt = inc.debt.saturating_sub(used);
        inc.used_last_step = self.used;
        // While work is owed the next allocation assists again.
        inc.assist_at = if inc.debt > 0 {
            self.used
        } else {
            self.used + ASSIST_BYTES
        };
        self.update_alloc_limit();
        done
    }

    /// The units an assist should run now: the bytes allocated since the
    /// last step (at least [`ASSIST_BYTES`]) at the rate of the remaining
    /// work estimate over the bytes left before the goal (half of the free
    /// memory at the start), plus what earlier assists owe; at most
    /// [`QUANTUM_UNITS`] (the rest stays owed), at least 64.
    pub fn inc_assist_budget(&mut self) -> usize {
        let used = self.used;
        let inc = &mut self.inc;
        let left_work = inc
            .work_est
            .saturating_sub(inc.work_done)
            .max(inc.work_est / 8)
            .max(1);
        let bytes = used.saturating_sub(inc.used_last_step).max(ASSIST_BYTES) as u64;
        let owed = if used + ASSIST_BYTES >= inc.goal {
            // Past the goal: the estimate was low; a quantum per assist
            // until marking ends or memory runs out.
            QUANTUM_UNITS as u64
        } else {
            let left_bytes = (inc.goal - used) as u64;
            left_work.saturating_mul(bytes) / left_bytes
        };
        inc.debt = inc.debt.saturating_add(owed);
        (inc.debt.min(QUANTUM_UNITS as u64) as usize).max(MIN_STEP_UNITS)
    }

    /// Ends a complete incremental marking (after
    /// [`inc_step`](Self::inc_step) returned true): the barrier goes off and
    /// the sweep is left lazy, as [`Collection::finish_lazy`] leaves it.
    ///
    /// [`Collection::finish_lazy`]: crate::Collection::finish_lazy
    pub fn inc_finish(&mut self) -> crate::CollectStats {
        debug_assert!(self.inc.active && self.msp == 0 && self.inc.grey.is_empty());
        self.inc_deactivate();
        self.inc.stats.cycles += 1;
        self.finish_collection_lazy()
    }

    fn inc_deactivate(&mut self) {
        let inc = &mut self.inc;
        inc.active = false;
        inc.stats.alloc_max = inc
            .stats
            .alloc_max
            .max(self.used.saturating_sub(inc.used_start));
        inc.stats.work_last = inc.work_done;
        inc.stats.work_max = inc.stats.work_max.max(inc.work_done);
        inc.grey = Vec::new();
        inc.rescan = None;
        self.check_top = self.boot_top;
        self.reg_top = 0;
        self.black_from = self.sweep_ptr;
    }

    /// Finishes a marking in progress stop-the-world (the fallback when
    /// memory runs out first, ADR 0015 D8): traces everything left and
    /// ends it as [`inc_finish`](Self::inc_finish) does (the sweep stays
    /// lazy), counted as a fallback, not a cycle. What the snapshot kept
    /// (floating garbage) stays until the next collection.
    pub fn inc_complete(&mut self) -> crate::CollectStats {
        while !self.inc_step(usize::MAX) {}
        self.inc_deactivate();
        self.inc.stats.fallbacks += 1;
        self.finish_collection_lazy()
    }

    /// Abandons a marking in progress (a collection was asked for while
    /// marking, or the VM collects again after [`inc_complete`](Self::inc_complete)
    /// did not make room): the barrier goes off and every mark is cleared
    /// (immortal objects keep theirs), so the stop-the-world collection
    /// that called it marks from scratch and frees what the snapshot would
    /// have kept (floating garbage).
    pub(crate) fn inc_abandon(&mut self) {
        self.inc_deactivate();
        self.inc.stats.fallbacks += 1;
        self.abort_marking();
        self.update_alloc_limit();
    }

    /// The end-of-mark check of the gate (ADR 0015 D8): every object
    /// reachable from `roots` (the VM's), the root stack, the emergency
    /// reserve and the dirty immortal objects is marked. Call it after
    /// [`inc_step`](Self::inc_step) returned true and before
    /// [`inc_finish`](Self::inc_finish). Checked without a traversal (so
    /// without allocating): the roots are marked
    /// ([`inc_verify_root`](Self::inc_verify_root)) and the marked set is
    /// closed ([`inc_verify_closed`](Self::inc_verify_closed)), which
    /// together imply it. O(heap): for GC-stress runs and tests.
    pub fn inc_verify_marking(&self, roots: &[u32]) -> Result<(), VerifyError> {
        for &w in roots {
            self.inc_verify_root(w)?;
        }
        self.inc_verify_closed()
    }

    /// `w`, a VM root, names no unmarked object.
    pub fn inc_verify_root(&self, w: u32) -> Result<(), VerifyError> {
        if !is_heap_ref(w) {
            return Ok(());
        }
        let b = (w >> 4) as usize;
        if b < self.n_blocks && self.atb_get(b) == HEAD {
            return Err(VerifyError::Unmarked(b as u32));
        }
        Ok(())
    }

    /// The heap's own roots (root stack, emergency reserve) are marked,
    /// and every marked object (immortal ones: the dirty ones) refers to
    /// marked objects only.
    pub fn inc_verify_closed(&self) -> Result<(), VerifyError> {
        for &w in &self.roots {
            self.inc_verify_root(w)?;
        }
        self.inc_verify_root(self.emergency)?;
        let mut b = 1;
        while b < self.n_blocks {
            if self.atb_get(b) != MARK {
                b += 1;
                continue;
            }
            let n = self.object_blocks(b);
            let clean_immortal =
                self.is_immortal(b) && self.seal[((b >> 5) << 1) + 1] & (1 << (b & 31)) == 0;
            if !clean_immortal {
                let base = b * 4 + 1;
                for i in base..base + self.traced_words(b) {
                    self.inc_verify_root(self.mem[i])?;
                }
            }
            b += n;
        }
        Ok(())
    }
}
