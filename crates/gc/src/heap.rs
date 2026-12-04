//! The heap arena, allocation table (ATB) and allocator.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::NonNull;

use crate::value::{
    blocks_for, Header, Ref, BLOCK_BYTES, MAX_BLOCKS, SCAN_ALL, WORDS_IN_HEAD_BLOCK, WORD_BYTES,
};

/// ATB states, 2 bits per block (MicroPython's allocation table).
pub(crate) const FREE: u8 = 0;
pub(crate) const HEAD: u8 = 1;
pub(crate) const TAIL: u8 = 2;
/// A marked head block; only present while a collection is in progress.
pub(crate) const MARK: u8 = 3;

/// `Heap::hooks` bits.
const HOOK_STRESS: u8 = 1;
const HOOK_WATCH: u8 = 2;

/// Capacity of the fixed mark stack, in entries. An entry is one object
/// being traced, as (next word, end word), and the stack holds the path
/// from a root (ADR 0015 D2), so this is the deepest path marked without
/// the overflow rescan. When it overflows the collector falls back to
/// rescanning the heap, so marking never allocates and never recurses.
pub const MARK_STACK_LEN: usize = 64;

/// Root stack capacity a new heap starts with (see [`Heap::set_root_capacity`]).
pub const DEFAULT_ROOT_CAPACITY: usize = 256;

/// One 16-byte, 16-aligned block of the arena.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub(crate) struct Block([u32; 4]);

/// Why an allocation failed. The VM's response is the same for both (collect,
/// retry, then throw the out-of-memory exception); the distinction is for
/// diagnostics.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AllocError {
    /// No run of free blocks is large enough (or the size is absurd).
    NoSpace,
    /// The allocation would push `used` past the configured limit.
    Limit,
}

/// Accounting snapshot returned by [`Heap::stats`].
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct HeapStats {
    /// Allocatable bytes (the arena minus the reserved block 0).
    pub capacity: usize,
    /// Current cap on `used` (equal to `capacity` unless lowered).
    pub limit: usize,
    /// Bytes in allocated blocks (block granularity).
    pub used: usize,
    /// Highest `used` seen since creation or [`Heap::reset_peak`].
    pub peak: usize,
    /// Successful allocations (including relocating [`Heap::grow`]s).
    pub allocs: u64,
    /// Completed collections.
    pub collections: u32,
    /// Bytes freed by the most recent collection.
    pub freed_last: usize,
    /// Longest pause reported through [`Heap::record_pause`], in µs.
    pub max_pause_us: u32,
    /// Bytes of the region the heap lives in, arena and allocation table:
    /// the [`Heap::from_static`] buffer, or what [`Heap::new`] allocated.
    pub region_bytes: usize,
    /// Bytes claimed by allocations and in-place growth since creation
    /// (block granularity).
    pub bytes_claimed: u64,
    /// Bytes released eagerly since creation: by [`Heap::free`] and
    /// [`Heap::grow`] (shrinking, relocation), not by a collection.
    pub bytes_released_eager: u64,
    /// Net allocation since the last collection: bytes claimed minus bytes
    /// released eagerly since then (0 when more was released).
    pub allocated_since_gc: u64,
    /// Bytes live after the last completed sweep (0 before the first
    /// collection).
    pub live_last: usize,
    /// The longest first-fit search among the allocations made through
    /// [`Heap::alloc_watched`] (while the VM watches allocations), in
    /// allocation-table words (16 blocks each) spanned from the free hint
    /// to where the search stopped.
    pub alloc_search_words_max: u32,
    /// The most blocks swept inside one allocation. Always 0 until the lazy
    /// sweep (ADR 0015 D4) makes allocations sweep.
    pub alloc_sweep_blocks_max: u32,
}

/// Summary of one collection.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CollectStats {
    /// Bytes freed by the sweep.
    pub freed_bytes: usize,
    /// Objects freed by the sweep.
    pub freed_objects: usize,
    /// Bytes still allocated after the sweep.
    pub live_bytes: usize,
    /// Objects still allocated after the sweep.
    pub live_objects: usize,
    /// Objects marked while the mark stack was full. Each had to be found
    /// again by the overflow rescan; 0 means marking never overflowed.
    pub mark_overflows: u32,
    /// Blocks the overflow rescan examined (its cost; 0 without overflows).
    /// About the span of the overflowed objects per downward chain being
    /// followed at once, not per overflow.
    pub rescan_blocks: u32,
}

/// One live object, as yielded by [`Heap::objects`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ObjectInfo {
    /// The object; `r.offset()` is position-independent.
    pub r: Ref,
    /// Its header word.
    pub header: Header,
    /// Allocation size in bytes, header included.
    pub size_bytes: usize,
}

/// A heap invariant violated, as found by [`Heap::verify`]. Block numbers are
/// `offset / 16`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VerifyError {
    /// Block 0 is not FREE (it must never be handed out).
    Block0Used,
    /// A MARK block outside a collection.
    StrayMark(u32),
    /// A TAIL block not preceded by HEAD or TAIL.
    OrphanTail(u32),
    /// The free hint points past a free block.
    BadHint { hint: u32, free_block: u32 },
    /// `used` disagrees with the allocation table.
    UsedMismatch { recorded: usize, counted: usize },
    /// `peak` is below `used`.
    PeakBelowUsed,
    /// The emergency reserve is not a live object.
    BadEmergency,
    /// A traced payload word refers to something that is not a live object.
    DanglingRef { object: Ref, index: u32, word: u32 },
    /// A root-stack slot refers to something that is not a live object.
    DanglingRoot { slot: u32, word: u32 },
}

