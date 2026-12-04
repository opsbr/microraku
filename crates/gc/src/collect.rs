//! Mark-and-sweep with a fixed mark stack and rescan-on-overflow.

use crate::heap::{CollectStats, Heap, FREE, HEAD, MARK, MARK_STACK_LEN, TAIL};
use crate::value::{is_heap_ref, BLOCK_BYTES};

/// An in-progress collection; see [`Heap::begin_collection`].
///
/// The root stack and the emergency reserve are already marked when this is
/// created. Mark the VM's roots with [`mark`](Self::mark), complete the
/// marking with [`rescan`](Self::rescan) (the overflow rescan; optional, so
/// that a caller can time it as its own phase), then call
/// [`finish`](Self::finish) to sweep.
///
/// Only `finish` sweeps. A collection dropped unfinished (for example because
/// root enumeration returned early through `?`, or unwound) is **aborted**:
/// its marks are cleared and nothing is freed, because the roots not yet
/// marked may still reach live objects. [`abort`](Self::abort) does the same
/// explicitly.
pub struct Collection<'h> {
    heap: &'h mut Heap,
    done: bool,
}

impl Heap {
    /// Starts a collection: marks the root stack and the emergency reserve
    /// and returns a handle for marking further roots. This lets the VM
    /// enumerate its roots without collecting them into a buffer.
    pub fn begin_collection(&mut self) -> Collection<'_> {
        if self.marking {
            // A previous `Collection` was leaked mid-mark; start clean.
            self.abort_collection();
        }
        self.marking = true;
        self.msp = 0;
        self.reset_overflow_range();
        self.overflows = 0;
        self.rescan_blocks = 0;
        for i in 0..self.roots.len() {
            let w = self.roots[i];
            self.mark_root(w);
        }
        let e = self.emergency;
        self.mark_root(e);
        Collection {
            heap: self,
            done: false,
        }
    }

    /// Collects with the root stack, the emergency reserve and `roots`.
    pub fn collect<I: IntoIterator<Item = u32>>(&mut self, roots: I) -> CollectStats {
        let mut c = self.begin_collection();
        for w in roots {
            c.mark(w);
        }
        c.finish()
    }

    /// Abandons an unfinished collection: clears every mark and frees
    /// nothing, leaving the heap as it was before `begin_collection`.
    fn abort_collection(&mut self) {
        for b in 1..self.n_blocks {
            if self.atb_get(b) == MARK {
                self.atb_set(b, HEAD);
            }
        }
        self.msp = 0;
        self.reset_overflow_range();
        self.marking = false;
    }

    /// Empties the range of marked-but-untraced objects (see `drain`).
    #[inline]
    fn reset_overflow_range(&mut self) {
        self.ovf_lo = usize::MAX;
        self.ovf_hi = 0;
    }

    #[inline]
    fn mark_root(&mut self, word: u32) {
        if let Some(b) = self.mark_new(word) {
            debug_assert_eq!(self.msp, 0);
            self.mark_stack[0] = self.traced_range(b);
            self.msp = 1;
            self.drain();
        }
    }

    /// Marks the object `word` refers to, if it is an unmarked live object,
    /// and returns its head block when it has words to trace.
    ///
    /// Stale or bogus references (outside the heap, FREE or TAIL blocks)
    /// are ignored; `verify` reports them.
    #[inline(always)]
    fn mark_new(&mut self, word: u32) -> Option<usize> {
        if !is_heap_ref(word) {
            return None;
        }
        let b = (word >> 4) as usize;
        if b >= self.n_blocks {
            return None;
        }
        let i = b >> 2;
        let shift = (b & 3) * 2;
        let byte = self.atb[i];
        if (byte >> shift) & 3 != HEAD {
            return None;
        }
        // HEAD (01) to MARK (11): one bit.
        self.atb[i] = byte | (MARK << shift);
        if self.mem[b * 4] >> 16 == 0 {
            return None;
        }
        Some(b)
    }

    /// The mark-stack entry of the object at `b`: (next word, end word),
    /// absolute word indices of its traced payload. Computed once per
    /// object (`traced_words` may walk the allocation table), never on a
    /// resume.
    #[inline]
    fn traced_range(&self, b: usize) -> [u32; 2] {
        let base = b * 4 + 1;
        [base as u32, (base + self.traced_words(b)) as u32]
    }

    /// Traces depth first from the entries on the mark stack until it is
    /// empty (ADR 0015 D2). The top entry is scanned from its next word;
    /// the first newly marked child with traced words is pushed (the
    /// parent keeps the index where it stopped) and traced first. A child
    /// found at the parent's last word takes the parent's entry, so a list
    /// linked through its last word needs one entry, and a wide object
    /// needs one however many children it has: the stack holds a path, not
    /// a frontier. A child that does not fit is marked and recorded for the
    /// overflow rescan; deep chains linked through an earlier word still
    /// overflow by design.
    fn drain(&mut self) {
        'entries: while self.msp > 0 {
            let top = self.msp - 1;
            let [mut i, end] = self.mark_stack[top];
            while i < end {
                let w = self.mem[i as usize];
                i += 1;
                let Some(b) = self.mark_new(w) else {
                    continue;
                };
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
                // Marked but not traced: record where, so the rescan only
                // has to look at `ovf_lo..=ovf_hi`.
                self.overflows = self.overflows.saturating_add(1);
                self.ovf_lo = self.ovf_lo.min(b);
                self.ovf_hi = self.ovf_hi.max(b);
            }
            self.msp = top;
        }
    }

    /// Traces the objects that were marked while the mark stack was full.
    ///
    /// Every marked-but-untraced object lies in `ovf_lo..=ovf_hi` (two ATB
    /// bits cannot tell traced from untraced, so that range is the only
    /// record). A cursor walks the range upward re-tracing every MARK
    /// object; re-tracing is harmless because the children of a traced
    /// object are already marked and are not queued again. When a drain
    /// overflows again the new range is merged in: the end is extended and,
    /// if the new untraced objects lie below the cursor, the cursor jumps
    /// straight back to the lowest of them instead of waiting for another
    /// full pass. That keeps chains whose links point to lower addresses
    /// (heap frames linking to their callers) linear rather than quadratic.
    ///
    /// The cost is then about one sweep of the span per downward chain that
    /// is being followed at the same time (k interleaved chains: O(k·heap)),
    /// rather than one sweep per mark-stack's worth of links.
    ///
    /// Terminates: the cursor only moves back after an overflow, and every
    /// overflow marks a previously unmarked object.
    fn rescan_overflowed(&mut self) {
        if self.ovf_lo > self.ovf_hi {
            return;
        }
        let mut b = self.ovf_lo;
        let mut hi = self.ovf_hi;
        self.reset_overflow_range();
        while b <= hi {
            self.rescan_blocks = self.rescan_blocks.saturating_add(1);
            if self.atb_get(b) == MARK {
                // Re-trace it; the stack is empty between drains.
                self.mark_stack[0] = self.traced_range(b);
                self.msp = 1;
                self.drain();
                if self.ovf_lo <= self.ovf_hi {
                    // Untraced objects now lie in `b+1..=hi` and in
                    // `ovf_lo..=ovf_hi` (never at `b`, already MARK).
                    hi = hi.max(self.ovf_hi);
                    let lo = self.ovf_lo;
                    self.reset_overflow_range();
                    if lo < b {
                        b = lo;
                        continue;
                    }
                }
            }
            b += 1;
        }
    }

    /// Sweeps the whole heap: MARK becomes HEAD, unmarked objects become
    /// FREE. Fills `s`'s live and freed counts and returns the first free
    /// block (0 when none).
    ///
    /// Table-driven (ADR 0015 D2): one allocation-table word (16 blocks)
    /// per step. A word of FREE blocks is skipped, and so is a word of
    /// TAILs (the middle of a large object: kept or freed whole); any
    /// other word takes four lookups in [`SWEEP`], one per table byte,
    /// which give the new byte, whether an object being freed continues
    /// into the next byte, and the byte's live and freed counts.
    fn sweep(&mut self, s: &mut CollectStats) -> usize {
        const ALL_TAIL: u32 = 0xAAAA_AAAA;
        let n_blocks = self.n_blocks;
        let (mut live_blocks, mut freed_blocks) = (0usize, 0usize);
        let (mut live_objects, mut freed_objects) = (0usize, 0usize);
        let mut first_free = 0;
        let mut freeing = 0usize;
        for (wi, slot) in self.atb_words().iter_mut().enumerate() {
            let old = u32::from_le(*slot);
            let new = if old == 0 {
                freeing = 0;
                0
            } else if old == ALL_TAIL {
                if freeing == 0 {
                    live_blocks += 16;
                    continue;
                }
                *slot = 0;
                freed_blocks += 16;
                0
            } else {
                let (mut nw, mut acc) = (0u32, 0u32);
                for k in 0..4 {
                    let e = SWEEP[freeing][((old >> (8 * k)) & 0xFF) as usize];
                    nw |= (e & 0xFF) << (8 * k);
                    freeing = ((e >> 8) & 1) as usize;
                    acc += e >> 9;
                }
                *slot = nw.to_le();
                live_blocks += (acc & 31) as usize;
                freed_blocks += ((acc >> 5) & 31) as usize;
                live_objects += ((acc >> 10) & 31) as usize;
                freed_objects += ((acc >> 15) & 31) as usize;
                nw
            };
            if first_free == 0 {
                // Bit 2j is set iff block j of this word is FREE; block 0
                // of the heap never counts.
                let mut f = !(new | (new >> 1)) & 0x5555_5555;
                if wi == 0 {
                    f &= !1;
                }
                if f != 0 {
                    let b = wi * 16 + (f.trailing_zeros() / 2) as usize;
                    if b < n_blocks {
                        first_free = b;
                    }
                }
            }
        }
        s.live_bytes = live_blocks * BLOCK_BYTES;
        s.freed_bytes = freed_blocks * BLOCK_BYTES;
        s.live_objects = live_objects;
        s.freed_objects = freed_objects;
        first_free
    }

    /// Completes marking, then sweeps (see [`Collection::finish`]).
    fn finish_collection(&mut self) -> CollectStats {
        self.rescan_overflowed();
        debug_assert!(self.msp == 0 && self.ovf_lo > self.ovf_hi);

        let mut s = CollectStats {
            mark_overflows: self.overflows,
            rescan_blocks: self.rescan_blocks,
            ..CollectStats::default()
        };
        let first_free = self.sweep(&mut s);
        debug_assert_eq!(self.used, s.live_bytes + s.freed_bytes);
        self.used = s.live_bytes;
        self.hint = if first_free == 0 {
            self.n_blocks
        } else {
            first_free
        };
        self.fit_hint = self.hint;
        self.fit_len = 1;
        self.freed_last = s.freed_bytes;
        self.live_last = s.live_bytes;
        self.swept += s.freed_bytes as u64;
        self.collections += 1;
        self.marking = false;
        s
    }
}

