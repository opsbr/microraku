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

    /// Empties the range of marked-but-untraced objects (see `mark_word`).
    #[inline]
    fn reset_overflow_range(&mut self) {
        self.ovf_lo = usize::MAX;
        self.ovf_hi = 0;
    }

    #[inline]
    fn mark_root(&mut self, word: u32) {
        self.mark_word(word);
        self.drain();
    }

    /// Marks the object `word` refers to, if any, and queues it for tracing.
    #[inline]
    fn mark_word(&mut self, word: u32) {
        if !is_heap_ref(word) {
            return;
        }
        let b = (word >> 4) as usize;
        // Stale or bogus references (outside the heap, FREE or TAIL blocks)
        // are ignored; `verify` reports them.
        if b >= self.n_blocks || self.atb_get(b) != HEAD {
            return;
        }
        self.atb_set(b, MARK);
        if self.mem[b * 4] >> 16 == 0 {
            return;
        }
        if self.msp < MARK_STACK_LEN {
            self.mark_stack[self.msp] = b as u32;
            self.msp += 1;
        } else {
            // Marked but not traced: record where, so the rescan only has to
            // look at `ovf_lo..=ovf_hi`.
            self.overflows = self.overflows.saturating_add(1);
            self.ovf_lo = self.ovf_lo.min(b);
            self.ovf_hi = self.ovf_hi.max(b);
        }
    }

    fn drain(&mut self) {
        while self.msp > 0 {
            self.msp -= 1;
            let b = self.mark_stack[self.msp] as usize;
            self.trace(b);
        }
    }

    fn trace(&mut self, b: usize) {
        let base = b * 4 + 1;
        for i in 0..self.traced_words(b) {
            let w = self.mem[base + i];
            self.mark_word(w);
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
                self.trace(b);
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

    /// Completes marking, then sweeps (see [`Collection::finish`]).
    fn finish_collection(&mut self) -> CollectStats {
        self.rescan_overflowed();
        debug_assert!(self.msp == 0 && self.ovf_lo > self.ovf_hi);

        let mut s = CollectStats {
            mark_overflows: self.overflows,
            rescan_blocks: self.rescan_blocks,
            ..CollectStats::default()
        };
        let (mut live_blocks, mut freed_blocks) = (0, 0);
        let mut first_free = 0;
        let mut freeing = false;
        for b in 1..self.n_blocks {
            match self.atb_get(b) {
                MARK => {
                    self.atb_set(b, HEAD);
                    freeing = false;
                    s.live_objects += 1;
                    live_blocks += 1;
                }
                HEAD => {
                    self.atb_set(b, FREE);
                    freeing = true;
                    s.freed_objects += 1;
                    freed_blocks += 1;
                }
                TAIL if freeing => {
                    self.atb_set(b, FREE);
                    freed_blocks += 1;
                }
                TAIL => live_blocks += 1,
                _ => freeing = false,
            }
            if first_free == 0 && self.atb_get(b) == FREE {
                first_free = b;
            }
        }
        s.live_bytes = live_blocks * BLOCK_BYTES;
        s.freed_bytes = freed_blocks * BLOCK_BYTES;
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