/// A block-structured, non-moving, mark-and-sweep heap (ADR 0003).
///
/// See the crate documentation for the layout, the rooting discipline and a
/// usage example.
pub struct Heap {
    /// The arena as words; `mem.len() == n_blocks * 4`, 16-byte aligned.
    pub(crate) mem: &'static mut [u32],
    /// The ATB, 4 blocks per byte, low bits first.
    pub(crate) atb: &'static mut [u8],
    /// The allocation backing `mem` and `atb` if this heap owns it.
    owned: Option<NonNull<[Block]>>,
    pub(crate) n_blocks: usize,
    /// Every block in `1..hint` is allocated.
    pub(crate) hint: usize,
    /// No free run of `fit_len` or more blocks lies entirely in
    /// `hint..fit_hint`, so first-fit searches for at least `fit_len`
    /// blocks may start at `fit_hint` (backed up over a free run ending
    /// there). Lowered by every release; reset by a sweep.
    pub(crate) fit_hint: usize,
    pub(crate) fit_len: usize,
    pub(crate) used: usize,
    limit: usize,
    peak: usize,
    allocs: u64,
    pub(crate) collections: u32,
    pub(crate) freed_last: usize,
    max_pause_us: u32,
    /// See [`HeapStats::region_bytes`].
    region_bytes: usize,
    /// [`HeapStats::bytes_claimed`]: the one counter on the allocation
    /// path. Bytes released eagerly follow from it: `claimed = used +
    /// swept + released_eager`, since only `claim` raises `used` and only
    /// `release` and the sweep lower it.
    pub(crate) claimed: u64,
    /// Bytes freed by sweeps since creation.
    pub(crate) swept: u64,
    /// [`HeapStats::live_last`].
    pub(crate) live_last: usize,
    /// [`HeapStats::alloc_search_words_max`].
    search_words_max: u32,
    pub(crate) roots: Vec<u32>,
    pub(crate) root_cap: usize,
    /// Where [`Heap::try_push`] stops: `root_cap - ROOT_RESERVE`.
    pub(crate) root_soft: usize,
    /// (next word, end word) of each object being traced: absolute
    /// indices into `mem` (see `drain`); [`MARK_STACK_LEN`] entries at the
    /// end of the region.
    pub(crate) mark_stack: &'static mut [[u32; 2]],
    pub(crate) msp: usize,
    /// Every object marked while the mark stack was full lies in blocks
    /// `ovf_lo..=ovf_hi`; empty when `ovf_lo > ovf_hi`.
    pub(crate) ovf_lo: usize,
    pub(crate) ovf_hi: usize,
    pub(crate) overflows: u32,
    pub(crate) rescan_blocks: u32,
    /// Offset of the emergency reserve, 0 if none.
    pub(crate) emergency: u32,
    /// Bit 0: gc-stress mode; bit 1: the VM watches every allocation
    /// ([`Heap::set_alloc_watch`]). One byte, so the VM's allocation fast
    /// path tests both with one load ([`Heap::alloc_hooked`]).
    hooks: u8,

    /// A collection is in progress (or was leaked mid-way).
    pub(crate) marking: bool,
}

// SAFETY: `Heap` exclusively owns (or exclusively borrows for 'static) the
// memory behind `mem`, `atb` and `owned`; nothing else aliases it, so moving
// the heap to another thread is sound.
unsafe impl Send for Heap {}

/// ATB bytes needed for `n` blocks, rounded up to whole blocks.
const fn meta_blocks(n: usize) -> usize {
    n.div_ceil(4).div_ceil(BLOCK_BYTES)
}

/// Blocks of the heap's region that hold the mark stack (512 B), after the
/// ATB. In the region rather than in the `Heap` value, because boards keep
/// the VM (and so the `Heap`) in stack frames, some of them twice while a
/// session is opened or closed.
const MARK_STACK_BLOCKS: usize = (MARK_STACK_LEN * 8).div_ceil(BLOCK_BYTES);

impl Heap {
    /// A heap with an arena of `capacity_bytes` (rounded down to 16, at least
    /// one block), allocated with `alloc`. Block 0 is reserved, so
    /// [`capacity`](Self::capacity) is 16 bytes less. The ATB and the mark
    /// stack are allocated in the same 16-aligned allocation.
    ///
    /// # Panics
    ///
    /// If the arena would exceed [`MAX_BLOCKS`] blocks (4 GiB).
    pub fn new(capacity_bytes: usize) -> Heap {
        let n = (capacity_bytes / BLOCK_BYTES).max(1);
        assert!(n <= MAX_BLOCKS, "gc: heap too large");
        let total = n + meta_blocks(n) + MARK_STACK_BLOCKS;
        let raw: *mut [Block] = Box::into_raw(vec![Block([0; 4]); total].into_boxed_slice());
        // SAFETY: `raw` comes from `Box::into_raw`, so it is valid, aligned
        // and unaliased; it is only freed in `Drop`, after `mem` and `atb`
        // (derived from this reference) have been cleared.
        let region: &'static mut [Block] = unsafe { &mut *raw };
        Heap::from_region(region, n, NonNull::new(raw), total * BLOCK_BYTES)
    }