impl Collection<'_> {
    /// Marks a VM root (any value word; non-references are ignored) and
    /// everything reachable from it.
    #[inline]
    pub fn mark(&mut self, word: u32) {
        self.heap.mark_root(word);
    }

    /// Marks every word in `words`.
    pub fn mark_all<I: IntoIterator<Item = u32>>(&mut self, words: I) {
        for w in words {
            self.heap.mark_root(w);
        }
    }

    /// Read access to the heap while marking (for example to find roots held
    /// in heap objects; prefer marking the containing object instead).
    #[inline]
    pub fn heap(&self) -> &Heap {
        self.heap
    }

    /// Completes marking: traces the objects that were marked while the
    /// mark stack was full (the overflow rescan). After it, nothing is left
    /// to mark from the roots marked so far; [`finish`](Self::finish) only
    /// sweeps. Marking more roots after it is allowed (they are traced as
    /// usual, and `finish` rescans again if they overflow).
    pub fn rescan(&mut self) {
        self.heap.rescan_overflowed();
    }

    /// Completes marking (including overflow rescans), sweeps, and returns
    /// the collection's statistics.
    pub fn finish(mut self) -> CollectStats {
        self.done = true;
        self.heap.finish_collection()
    }

    /// Abandons the collection: clears the marks and frees nothing, exactly
    /// like dropping it unfinished. The collection count is unchanged.
    pub fn abort(self) {
        // `Drop` does the work.
    }
}

