//! Mark-and-sweep with a fixed mark stack and rescan-on-overflow.

use crate::heap::{
    CollectStats, Heap, FREE, HEAD, MARK, MARK_STACK_LEN, SWEEP_CHUNK_WORDS, TAIL, WORD_BLOCKS,
};
use crate::value::{is_heap_ref, BLOCK_BYTES};

/// An in-progress collection; see [`Heap::begin_collection`].
///
/// The root stack and the emergency reserve are already marked when this is
/// created. Mark the VM's roots with [`mark`](Self::mark), complete the
/// marking with [`rescan`](Self::rescan) (the overflow rescan; optional, so
/// that a caller can time it as its own phase), then call
/// [`finish`](Self::finish) to sweep the whole heap now, or
/// [`finish_lazy`](Self::finish_lazy) to leave the sweep to allocation and
/// idle time (ADR 0015 D4).
///
/// Only `finish` and `finish_lazy` free. A collection dropped unfinished (for example because
/// root enumeration returned early through `?`, or unwound) is **aborted**:
/// its marks are cleared and nothing is freed, because the roots not yet
/// marked may still reach live objects. [`abort`](Self::abort) does the same
/// explicitly.
pub struct Collection<'h> {
    heap: &'h mut Heap,
    done: bool,
}

impl Heap {
    /// Starts a collection: finishes a pending lazy sweep, marks the root
    /// stack and the emergency reserve and returns a handle for marking
    /// further roots. This lets the VM enumerate its roots without
    /// collecting them into a buffer.
    pub fn begin_collection(&mut self) -> Collection<'_> {
        // An incremental marking in progress is abandoned (counted as a
        // fallback): this collection marks from scratch, stop-the-world,
        // so it frees what the snapshot kept (ADR 0015 D8 prototype).
        #[cfg(feature = "incremental")]
        if self.inc.active {
            self.inc_abandon();
        }
        self.finish_sweep();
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
        // The remembered set: sealed objects that refer to newer ones
        // (ADR 0015 D7). The rest of the immortal prefix is never traced.
        self.trace_dirty();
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

    /// [`abort_collection`](Self::abort_collection), for the seal.
    pub(crate) fn abort_marking(&mut self) {
        self.abort_collection();
    }