    /// A heap that lives entirely in `buf` (arena, ATB and mark stack), for
    /// boards that place the heap in a dedicated RAM region. The buffer
    /// need not be aligned; up to 15 bytes at each end are skipped. 512
    /// bytes go to the mark stack and about 1/65 of the rest to the ATB.
    /// The root stack is still allocated with
    /// `alloc` (see [`set_root_capacity`](Self::set_root_capacity)).
    ///
    /// The buffer's previous contents are irrelevant: everything the heap
    /// reads is initialised first.
    ///
    /// # Panics
    ///
    /// If the aligned buffer holds fewer than two blocks besides the mark
    /// stack, or more than [`MAX_BLOCKS`] arena blocks.
    pub fn from_static(buf: &'static mut [u8]) -> Heap {
        let region_bytes = buf.len();
        // SAFETY: `Block` is `repr(C)` plain data (`[u32; 4]`) for which
        // every bit pattern is valid, so viewing initialised bytes as blocks
        // is sound; `align_to_mut` handles alignment.
        let (_, region, _) = unsafe { buf.align_to_mut::<Block>() };
        assert!(
            region.len() >= 2 + MARK_STACK_BLOCKS,
            "gc: static heap buffer too small"
        );
        let total = region.len() - MARK_STACK_BLOCKS;
        // About 64/65 of the blocks for the arena (no overflow on 32-bit).
        let mut n = total - total.div_ceil(65);
        while n + meta_blocks(n) > total {
            n -= 1;
        }
        assert!(n <= MAX_BLOCKS, "gc: heap too large");
        Heap::from_region(region, n, None, region_bytes)
    }