impl Drop for Collection<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.heap.abort_collection();
        }
    }
}

/// The sweep's table: `SWEEP[freeing][byte]` for one allocation-table
/// byte (four blocks, low bits first) and whether an object being freed
/// runs into it. Bits 0-7: the new byte (MARK to HEAD; HEAD, and the TAILs
/// of a freed object, to FREE); bit 8: an object being freed runs past the
/// byte; then 5-bit counts of live blocks (bits 9-13), freed blocks
/// (14-18), live objects (19-23) and freed objects (24-28), at most 4
/// each, so four entries can be summed without carries. 2 KiB, in flash
/// on the boards.
static SWEEP: [[u32; 256]; 2] = sweep_table();

const fn sweep_table() -> [[u32; 256]; 2] {
    let mut t = [[0u32; 256]; 2];
    let mut f0 = 0;
    while f0 < 2 {
        let mut x = 0;
        while x < 256 {
            let mut freeing = f0 == 1;
            let mut nb = 0u32;
            let (mut lb, mut fb, mut lo, mut fo) = (0u32, 0u32, 0u32, 0u32);
            let mut j = 0;
            while j < 4 {
                let v = ((x >> (2 * j)) & 3) as u8;
                let out = if v == MARK {
                    freeing = false;
                    lo += 1;
                    lb += 1;
                    HEAD
                } else if v == HEAD {
                    freeing = true;
                    fo += 1;
                    fb += 1;
                    FREE
                } else if v == TAIL && freeing {
                    fb += 1;
                    FREE
                } else if v == TAIL {
                    lb += 1;
                    TAIL
                } else {
                    freeing = false;
                    FREE
                };
                nb |= (out as u32) << (2 * j);
                j += 1;
            }
            t[f0][x] = nb | (freeing as u32) << 8 | lb << 9 | fb << 14 | lo << 19 | fo << 24;
            x += 1;
        }
        f0 += 1;
    }
    t
}