    /// Abandons an unfinished collection: clears every mark and frees
    /// nothing, leaving the heap as it was before `begin_collection`.
    /// Immortal objects keep their sticky MARK (ADR 0015 D7).
    fn abort_collection(&mut self) {
        for b in 1..self.n_blocks {
            if self.atb_get(b) == MARK && !self.is_immortal(b) {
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
    pub(crate) fn mark_root(&mut self, word: u32) {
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
    pub(crate) fn mark_new(&mut self, word: u32) -> Option<usize> {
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
    pub(crate) fn traced_range(&self, b: usize) -> [u32; 2] {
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
            // An immortal object is never re-traced (ADR 0015 D7): its
            // newer children are the dirty ones', traced as roots. Without
            // this an overflow below `boot_top` re-traced the prefix.
            if self.atb_get(b) == MARK && !self.is_immortal(b) {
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

    /// Sweeps from block `from` (nothing being freed there) to the end of
    /// table word `nominal - 1` and then on to the end of an object being
    /// freed across that point (R2: a chunk ends at an object boundary, so
    /// the next one starts with nothing being freed and keeps a TAIL at its
    /// start). MARK becomes HEAD, unmarked objects become FREE. Adds the
    /// counts to `acc` and returns the block after the last one swept.
    ///
    /// Table-driven (ADR 0015 D2): one allocation-table word (16 blocks)
    /// per step. A word of FREE blocks is skipped, and so is a word of
    /// TAILs (the middle of a large object: kept or freed whole); any
    /// other word takes four lookups in [`SWEEP`], one per table byte,
    /// which give the new byte, whether an object being freed continues
    /// into the next byte, and the byte's live and freed counts. Only a
    /// chunk's first word (when it starts inside one) goes field by field.
    ///
    /// The sweep does not feed the free lists (ADR 0015 step 2 measured it
    /// on tier 1: no gain in the programs' totals or the longest search,
    /// and a third more sweep work inside an allocation); `free` does.
    fn sweep_words(&mut self, from: usize, nominal: usize, acc: &mut SweepAcc) -> usize {
        const ALL_TAIL: u32 = 0xAAAA_AAAA;
        let n_words = self.atb.len() / 4;
        let mut wi = from / WORD_BLOCKS;
        let mut freeing = 0usize;
        let skip = from % WORD_BLOCKS;
        if skip != 0 {
            // The fields below `from` are swept already: field by field.
            let old = self.atb_word(wi);
            let mut new = old;
            for j in skip..WORD_BLOCKS {
                let v = (old >> (2 * j)) & 3;
                let out = match v as u8 {
                    MARK => {
                        freeing = 0;
                        acc.live_blocks += 1;
                        acc.live_objects += 1;
                        // An immortal object keeps its MARK (ADR 0015 D7).
                        if self.is_immortal(wi * WORD_BLOCKS + j) {
                            MARK
                        } else {
                            HEAD
                        }
                    }
                    HEAD => {
                        freeing = 1;
                        acc.freed_blocks += 1;
                        acc.freed_objects += 1;
                        FREE
                    }
                    TAIL if freeing != 0 => {
                        acc.freed_blocks += 1;
                        FREE
                    }
                    TAIL => {
                        acc.live_blocks += 1;
                        TAIL
                    }
                    _ => {
                        freeing = 0;
                        FREE
                    }
                };
                new = (new & !(3 << (2 * j))) | (u32::from(out) << (2 * j));
            }
            self.store_swept(wi, old, new, !0u32 << (2 * skip), acc);
            wi += 1;
        }
        while wi < n_words && wi < nominal {
            let old = self.atb_word(wi);
            let new = if old == 0 {
                freeing = 0;
                0
            } else if old == ALL_TAIL {
                if freeing == 0 {
                    acc.live_blocks += 16;
                    wi += 1;
                    continue;
                }
                acc.freed_blocks += 16;
                0
            } else {
                let (mut nw, mut sum) = (0u32, 0u32);
                for k in 0..4 {
                    let e = SWEEP[freeing][((old >> (8 * k)) & 0xFF) as usize];
                    nw |= (e & 0xFF) << (8 * k);
                    freeing = ((e >> 8) & 1) as usize;
                    sum += e >> 9;
                }
                acc.live_blocks += (sum & 31) as usize;
                acc.freed_blocks += ((sum >> 5) & 31) as usize;
                acc.live_objects += ((sum >> 10) & 31) as usize;
                acc.freed_objects += ((sum >> 15) & 31) as usize;
                if wi * WORD_BLOCKS < self.seal_top() {
                    // Immortal objects keep their MARK (ADR 0015 D7).
                    nw |= self.immortal_fields(wi);
                }
                nw
            };
            self.store_swept(wi, old, new, !0, acc);
            wi += 1;
        }
        let mut end = wi * WORD_BLOCKS;
        // R2: run on to the end of an object being freed across the end.
        while freeing != 0 && wi < n_words {
            let old = self.atb_word(wi);
            if old == ALL_TAIL {
                acc.freed_blocks += 16;
                self.store_swept(wi, old, 0, !0, acc);
                wi += 1;
                end = wi * WORD_BLOCKS;
                continue;
            }
            // Its last TAILs: the TAIL fields at the bottom of the word.
            // Bit 2j: field j is TAIL (10).
            let tails = (old >> 1) & !old & 0x5555_5555;
            let k = ((tails | 0xAAAA_AAAA).trailing_ones() / 2) as usize;
            let mask = (1u32 << (2 * k)) - 1; // k < 16
            acc.freed_blocks += k;
            self.store_swept(wi, old, old & !mask, mask, acc);
            end = wi * WORD_BLOCKS + k;
            freeing = 0;
        }
        end.min(self.n_blocks)
    }

    /// Stores swept table word `wi` (`old` -> `new`) and notes the first
    /// free block among the fields in `fields` (both bits of each field
    /// swept now).
    #[inline(always)]
    fn store_swept(&mut self, wi: usize, old: u32, new: u32, fields: u32, acc: &mut SweepAcc) {
        if new != old {
            self.atb_words()[wi] = new.to_le();
        }
        if acc.first_free != 0 {
            return;
        }
        // Bit 2j is set iff block j of this word is FREE; block 0 of the
        // heap and the fields past the last block never count.
        let mut f = !(new | (new >> 1)) & 0x5555_5555 & fields;
        if wi == 0 {
            f &= !1;
        }
        let base = wi * WORD_BLOCKS;
        if base + WORD_BLOCKS > self.n_blocks {
            f &= (1u32 << (2 * (self.n_blocks - base))) - 1;
        }
        if f != 0 {
            acc.first_free = base + (f.trailing_zeros() / 2) as usize;
        }
    }

    /// The whole sweep at once (see [`Collection::finish`]): fills `s`'s
    /// live and freed counts and returns the first free block (0 when
    /// none).
    fn sweep(&mut self, s: &mut CollectStats) -> usize {
        let mut acc = SweepAcc::default();
        let n_words = self.atb.len() / 4;
        self.sweep_words(0, n_words, &mut acc);
        s.live_bytes = acc.live_blocks * BLOCK_BYTES;
        s.freed_bytes = acc.freed_blocks * BLOCK_BYTES;
        s.live_objects = acc.live_objects;
        s.freed_objects = acc.freed_objects;
        acc.first_free
    }

    /// Whether a lazy sweep is pending (ADR 0015 D4).
    #[inline]
    pub fn sweep_pending(&self) -> bool {
        self.sweep_ptr < self.n_blocks
    }

    /// Sweeps the next chunk of a pending lazy sweep ([`SWEEP_CHUNK_WORDS`]
    /// table words, run on to an object boundary) and returns the blocks it
    /// covered (0 when none is pending). The hints come down to the
    /// chunk's first free block. The last chunk completes the sweep:
    /// `heap-live` and `freed_last` are then known, and the threshold
    /// counts again from the collection.
    pub fn sweep_chunk(&mut self) -> usize {
        self.sweep_some(SWEEP_CHUNK_WORDS)
    }

    /// Finishes a pending lazy sweep (all remaining chunks at once).
    pub fn finish_sweep(&mut self) {
        let n_words = self.atb.len() / 4;
        self.sweep_some(n_words);
    }

    fn sweep_some(&mut self, words: usize) -> usize {
        if !self.sweep_pending() {
            return 0;
        }
        let mut acc = SweepAcc::default();
        let from = self.sweep_ptr;
        let w0 = from / WORD_BLOCKS;
        let next = self.sweep_words(from, w0 + words, &mut acc);
        let freed = acc.freed_blocks * BLOCK_BYTES;
        debug_assert!(self.used >= freed);
        self.used -= freed;
        self.swept += freed as u64;
        self.sweep_freed += acc.freed_blocks;
        let ff = acc.first_free;
        self.chunk_freed = acc.freed_blocks;
        if ff != 0 {
            if ff < self.hint {
                self.hint = ff;
            }
            self.lower_fit(ff);
        }
        self.sweep_ptr = next;
        #[cfg(feature = "incremental")]
        {
            self.black_from = next;
        }
        if !self.sweep_pending() {
            self.freed_last = self.sweep_freed * BLOCK_BYTES;
            self.live_last = self.used;
            #[cfg(feature = "incremental")]
            self.inc_sweep_done();
        }
        self.update_alloc_limit();
        next - from
    }

    /// Ends marking (rescan included) and resets what every collection
    /// resets; the caller sweeps.
    fn end_marking(&mut self) -> CollectStats {
        self.rescan_overflowed();
        debug_assert!(self.msp == 0 && self.ovf_lo > self.ovf_hi);
        self.collections += 1;
        self.marking = false;
        CollectStats {
            mark_overflows: self.overflows,
            rescan_blocks: self.rescan_blocks,
            ..CollectStats::default()
        }
    }

    /// Completes marking, then sweeps (see [`Collection::finish`]).
    fn finish_collection(&mut self) -> CollectStats {
        let mut s = self.end_marking();
        let first_free = self.sweep(&mut s);
        debug_assert_eq!(self.used, s.live_bytes + s.freed_bytes);
        self.used = s.live_bytes;
        self.hint = if first_free == 0 {
            self.n_blocks
        } else {
            first_free
        };
        self.fit = [(self.hint, 1); 2];
        self.freed_last = s.freed_bytes;
        self.live_last = s.live_bytes;
        self.swept += s.freed_bytes as u64;
        self.gc_base = self.used as u64 + self.swept;
        #[cfg(feature = "incremental")]
        {
            self.inc.used_mark_end = self.used;
            self.sweep_freed = 0;
            self.inc_sweep_done();
        }
        self.update_alloc_limit();
        s
    }

    /// Completes marking and leaves the sweep pending (see
    /// [`Collection::finish_lazy`]).
    pub(crate) fn finish_collection_lazy(&mut self) -> CollectStats {
        let mut s = self.end_marking();
        s.lazy = true;
        self.sweep_ptr = 0;
        self.sweep_freed = 0;
        #[cfg(feature = "incremental")]
        {
            self.black_from = 0;
        }
        #[cfg(feature = "incremental")]
        {
            self.inc.used_mark_end = self.used;
        }
        // `used + swept` stays constant while the sweep frees garbage, so
        // the net count starts here.
        self.gc_base = self.used as u64 + self.swept;
        self.update_alloc_limit();
        s
    }
}

/// Counts of a sweep (or of one chunk).
#[derive(Default)]
struct SweepAcc {
    live_blocks: usize,
    freed_blocks: usize,
    live_objects: usize,
    freed_objects: usize,
    /// The first free block seen (0: none).
    first_free: usize,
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

    /// Completes marking (including overflow rescans), sweeps the whole
    /// heap, and returns the collection's statistics.
    pub fn finish(mut self) -> CollectStats {
        self.done = true;
        self.heap.finish_collection()
    }

    /// Completes marking (including overflow rescans) and leaves the sweep
    /// to run lazily (ADR 0015 D4): allocations sweep the next chunk when
    /// the free lists and the swept region cannot serve them
    /// ([`Heap::sweep_chunk`]), idle time sweeps on, and the next
    /// collection finishes what is left first. Until then `used` still
    /// counts the garbage not reached, and the statistics' live and freed
    /// counts are 0 ([`CollectStats::lazy`]).
    pub fn finish_lazy(mut self) -> CollectStats {
        self.done = true;
        self.heap.finish_collection_lazy()
    }

    /// Completes marking and **seals** what it reached (ADR 0015 D7), at
    /// the end of boot: every marked object below `boot_top` (the block
    /// after the highest marked object) except frames
    /// ([`Heap::set_frame_kind`]) becomes **immortal**. It keeps a sticky
    /// MARK; the collector never traces, rescans, unmarks or sweeps it, and
    /// references into it end the mark. Nothing is swept: the garbage
    /// stays allocated until the next collection frees it, as it would
    /// have without the seal (so a program that never collects allocates
    /// above the boot set, not in its holes). Not counted in
    /// [`HeapStats::collections`](crate::HeapStats::collections).
    ///
    /// From then on [`Heap::set_word`] checks stores into objects below
    /// `boot_top`: a reference to a newer object stored into an immortal
    /// one makes it **dirty**, and every collection traces the dirty
    /// objects as roots (clearing the bit of one that no longer refers to
    /// a newer object). [`Heap::free`] and a relocating [`Heap::grow`]
    /// clear an object's bits. Sealing again extends the seal with what is
    /// marked then. On `Err` (no Rust heap for the bitmaps) the marking is
    /// aborted: nothing new is sealed and the heap works as before.
    pub fn seal(mut self) -> Result<crate::SealStats, crate::AllocError> {
        self.done = true;
        self.heap.rescan_overflowed();
        self.heap.seal_marked()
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