    fn from_region(
        region: &'static mut [Block],
        n: usize,
        owned: Option<NonNull<[Block]>>,
        region_bytes: usize,
    ) -> Heap {
        let (arena, rest) = region.split_at_mut(n);
        let (meta, stack) = rest.split_at_mut(rest.len() - MARK_STACK_BLOCKS);
        // SAFETY: as for `mem` below; a block is two `[u32; 2]` entries.
        let mark_stack: &'static mut [[u32; 2]] = unsafe {
            core::slice::from_raw_parts_mut(stack.as_mut_ptr().cast::<[u32; 2]>(), MARK_STACK_LEN)
        };
        // SAFETY: `Block` is `repr(C)` `[u32; 4]` with no padding, so a slice
        // of `n` blocks is exactly `4 * n` initialised, 16-aligned `u32`s.
        let mem: &'static mut [u32] =
            unsafe { core::slice::from_raw_parts_mut(arena.as_mut_ptr().cast::<u32>(), n * 4) };
        // SAFETY: as above, viewed as bytes (align 1, every pattern valid).
        let meta_bytes: &'static mut [u8] = unsafe {
            core::slice::from_raw_parts_mut(
                meta.as_mut_ptr().cast::<u8>(),
                meta.len() * BLOCK_BYTES,
            )
        };
        // Whole 32-bit words (16 blocks each), so that the sweep can step
        // a word at a time; the fields past `n` stay FREE. The metadata
        // blocks hold them: `meta_blocks` rounds up to 16 bytes.
        let atb = &mut meta_bytes[..n.div_ceil(16) * 4];
        atb.fill(0);
        mem[..4].fill(0);
        let capacity = (n - 1) * BLOCK_BYTES;
        Heap {
            mem,
            atb,
            owned,
            n_blocks: n,
            hint: 1,
            fit_hint: 1,
            fit_len: 1,
            used: 0,
            limit: capacity,
            peak: 0,
            allocs: 0,
            collections: 0,
            freed_last: 0,
            max_pause_us: 0,
            region_bytes,
            claimed: 0,
            swept: 0,
            live_last: 0,
            search_words_max: 0,
            roots: Vec::with_capacity(DEFAULT_ROOT_CAPACITY),
            root_cap: DEFAULT_ROOT_CAPACITY,
            root_soft: DEFAULT_ROOT_CAPACITY - crate::roots::ROOT_RESERVE,
            mark_stack,
            msp: 0,
            ovf_lo: usize::MAX,
            ovf_hi: 0,
            overflows: 0,
            rescan_blocks: 0,
            emergency: 0,
            hooks: if cfg!(feature = "stress") {
                HOOK_STRESS
            } else {
                0
            },

            marking: false,
        }
    }

    // ---- allocation table ------------------------------------------------

    #[inline]
    pub(crate) fn atb_get(&self, b: usize) -> u8 {
        (self.atb[b >> 2] >> ((b & 3) * 2)) & 3
    }

    #[inline]
    pub(crate) fn atb_set(&mut self, b: usize, v: u8) {
        let shift = (b & 3) * 2;
        let byte = &mut self.atb[b >> 2];
        *byte = (*byte & !(3 << shift)) | (v << shift);
    }

    /// The allocation table as little-endian words of 16 blocks (the sweep's
    /// view).
    #[inline]
    pub(crate) fn atb_words(&mut self) -> &mut [u32] {
        let len = self.atb.len() / 4;
        let p = self.atb.as_mut_ptr();
        debug_assert!(p as usize % 4 == 0 && self.atb.len() % 4 == 0);
        // SAFETY: the table starts a 16-aligned `Block` region and its
        // length is a multiple of 4 (`from_region`), so it is exactly `len`
        // aligned `u32`s; every bit pattern is a valid `u32`, and the slice
        // borrows `self` mutably, so nothing else aliases it.
        unsafe { core::slice::from_raw_parts_mut(p.cast::<u32>(), len) }
    }

    /// Blocks in the object whose head is block `b` (1 + following TAILs).
    ///
    /// O(object size): walks the ATB, four TAILs per byte where aligned.
    pub(crate) fn object_blocks(&self, b: usize) -> usize {
        /// One ATB byte of four TAIL entries.
        const ALL_TAIL: u8 = TAIL | TAIL << 2 | TAIL << 4 | TAIL << 6;
        let n = self.n_blocks;
        let mut e = b + 1;
        while e < n && e & 3 != 0 {
            if self.atb_get(e) != TAIL {
                return e - b;
            }
            e += 1;
        }
        while e + 4 <= n && self.atb[e >> 2] == ALL_TAIL {
            e += 4;
        }
        while e < n && self.atb_get(e) == TAIL {
            e += 1;
        }
        e - b
    }

    /// O(1) plausibility check that payload word `i` of the live object at
    /// `b` is inside it: the block holding that word is the head or a TAIL.
    /// Necessary, not sufficient (the TAIL may belong to a later object);
    /// used by the debug assertions of the unchecked word accessors so that
    /// they stay O(1).
    #[inline]
    fn word_plausible(&self, b: usize, i: usize) -> bool {
        if !self.is_head(b) {
            return false;
        }
        let t = b + (i + 1) / 4;
        t == b || (t < self.n_blocks && self.atb_get(t) == TAIL)
    }

    #[inline]
    pub(crate) fn is_head(&self, b: usize) -> bool {
        b != 0 && b < self.n_blocks && matches!(self.atb_get(b), HEAD | MARK)
    }

    /// Number of payload words the collector traces in the object at `b`.
    #[inline]
    pub(crate) fn traced_words(&self, b: usize) -> usize {
        let scan = Header::from_bits(self.mem[b * 4]).scan();
        if scan == 0 {
            return 0;
        }
        if scan != SCAN_ALL && scan as usize <= WORDS_IN_HEAD_BLOCK {
            return scan as usize;
        }
        let avail = self.object_blocks(b) * 4 - 1;
        if scan == SCAN_ALL {
            avail
        } else {
            avail.min(scan as usize)
        }
    }

    // ---- allocation ------------------------------------------------------

    /// Allocates an object with `payload_bytes` of payload after the header
    /// (rounded up to whole blocks), zero-filled, with `header` written.
    ///
    /// Never collects: the VM collects with its roots and retries on error.
    /// Payload words start as `0` (`EMPTY`), so a fresh object is always safe
    /// to trace whatever its `scan`.
    pub fn alloc(&mut self, header: Header, payload_bytes: usize) -> Result<Ref, AllocError> {
        let n = match blocks_for(payload_bytes) {
            Some(n) if n < self.n_blocks => n,
            _ => return Err(AllocError::NoSpace),
        };
        if self.used + n * BLOCK_BYTES > self.limit {
            return Err(AllocError::Limit);
        }
        let start = self.find_free(n).ok_or(AllocError::NoSpace)?;
        self.claim(start, start, n);
        self.mem[start * 4] = header.bits();
        self.allocs += 1;
        Ok(Ref::from_block(start))
    }

    /// First fit (the lowest run of `n` free blocks) from the hint; updates
    /// the hint. Requests of at least `fit_len` blocks skip `hint..fit_hint`,
    /// which is known to hold no such run, so a small unusable hole at the
    /// hint does not make every allocation rescan the live heap.
    fn find_free(&mut self, n: usize) -> Option<usize> {
        let mut start = self.hint;
        if n >= self.fit_len && self.fit_hint > self.hint {
            // Back up over a free run ending at `fit_hint`: it may continue
            // past it into a run that fits.
            start = self.fit_hint.min(self.n_blocks);
            while start > self.hint && self.atb_get(start - 1) == FREE {
                start -= 1;
            }
        }
        let skipped = start != self.hint;
        let mut first_free = 0;
        let mut run = 0;
        let mut b = start;
        while b < self.n_blocks {
            if run == 0 && b & 3 == 0 {
                // Skip ATB bytes (4 blocks), and words (16) where aligned,
                // with no FREE (0) field.
                let i = b >> 2;
                if b & 15 == 0 && i + 4 <= self.atb.len() {
                    let w = u32::from_le_bytes([
                        self.atb[i],
                        self.atb[i + 1],
                        self.atb[i + 2],
                        self.atb[i + 3],
                    ]);
                    if (w | (w >> 1)) & 0x5555_5555 == 0x5555_5555 {
                        b += 16;
                        continue;
                    }
                }
                let x = self.atb[i];
                if (x | (x >> 1)) & 0x55 == 0x55 {
                    b += 4;
                    continue;
                }
            }
            if self.atb_get(b) == FREE {
                if first_free == 0 {
                    first_free = b;
                }
                run += 1;
                if run == n {
                    let found = b + 1 - n;
                    // Blocks below `first_free` are all allocated; `claim`
                    // moves the hint past the new object if it starts there.
                    if !skipped {
                        self.hint = first_free;
                    }
                    // No run of `n` blocks lies below `found` (from `hint`).
                    self.fit_hint = found;
                    self.fit_len = if skipped { n.max(self.fit_len) } else { n };

                    return Some(found);
                }
            } else {
                run = 0;
            }
            b += 1;
        }
        if !skipped {
            self.hint = if first_free == 0 {
                self.n_blocks
            } else {
                first_free
            };
        }
        self.fit_hint = self.n_blocks;
        self.fit_len = if skipped { n.max(self.fit_len) } else { n };

        None
    }

    /// [`alloc`](Self::alloc), recording how far its search went
    /// ([`HeapStats::alloc_search_words_max`]): from the free hint to the
    /// end of the object found, or to the end of the heap when nothing fits
    /// (an upper bound: the search may skip a run known to be full). The
    /// VM calls it only while it watches allocations
    /// ([`set_alloc_watch`](Self::set_alloc_watch)), so ordinary
    /// allocations pay nothing for the counter (measured: +0.6% on tier
    /// 1's gc-churn when `find_free` kept it, ADR 0015 M7 status notes).
    pub fn alloc_watched(
        &mut self,
        header: Header,
        payload_bytes: usize,
    ) -> Result<Ref, AllocError> {
        let from = self.hint;
        let r = self.alloc(header, payload_bytes);
        let end = match r {
            Ok(obj) => obj.block() + blocks_for(payload_bytes).unwrap_or(1),
            Err(AllocError::NoSpace) => self.n_blocks,
            Err(AllocError::Limit) => return r,
        };
        let words = end.saturating_sub(from).div_ceil(16) as u32;
        if words > self.search_words_max {
            self.search_words_max = words;
        }
        r
    }

    /// Marks blocks `from..head + n` allocated (HEAD at `head`, TAIL after),
    /// zero-fills them and updates accounting. `from` is `head` for a fresh
    /// object or the old end for an in-place grow.
    fn claim(&mut self, head: usize, from: usize, n: usize) {
        let end = head + n;
        for b in from..end {
            self.atb_set(b, if b == head { HEAD } else { TAIL });
        }
        self.mem[from * 4..end * 4].fill(0);
        if self.hint == from {
            self.hint = end;
        }
        self.used += (end - from) * BLOCK_BYTES;
        self.claimed += ((end - from) * BLOCK_BYTES) as u64;
        if self.used > self.peak {
            self.peak = self.used;
        }
    }

    /// Frees blocks `from..to` and updates accounting. Every caller frees
    /// eagerly (`free`, `grow`); the sweep frees blocks itself.
    fn release(&mut self, from: usize, to: usize) {
        for b in from..to {
            self.atb_set(b, FREE);
        }
        self.used -= (to - from) * BLOCK_BYTES;
        if from < self.hint {
            self.hint = from;
        }
        if from < self.fit_hint {
            self.fit_hint = from;
        }
    }

    /// Frees `r` immediately. Returns `false` (and does nothing) if `r` is
    /// not a live object.
    ///
    /// Only for objects the caller knows are unreferenced (for example an
    /// array's old storage after [`grow`](Self::grow) relocated it); anything
    /// else is left to the collector. A remaining reference would later read
    /// whatever reuses the blocks (memory-safe, but a VM bug that
    /// [`verify`](Self::verify) reports).
    pub fn free(&mut self, r: Ref) -> bool {
        let b = r.block();
        if !self.is_head(b) {
            return false;
        }
        let n = self.object_blocks(b);
        self.release(b, b + n);
        if self.emergency == r.offset() {
            self.emergency = 0;
        }
        true
    }

    /// Resizes `r` to `new_payload_bytes` of payload.
    ///
    /// Shrinks in place; grows in place when the following blocks are free;
    /// otherwise allocates a new object with the same header, copies the old
    /// payload, **frees the old object** and returns the new reference. The
    /// caller must hold the only reference to `r` and update it (if `r` is
    /// the emergency reserve, the heap's record of it follows the move). New
    /// payload bytes are zero. On error `r` is unchanged.
    ///
    /// # Panics
    ///
    /// If `r` is not a live object.
    pub fn grow(&mut self, r: Ref, new_payload_bytes: usize) -> Result<Ref, AllocError> {
        let b = r.block();
        assert!(self.is_head(b), "gc: grow of a non-object");
        let old = self.object_blocks(b);
        let need = match blocks_for(new_payload_bytes) {
            Some(n) if n < self.n_blocks => n,
            _ => return Err(AllocError::NoSpace),
        };
        if need <= old {
            self.release(b + need, b + old);
            return Ok(r);
        }
        if self.used + (need - old) * BLOCK_BYTES > self.limit {
            return Err(AllocError::Limit);
        }
        let end = b + need;
        if end <= self.n_blocks && (b + old..end).all(|i| self.atb_get(i) == FREE) {
            self.claim(b, b + old, need);
            return Ok(r);
        }
        let new = self.alloc(Header::from_bits(self.mem[b * 4]), new_payload_bytes)?;
        let src = b * 4 + 1..(b + old) * 4;
        self.mem.copy_within(src, new.word_index() + 1);
        self.release(b, b + old);
        if self.emergency == r.offset() {
            // The reserve moved; keep naming it, not the freed blocks.
            self.emergency = new.offset();
        }
        Ok(new)
    }

    // ---- object access ---------------------------------------------------

    /// `true` iff `r` names the head of a live object.
    #[inline]
    pub fn is_object(&self, r: Ref) -> bool {
        self.is_head(r.block())
    }

    /// The object's header.
    ///
    /// Debug-asserts that `r` is live; panics if `r` is outside the arena.
    #[inline]
    pub fn header(&self, r: Ref) -> Header {
        debug_assert!(self.is_object(r), "gc: not an object");
        Header::from_bits(self.mem[r.word_index()])
    }

    /// The header, or `None` if `r` is not a live object.
    pub fn try_header(&self, r: Ref) -> Option<Header> {
        if self.is_object(r) {
            Some(Header::from_bits(self.mem[r.word_index()]))
        } else {
            None
        }
    }

    /// The object's kind byte.
    #[inline]
    pub fn kind(&self, r: Ref) -> u8 {
        self.header(r).kind()
    }

    /// Replaces the header's flag byte.
    #[inline]
    pub fn set_flags(&mut self, r: Ref, flags: u8) {
        let h = self.header(r).with_flags(flags);
        self.mem[r.word_index()] = h.bits();
    }

    /// Replaces the header's scan count (for example when an array's live
    /// length changes). Words newly brought into scan must hold valid values.
    #[inline]
    pub fn set_scan(&mut self, r: Ref, scan: u16) {
        let h = self.header(r).with_scan(scan);
        self.mem[r.word_index()] = h.bits();
    }

    /// Payload word `i` (byte offset `4 + 4*i` in the object). O(1).
    ///
    /// Debug-asserts that `r` is live and that word `i`'s block belongs to an
    /// object (an O(1) check; an index running into a *following* object is
    /// not caught, use [`try_word`](Self::try_word) for an exact check).
    /// Always panics rather than reading outside the arena.
    #[inline]
    pub fn word(&self, r: Ref, i: usize) -> u32 {
        debug_assert!(self.word_plausible(r.block(), i), "gc: bad word access");
        self.mem[r.word_index() + 1 + i]
    }

    /// Stores payload word `i`. O(1); same checking as [`word`](Self::word).
    #[inline]
    pub fn set_word(&mut self, r: Ref, i: usize, w: u32) {
        debug_assert!(self.word_plausible(r.block(), i), "gc: bad word access");
        self.mem[r.word_index() + 1 + i] = w;
    }

    /// Payload word `i`, or `None` if `r` is not live or `i` is out of range.
    ///
    /// O(object size), like [`size_blocks`](Self::size_blocks).
    pub fn try_word(&self, r: Ref, i: usize) -> Option<u32> {
        if self.is_object(r) && i < self.payload_words(r) {
            Some(self.mem[r.word_index() + 1 + i])
        } else {
            None
        }
    }

    /// Stores payload word `i`; returns `false` (and stores nothing) if `r`
    /// is not live or `i` is out of range. O(object size).
    pub fn try_set_word(&mut self, r: Ref, i: usize, w: u32) -> bool {
        if self.is_object(r) && i < self.payload_words(r) {
            self.mem[r.word_index() + 1 + i] = w;
            true
        } else {
            false
        }
    }

    /// Blocks the object occupies.
    ///
    /// **O(object size)**: the size is not stored, it is recovered by walking
    /// the allocation table (about 4 blocks per step). The same holds for
    /// [`size_bytes`](Self::size_bytes), [`payload_words`](Self::payload_words),
    /// [`bytes`](Self::bytes) and [`bytes_mut`](Self::bytes_mut). Objects
    /// whose length the VM needs often (strings, arrays, buffers) should keep
    /// it in their payload, and hot loops should take one `bytes` slice
    /// rather than one per element.
    ///
    /// # Panics
    ///
    /// If `r` is outside the arena. Debug-asserts that `r` is live.
    #[inline]
    pub fn size_blocks(&self, r: Ref) -> usize {
        let b = r.block();
        assert!(b < self.n_blocks, "gc: ref outside heap");
        debug_assert!(self.is_head(b), "gc: not an object");
        self.object_blocks(b)
    }

    /// Allocation size in bytes, header included (a multiple of 16).
    #[inline]
    pub fn size_bytes(&self, r: Ref) -> usize {
        self.size_blocks(r) * BLOCK_BYTES
    }

    /// Payload capacity in words (`size_bytes / 4 - 1`).
    #[inline]
    pub fn payload_words(&self, r: Ref) -> usize {
        self.size_blocks(r) * 4 - 1
    }

    /// The raw payload bytes (everything after the header), in native byte
    /// order. O(object size) to find the end; see
    /// [`size_blocks`](Self::size_blocks).
    pub fn bytes(&self, r: Ref) -> &[u8] {
        let n = self.size_blocks(r);
        let start = r.offset() as usize + WORD_BYTES;
        &self.arena_bytes()[start..start + n * BLOCK_BYTES - WORD_BYTES]
    }

    /// The raw payload bytes, mutable. O(object size), like
    /// [`bytes`](Self::bytes).
    pub fn bytes_mut(&mut self, r: Ref) -> &mut [u8] {
        let n = self.size_blocks(r);
        let start = r.offset() as usize + WORD_BYTES;
        &mut self.arena_bytes_mut()[start..start + n * BLOCK_BYTES - WORD_BYTES]
    }

    /// `len` payload bytes starting at payload byte `from`, in O(1).
    ///
    /// For objects that keep their own length in the payload (strings,
    /// buffers), where [`bytes`](Self::bytes) would walk the allocation
    /// table to find the object's end. Debug-asserts that `r` is live and
    /// that the last byte lies in the object's blocks (an O(1) check, like
    /// [`word`](Self::word)); always panics rather than reading outside the
    /// arena.
    #[inline]
    pub fn payload(&self, r: Ref, from: usize, len: usize) -> &[u8] {
        let start = r.offset() as usize + WORD_BYTES + from;
        debug_assert!(
            len == 0 || self.word_plausible(r.block(), (from + len - 1) / WORD_BYTES),
            "gc: bad payload access"
        );
        &self.arena_bytes()[start..start + len]
    }

    /// Mutable form of [`payload`](Self::payload).
    #[inline]
    pub fn payload_mut(&mut self, r: Ref, from: usize, len: usize) -> &mut [u8] {
        let start = r.offset() as usize + WORD_BYTES + from;
        debug_assert!(
            len == 0 || self.word_plausible(r.block(), (from + len - 1) / WORD_BYTES),
            "gc: bad payload access"
        );
        &mut self.arena_bytes_mut()[start..start + len]
    }

    fn arena_bytes(&self) -> &[u8] {
        let m: &[u32] = self.mem;
        // SAFETY: `u8` has alignment 1 and every `u32` byte is initialised;
        // the byte slice covers exactly the same memory and borrows `self`.
        unsafe { core::slice::from_raw_parts(m.as_ptr().cast::<u8>(), m.len() * WORD_BYTES) }
    }

    fn arena_bytes_mut(&mut self) -> &mut [u8] {
        let m: &mut [u32] = self.mem;
        // SAFETY: as in `arena_bytes`; any byte pattern is a valid `u32`, so
        // writes through the byte view cannot create invalid values.
        unsafe {
            core::slice::from_raw_parts_mut(m.as_mut_ptr().cast::<u8>(), m.len() * WORD_BYTES)
        }
    }

    // ---- accounting ------------------------------------------------------

    /// Allocatable bytes: the arena minus block 0.
    #[inline]
    pub fn capacity(&self) -> usize {
        (self.n_blocks - 1) * BLOCK_BYTES
    }

    /// Bytes in allocated blocks.
    #[inline]
    pub fn used(&self) -> usize {
        self.used
    }

    /// Highest `used` seen.
    #[inline]
    pub fn peak(&self) -> usize {
        self.peak
    }

    /// Resets `peak` to the current `used` (for per-benchmark peaks).
    pub fn reset_peak(&mut self) {
        self.peak = self.used;
    }

    /// The current cap on `used`.
    #[inline]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Caps `used` at `bytes` (clamped to `capacity`), to emulate a smaller
    /// MCU heap on the host. Existing objects stay; a limit below `used`
    /// just makes further allocations fail with [`AllocError::Limit`].
    pub fn set_limit(&mut self, bytes: usize) {
        self.limit = bytes.min(self.capacity());
    }

    /// Records a collection pause measured by the caller's clock; keeps the
    /// maximum.
    pub fn record_pause(&mut self, us: u32) {
        if us > self.max_pause_us {
            self.max_pause_us = us;
        }
    }

    /// A snapshot of the accounting counters.
    pub fn stats(&self) -> HeapStats {
        HeapStats {
            capacity: self.capacity(),
            limit: self.limit,
            used: self.used,
            peak: self.peak,
            allocs: self.allocs,
            collections: self.collections,
            freed_last: self.freed_last,
            max_pause_us: self.max_pause_us,
            region_bytes: self.region_bytes,
            bytes_claimed: self.claimed,
            bytes_released_eager: self.claimed - self.swept - self.used as u64,
            // `used` was `live_last` when the last collection ended; since
            // then only claims raised it and eager releases lowered it.
            allocated_since_gc: self.used.saturating_sub(self.live_last) as u64,
            live_last: self.live_last,
            alloc_search_words_max: self.search_words_max,
            alloc_sweep_blocks_max: 0,
        }
    }

    /// Size in bytes of the largest run of free blocks (fragmentation
    /// diagnostics; not limited by [`limit`](Self::limit)).
    pub fn largest_free_bytes(&self) -> usize {
        let (mut best, mut run) = (0, 0);
        for b in 1..self.n_blocks {
            if self.atb_get(b) == FREE {
                run += 1;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
        best * BLOCK_BYTES
    }

    /// Whether the VM should collect before every allocation (gc-stress
    /// mode). Defaults to the `stress` cargo feature. The heap itself never
    /// collects.
    #[inline]
    pub fn stress(&self) -> bool {
        self.hooks & HOOK_STRESS != 0
    }

    /// Turns gc-stress mode on or off at run time.
    pub fn set_stress(&mut self, on: bool) {
        self.set_hook(HOOK_STRESS, on);
    }

    /// Whether the VM watches every allocation (it times them while a GC
    /// trace asks for it, ADR 0015 D9). The heap itself only keeps the flag.
    #[inline]
    pub fn alloc_watch(&self) -> bool {
        self.hooks & HOOK_WATCH != 0
    }

    /// Sets [`alloc_watch`](Self::alloc_watch).
    pub fn set_alloc_watch(&mut self, on: bool) {
        self.set_hook(HOOK_WATCH, on);
    }

    /// Stress mode or the allocation watch is on: the VM's allocation
    /// takes its slow path. One test for both.
    #[inline]
    pub fn alloc_hooked(&self) -> bool {
        self.hooks != 0
    }

    fn set_hook(&mut self, bit: u8, on: bool) {
        if on {
            self.hooks |= bit;
        } else {
            self.hooks &= !bit;
        }
    }

    // ---- emergency reserve -----------------------------------------------

    /// Sets aside an object of `payload_bytes` (kind 0, scan 0) that the
    /// collector keeps alive, replacing any previous reserve. On final OOM
    /// the VM calls [`release_emergency`](Self::release_emergency) so that
    /// allocating the out-of-memory exception succeeds, and reserves again
    /// once the exception has been handled.
    pub fn reserve_emergency(&mut self, payload_bytes: usize) -> Result<(), AllocError> {
        self.release_emergency();
        let r = self.alloc(Header::new(0, 0, 0), payload_bytes)?;
        self.emergency = r.offset();
        Ok(())
    }

    /// Frees the emergency reserve. Returns `false` if none was held.
    pub fn release_emergency(&mut self) -> bool {
        match self.emergency() {
            Some(r) => self.free(r),
            None => false,
        }
    }

    /// The emergency reserve, if held (lets heap dumps label it).
    pub fn emergency(&self) -> Option<Ref> {
        Ref::from_word(self.emergency)
    }

    // ---- debugging -------------------------------------------------------

    /// Iterates over live objects in address order. Offsets are relative to
    /// the heap base, so dumps are position-independent.
    pub fn objects(&self) -> Objects<'_> {
        Objects {
            heap: self,
            next: 1,
        }
    }

    /// Checks every heap invariant: block 0 free, no MARK outside a
    /// collection, no orphan TAIL, hint and `used` consistent with the ATB,
    /// the emergency reserve live, and every traced payload word and
    /// root-stack slot that looks like a heap reference naming a live
    /// object. O(heap); meant for tests and gc-stress mode.
    pub fn verify(&self) -> Result<(), VerifyError> {
        if self.atb_get(0) != FREE {
            return Err(VerifyError::Block0Used);
        }
        let mut counted = 0;
        let mut in_object = false;
        for b in 1..self.n_blocks {
            match self.atb_get(b) {
                FREE => {
                    if b < self.hint {
                        return Err(VerifyError::BadHint {
                            hint: self.hint as u32,
                            free_block: b as u32,
                        });
                    }
                    in_object = false;
                    continue;
                }
                MARK if !self.marking => return Err(VerifyError::StrayMark(b as u32)),
                TAIL if !in_object => return Err(VerifyError::OrphanTail(b as u32)),
                _ => {}
            }
            in_object = true;
            counted += BLOCK_BYTES;
        }
        if counted != self.used {
            return Err(VerifyError::UsedMismatch {
                recorded: self.used,
                counted,
            });
        }
        if self.peak < self.used {
            return Err(VerifyError::PeakBelowUsed);
        }
        if self.emergency != 0
            && !self.is_head(Ref::from_word(self.emergency).map_or(0, Ref::block))
        {
            return Err(VerifyError::BadEmergency);
        }
        let live = |w: u32| !crate::is_heap_ref(w) || self.is_head(crate::ref_of(w).block());
        for obj in self.objects() {
            let base = obj.r.word_index() + 1;
            for i in 0..self.traced_words(obj.r.block()) {
                let w = self.mem[base + i];
                if !live(w) {
                    return Err(VerifyError::DanglingRef {
                        object: obj.r,
                        index: i as u32,
                        word: w,
                    });
                }
            }
        }
        for (slot, &w) in self.roots.iter().enumerate() {
            if !live(w) {
                return Err(VerifyError::DanglingRoot {
                    slot: slot as u32,
                    word: w,
                });
            }
        }
        Ok(())
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        if let Some(region) = self.owned.take() {
            self.mem = &mut [];
            self.atb = &mut [];
            self.mark_stack = &mut [];
            // SAFETY: `region` came from `Box::into_raw` in `new` and is freed
            // exactly once (`owned` was taken); the references derived from
            // it have just been replaced, so nothing uses it afterwards.
            drop(unsafe { Box::from_raw(region.as_ptr()) });
        }
    }
}

/// Iterator over live objects; see [`Heap::objects`].
pub struct Objects<'h> {
    heap: &'h Heap,
    next: usize,
}

impl Iterator for Objects<'_> {
    type Item = ObjectInfo;

    fn next(&mut self) -> Option<ObjectInfo> {
        let h = self.heap;
        while self.next < h.n_blocks {
            let b = self.next;
            if h.is_head(b) {
                let n = h.object_blocks(b);
                self.next = b + n;
                return Some(ObjectInfo {
                    r: Ref::from_block(b),
                    header: Header::from_bits(h.mem[b * 4]),
                    size_bytes: n * BLOCK_BYTES,
                });
            }
            self.next += 1;
        }
        None
    }
}
