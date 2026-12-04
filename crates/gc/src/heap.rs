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
/// A marked head block: during marking, and after it in the region the
/// lazy sweep has not reached yet (a live object, ADR 0015 D4).
pub(crate) const MARK: u8 = 3;

/// Blocks per allocation-table word (the sweep's and the search's step).
pub(crate) const WORD_BLOCKS: usize = 16;

/// Nominal table words a lazy-sweep chunk covers (64 table bytes, 256
/// blocks, ADR 0015 D4); a chunk runs on to the end of an object being
/// freed across its end (rule R2).
pub const SWEEP_CHUNK_WORDS: usize = 16;

/// Size classes of the free lists: runs of 1 to `FREE_LISTS` blocks.
pub const FREE_LISTS: usize = 4;

/// [`HeapStats::threshold`] when no threshold is set.
pub const NO_THRESHOLD: usize = usize::MAX;

/// `Heap::lock_allow` when no kind is exempt from the lock.
const LOCK_ALLOW_NONE: u16 = 0x100;

/// `Heap::frame_kind` before the VM names its frame kind.
const NO_FRAME_KIND: u16 = 0x100;

/// Capacity of the fixed mark stack, in entries. An entry is one object
/// being traced, as (next word, end word), and the stack holds the path
/// from a root (ADR 0015 D2), so this is the deepest path marked without
/// the overflow rescan. When it overflows the collector falls back to
/// rescanning the heap, so marking never allocates and never recurses.
pub const MARK_STACK_LEN: usize = 64;

/// Root stack capacity a new heap starts with (see [`Heap::set_root_capacity`]).
pub const DEFAULT_ROOT_CAPACITY: usize = 256;

/// The work of one allocation's slow path (ADR 0015 D9).
#[derive(Default)]
pub(crate) struct AllocWork {
    search_words: u32,
    sweep_blocks: u32,
    sweep_ticks: u32,
}

/// One 16-byte, 16-aligned block of the arena.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub(crate) struct Block([u32; 4]);

/// Why an allocation failed. The VM's response to `NoSpace` and `Limit` is
/// the same (collect, retry, then throw the out-of-memory exception); the
/// distinction is for diagnostics. `Threshold` asks for a collection
/// before the heap is full ([`Heap::set_threshold`]); `Locked` is a bug
/// report ([`Heap::lock`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AllocError {
    /// No run of free blocks is large enough (or the size is absurd).
    NoSpace,
    /// The allocation would push `used` past the configured limit.
    Limit,
    /// More than the threshold has been allocated (net) since the last
    /// collection: collect, then retry. Never returned for the first
    /// allocation after a collection.
    Threshold,
    /// The heap is locked ([`Heap::lock`]).
    Locked,
    /// The incremental collector (ADR 0015 D8 prototype) wants a step
    /// before this allocation: start marking (free memory fell below the
    /// headroom) or assist it. The VM runs [`Heap::inc_start`] or
    /// [`Heap::inc_step`] and retries.
    #[cfg(feature = "incremental")]
    Incremental,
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
    /// The most allocation-table words (16 blocks each) the first-fit
    /// search visited in one allocation (allocations served by a free list
    /// visit none).
    pub alloc_search_words_max: u32,
    /// The most blocks the lazy sweep covered inside one allocation.
    pub alloc_sweep_blocks_max: u32,
    /// The longest search of an allocation off the fast path (the free
    /// lists, the first-fit search and the claim, the lazy sweep inside it
    /// left out), in ticks of the clock given to [`Heap::set_alloc_clock`]
    /// (0 without one).
    pub alloc_max_ticks: u32,
    /// The most lazy-sweep ticks inside one allocation (0 without a clock).
    pub alloc_sweep_max_ticks: u32,
    /// The lazy sweep has not finished: `heap-used` still counts the
    /// garbage it has not reached.
    pub sweep_pending: bool,
    /// The collection threshold in bytes ([`NO_THRESHOLD`]: off).
    pub threshold: usize,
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
    /// The sweep was left to run lazily ([`Collection::finish_lazy`]): the
    /// four counts above it are 0.
    ///
    /// [`Collection::finish_lazy`]: crate::Collection::finish_lazy
    pub lazy: bool,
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
    /// A MARK block outside a collection (and below the lazy sweep).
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
    /// A traced payload word refers to something that is not a live object
    /// (or to garbage the lazy sweep has not freed yet).
    DanglingRef { object: Ref, index: u32, word: u32 },
    /// An immortal block (ADR 0015 D7) that is not a marked object head.
    BadImmortal(u32),
    /// A dirty bit on a block that is not immortal.
    StrayDirty(u32),
    /// A clean immortal object holds a reference to an object that is not
    /// immortal: a store into it missed the store check (the remembered
    /// set is incomplete, ADR 0015 D7).
    MissedStore { object: Ref, index: u32, word: u32 },
    /// A root-stack slot refers to something that is not a live object.
    DanglingRoot { slot: u32, word: u32 },
    /// An object reachable at the end of an incremental marking is not
    /// marked (ADR 0015 D8: the snapshot, barrier or allocate-black missed
    /// it; [`Heap::inc_verify_marking`]).
    #[cfg(feature = "incremental")]
    Unmarked(u32),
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
    /// For requests of up to [`FREE_LISTS`] blocks (`[0]`) and larger ones
    /// (`[1]`): no free run of `fit[c].1` or more blocks lies entirely in
    /// `hint..fit[c].0`, so first-fit searches of class `c` for at least
    /// `fit[c].1` blocks may start at `fit[c].0` (backed up over a free run
    /// ending there). Lowered by every release and sweep chunk; reset by a
    /// full sweep. Two classes, so small requests (frames, boxes) do not
    /// send every growth of a list back to the lowest hole.
    pub(crate) fit: [(usize, usize); 2],
    pub(crate) used: usize,
    limit: usize,
    /// What `used` may reach before an allocation takes the slow path:
    /// `limit`, lowered by the threshold, 0 while locked (one compare on
    /// the fast path covers all three).
    alloc_limit: usize,
    /// [`HeapStats::threshold`].
    threshold: usize,
    /// `used + swept` when the last collection's marking ended: net
    /// allocation since then is `used + swept - gc_base`.
    pub(crate) gc_base: u64,
    /// The heap is locked ([`Heap::lock`]); `lock_allow` is the kind still
    /// allowed (a `u8`), or `LOCK_ALLOW_NONE`.
    locked: bool,
    lock_allow: u16,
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
    /// [`HeapStats::alloc_sweep_blocks_max`].
    sweep_blocks_max: u32,
    /// [`Heap::set_alloc_clock`] and the two maxima it times.
    alloc_clock: Option<fn() -> u64>,
    alloc_max_ticks: u32,
    alloc_sweep_max_ticks: u32,
    /// The lazy sweep's position (ADR 0015 D4): blocks from here on have
    /// not been swept since the last marking (any block: a chunk can end
    /// mid-word, and the next one sweeps that first word field by field),
    /// or `n_blocks` when no sweep is pending. In the unswept region MARK is
    /// a live object and HEAD garbage; allocation there writes MARK (R1).
    pub(crate) sweep_ptr: usize,
    /// Blocks the pending lazy sweep has freed so far.
    pub(crate) sweep_freed: usize,
    /// The blocks the last sweep chunk freed: until chunks have freed `n`
    /// blocks, a search for `n` would find nothing new in them.
    pub(crate) chunk_freed: usize,
    /// Free-list heads, one per size class (1..=`FREE_LISTS` blocks): a
    /// block number, 0 for an empty list; each entry's link is the first
    /// word of its run. Fed by `free` (frames freed on return); hints,
    /// validated before use (R3), kept across collections (marking never
    /// changes a FREE block).
    pub(crate) lists: [u32; FREE_LISTS],
    /// Tests only: `free` does not feed the lists, so placements follow
    /// plain first fit.
    #[cfg(test)]
    pub(crate) lists_off: bool,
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
    /// gc-stress mode ([`Heap::stress`]).
    stress: bool,
    /// The immortal boot prefix (ADR 0015 D7): stores into objects below
    /// this block are checked (`set_word`); 0 until [`Heap::seal_boot`].
    pub(crate) check_top: usize,
    /// The immortal and dirty bitmaps of blocks `0..check_top`,
    /// interleaved: word `2k` holds the immortal bits of blocks
    /// `32k..32k + 32` (an immortal object's head), word `2k + 1` their
    /// dirty bits. In the Rust heap, sized at the seal.
    pub(crate) seal: Box<[u32]>,
    /// The VM's frame kind ([`Heap::set_frame_kind`]): never sealed, and
    /// the only kind [`Heap::set_reg`] writes; `NO_FRAME_KIND` if unknown.
    pub(crate) frame_kind: u16,
    /// The seal's bound (`boot_top`) when the store check's threshold
    /// `check_top` is raised to `n_blocks` while marking incrementally
    /// (ADR 0015 D8; the `incremental` feature's prototype).
    #[cfg(feature = "incremental")]
    pub(crate) boot_top: usize,
    /// `set_reg`'s threshold: `n_blocks` while marking incrementally, else
    /// 0 (no frame store takes the barrier).
    #[cfg(feature = "incremental")]
    pub(crate) reg_top: usize,
    /// `claim` writes MARK for a head at or above this: `sweep_ptr`, or 0
    /// while marking incrementally (allocate black), so `claim` keeps its
    /// one compare.
    #[cfg(feature = "incremental")]
    pub(crate) black_from: usize,
    /// The incremental marker's state (ADR 0015 D8 prototype).
    #[cfg(feature = "incremental")]
    pub(crate) inc: crate::incr::Inc,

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
            fit: [(1, 1); 2],
            used: 0,
            limit: capacity,
            alloc_limit: capacity,
            threshold: NO_THRESHOLD,
            gc_base: 0,
            locked: false,
            lock_allow: LOCK_ALLOW_NONE,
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
            sweep_blocks_max: 0,
            alloc_clock: None,
            alloc_max_ticks: 0,
            alloc_sweep_max_ticks: 0,
            sweep_ptr: n,
            sweep_freed: 0,
            chunk_freed: 0,
            lists: [0; FREE_LISTS],
            #[cfg(test)]
            lists_off: false,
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
            stress: cfg!(feature = "stress"),
            check_top: 0,
            seal: Box::default(),
            frame_kind: NO_FRAME_KIND,
            #[cfg(feature = "incremental")]
            boot_top: 0,
            #[cfg(feature = "incremental")]
            reg_top: 0,
            #[cfg(feature = "incremental")]
            black_from: n,
            #[cfg(feature = "incremental")]
            inc: crate::incr::Inc::default(),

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

    /// Allocation-table word `wi` (blocks `16 * wi..`), low blocks in the
    /// low bits.
    #[inline]
    pub(crate) fn atb_word(&self, wi: usize) -> u32 {
        u32::from_le(self.atb_words_ref()[wi])
    }

    /// The allocation table as words, read-only (see `atb_words`).
    #[inline]
    pub(crate) fn atb_words_ref(&self) -> &[u32] {
        let len = self.atb.len() / 4;
        let p = self.atb.as_ptr();
        // SAFETY: as in `atb_words`: 16-aligned start, a multiple of 4
        // bytes long, every bit pattern a valid `u32`; borrows `self`.
        unsafe { core::slice::from_raw_parts(p.cast::<u32>(), len) }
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

    /// `is_head`, minus garbage a pending lazy sweep has not freed yet
    /// (HEAD at or above `sweep_ptr`). Outside a collection.
    #[inline]
    pub(crate) fn is_live(&self, b: usize) -> bool {
        self.is_head(b) && (b < self.sweep_ptr || self.atb_get(b) == MARK)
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
    ///
    /// Requests of up to 16 blocks take the run at the free hint when it
    /// fits (the lowest free block: first fit at once); else those of up to
    /// [`FREE_LISTS`] blocks pop their size's free list, which
    /// [`free`](Self::free) feeds (O(1) either way); the rest, and an empty
    /// list, take the first fit in the
    /// swept part of the heap, a word of the allocation table at a time,
    /// sweeping the next chunks of a pending lazy sweep when that finds
    /// nothing (ADR 0015 D4).
    pub fn alloc(&mut self, header: Header, payload_bytes: usize) -> Result<Ref, AllocError> {
        let n = match blocks_for(payload_bytes) {
            Some(n) if n < self.n_blocks => n,
            _ => return Err(AllocError::NoSpace),
        };
        let fast = if self.used + n * BLOCK_BYTES <= self.alloc_limit {
            // The lowest free block, if its run fits: first fit at once
            // (the common case in a heap that is not fragmented).
            let h = self.hint;
            if n <= WORD_BLOCKS && h + n <= self.sweep_ptr && self.run_free(h, n) {
                Some(h)
            } else if self.alloc_clock.is_none() {
                self.alloc_search(n)
            } else {
                // Timed: the whole search goes through `alloc_slow`.
                None
            }
        } else {
            None
        };
        let start = match fast {
            Some(b) => b,
            None => self.alloc_slow(header.kind(), n)?,
        };
        self.claim(start, start, n);
        self.mem[start * 4] = header.bits();
        self.allocs += 1;
        Ok(Ref::from_block(start))
    }

    /// The search of an allocation that has room, untimed: a free list,
    /// then first fit in the swept region. `None` leaves it to
    /// `alloc_slow` (which sweeps).
    #[inline(never)]
    fn alloc_search(&mut self, n: usize) -> Option<usize> {
        if let Some(b) = self.pop_list(n) {
            return Some(b);
        }
        let mut work = AllocWork::default();
        let r = self.find_free(n, self.sweep_ptr.min(self.n_blocks), &mut work);
        if work.search_words > self.search_words_max {
            self.search_words_max = work.search_words;
        }
        r
    }

    /// Pops a run of `n` blocks off its free list, validating the entry
    /// first (R3): in range and FREE for all `n` blocks. A valid entry is
    /// safe whatever its link says (the table is the truth); at the first
    /// invalid one the list is dropped, since its link may be object data.
    #[inline]
    pub(crate) fn pop_list(&mut self, n: usize) -> Option<usize> {
        if n > FREE_LISTS {
            return None;
        }
        let e = self.lists[n - 1] as usize;
        if e == 0 {
            return None;
        }
        // `e` may be object data (any u32): the check must not wrap on a
        // 32-bit target, where `e + n` would for a link near `u32::MAX`.
        if e < self.n_blocks && n <= self.n_blocks - e && self.run_free(e, n) {
            self.lists[n - 1] = self.mem[e * 4];
            Some(e)
        } else {
            self.lists[n - 1] = 0;
            None
        }
    }

    /// Blocks `b..b + n` (inside the arena, `n` ≤ 16) are all FREE: one or
    /// two table words.
    #[inline]
    fn run_free(&self, b: usize, n: usize) -> bool {
        let mask = |k: usize| {
            if k >= 16 {
                !0u32
            } else {
                (1u32 << (2 * k)) - 1
            }
        };
        let words = self.atb_words_ref();
        let (wi, j) = (b / WORD_BLOCKS, b % WORD_BLOCKS);
        let lo = mask(n) << (2 * j);
        if u32::from_le(words[wi]) & lo != 0 {
            return false;
        }
        let spill = (j + n).saturating_sub(WORD_BLOCKS);
        spill == 0
            || words
                .get(wi + 1)
                .is_some_and(|&w| u32::from_le(w) & mask(spill) == 0)
    }

    /// Pushes the free run `b..b + n` on its list (`n` ≤ [`FREE_LISTS`]).
    #[inline]
    pub(crate) fn push_list(&mut self, b: usize, n: usize) {
        self.mem[b * 4] = self.lists[n - 1];
        self.lists[n - 1] = b as u32;
    }

    /// The rest of [`alloc`](Self::alloc): over `alloc_limit` (the limit,
    /// the threshold, the lock), or no list entry. Timed when the heap has
    /// an allocation clock.
    #[inline(never)]
    fn alloc_slow(&mut self, kind: u8, n: usize) -> Result<usize, AllocError> {
        let clock = self.alloc_clock;
        let t0 = clock.map_or(0, |f| f());
        let mut work = AllocWork::default();
        let r = match self.room_for(kind, n * BLOCK_BYTES, &mut work) {
            Err(e) => Err(e),
            Ok(()) => self.find_or_sweep(n, &mut work),
        };
        if work.search_words > self.search_words_max {
            self.search_words_max = work.search_words;
        }
        if work.sweep_blocks > self.sweep_blocks_max {
            self.sweep_blocks_max = work.sweep_blocks;
        }
        if let Some(f) = clock {
            // The search (lists, first fit, claim) and the sweep inside the
            // allocation, kept apart (ADR 0015 D9).
            let dt = f().saturating_sub(t0).min(u64::from(u32::MAX)) as u32;
            let search = dt.saturating_sub(work.sweep_ticks);
            self.alloc_max_ticks = self.alloc_max_ticks.max(search);
            self.alloc_sweep_max_ticks = self.alloc_sweep_max_ticks.max(work.sweep_ticks);
        }
        r
    }

    /// Whether `bytes` more may be allocated: the lock (unless `kind` is
    /// exempt), the limit (sweeping a pending lazy sweep first, since
    /// `used` still counts its garbage), the threshold.
    fn room_for(&mut self, kind: u8, bytes: usize, work: &mut AllocWork) -> Result<(), AllocError> {
        if self.used + bytes <= self.alloc_limit {
            return Ok(());
        }
        if self.locked && self.lock_allow != u16::from(kind) {
            return Err(AllocError::Locked);
        }
        #[cfg(feature = "incremental")]
        if self.inc_wants_step(bytes, work) {
            return Err(AllocError::Incremental);
        }
        while self.used + bytes > self.limit && self.sweep_pending() {
            self.sweep_chunk_timed(work);
        }
        if self.used + bytes > self.limit {
            return Err(AllocError::Limit);
        }
        if !self.locked && self.threshold_reached(bytes) {
            return Err(AllocError::Threshold);
        }
        Ok(())
    }

    /// The threshold is set, something was allocated since the last
    /// collection, and `bytes` more would pass it.
    fn threshold_reached(&self, bytes: usize) -> bool {
        if self.threshold == NO_THRESHOLD {
            return false;
        }
        let net = self.net_since_gc();
        net > 0 && net + bytes as u64 > self.threshold as u64
    }

    /// Net bytes allocated since the last collection's marking ended.
    #[inline]
    fn net_since_gc(&self) -> u64 {
        (self.used as u64 + self.swept).saturating_sub(self.gc_base)
    }

    /// Recomputes `alloc_limit` (after the limit, the threshold, the lock,
    /// a collection or a sweep chunk changed what it depends on).
    pub(crate) fn update_alloc_limit(&mut self) {
        self.alloc_limit = if self.locked {
            0
        } else if self.threshold == NO_THRESHOLD {
            self.limit
        } else {
            // net > threshold  <=>  used > gc_base + threshold - swept.
            let t = (self.gc_base + self.threshold as u64).saturating_sub(self.swept);
            self.limit.min(t.min(usize::MAX as u64) as usize)
        };
        // The incremental prototype's start and assist points (ADR 0015
        // D8) share the same compare.
        #[cfg(feature = "incremental")]
        {
            self.alloc_limit = self.alloc_limit.min(self.inc_limit());
        }
    }

    /// A run of `n` blocks for an allocation that has room: another free
    /// list split, else first fit in the swept region, else the next sweep
    /// chunks until one of those succeeds or the sweep is done.
    fn find_or_sweep(&mut self, n: usize, work: &mut AllocWork) -> Result<usize, AllocError> {
        if let Some(b) = self.pop_split(n) {
            return Ok(b);
        }
        // After the first search, only what the chunks added is searched
        // (from `n - 1` blocks below the old end: a run may straddle it).
        let mut from = None;
        loop {
            let end = self.sweep_ptr.min(self.n_blocks);
            let found = match from {
                None => self.find_free(n, end, work),
                Some(f) if f < end => {
                    let (r, _, words) = self.find_run(n, f, end);
                    work.search_words = work.search_words.saturating_add(words);
                    r
                }
                Some(_) => None,
            };
            if let Some(b) = found {
                return Ok(b);
            }
            if !self.sweep_pending() {
                return Err(AllocError::NoSpace);
            }
            from = Some((end + 1).saturating_sub(n).max(1));
            // Sweep until the chunks have freed `n` blocks: before that a
            // run of `n` cannot have appeared (except next to blocks that
            // were free already, which the search after the last chunk
            // still finds).
            let mut freed = 0;
            loop {
                self.sweep_chunk_timed(work);
                freed += self.chunk_freed;
                if freed >= n || !self.sweep_pending() {
                    break;
                }
            }
            if let Some(b) = self.pop_split(n) {
                return Ok(b);
            }
        }
    }

    /// A run of `n` ≤ [`FREE_LISTS`] blocks from its own list or a larger
    /// one; the rest of a larger run goes on its own list.
    fn pop_split(&mut self, n: usize) -> Option<usize> {
        for k in n..=FREE_LISTS {
            if let Some(b) = self.pop_list(k) {
                if k > n {
                    self.push_list(b + n, k - n);
                }
                return Some(b);
            }
        }
        None
    }

    /// One lazy-sweep chunk inside an allocation, counted (and timed with
    /// the allocation clock) as that allocation's sweep work.
    pub(crate) fn sweep_chunk_timed(&mut self, work: &mut AllocWork) {
        let t0 = self.alloc_clock.map_or(0, |f| f());
        let blocks = self.sweep_chunk();
        work.sweep_blocks = work.sweep_blocks.saturating_add(blocks as u32);
        if let Some(f) = self.alloc_clock {
            let dt = f().saturating_sub(t0).min(u64::from(u32::MAX)) as u32;
            work.sweep_ticks = work.sweep_ticks.saturating_add(dt);
        }
    }

    /// First fit (the lowest run of `n` free blocks) in `hint..end`;
    /// updates the hints. Requests of at least `fit[c].1` blocks skip
    /// `hint..fit[c].0`, which is known to hold no such run, so a small
    /// unusable hole at the hint does not make every allocation rescan the
    /// live heap.
    fn find_free(&mut self, n: usize, end: usize, work: &mut AllocWork) -> Option<usize> {
        let c = usize::from(n > FREE_LISTS);
        let (fit_hint, fit_len) = self.fit[c];
        let mut start = self.hint;
        if n >= fit_len && fit_hint > self.hint {
            // Back up over a free run ending at `fit_hint`: it may continue
            // past it into a run that fits.
            start = fit_hint.min(end);
            while start > self.hint && self.atb_get(start - 1) == FREE {
                start -= 1;
            }
        }
        if start >= end {
            return None;
        }
        let skipped = start != self.hint;
        let (found, first_free, words) = self.find_run(n, start, end);
        work.search_words = work.search_words.saturating_add(words);
        // Blocks below `first_free` (or `end`) are all allocated; `claim`
        // moves the hint past the new object if it starts there.
        if !skipped {
            self.hint = if first_free == 0 { end } else { first_free };
        }
        // No run of `n` blocks lies below the result (or `end`).
        self.fit[c] = (
            found.unwrap_or(end),
            if skipped { n.max(fit_len) } else { n },
        );
        found
    }

    /// The lowest run of `n` free blocks in `start..end` (`start` ≥ 1),
    /// a table word (16 blocks) at a time: a word without a FREE field is
    /// one test, a word of FREE fields extends the run, and a mixed word
    /// finds a run inside it with shifted masks. Returns the run, the
    /// first free block seen (0: none) and the words visited.
    fn find_run(&self, n: usize, start: usize, end: usize) -> (Option<usize>, usize, u32) {
        const EVEN: u32 = 0x5555_5555;
        let mut first_free = 0;
        let mut run = 0;
        let mut run_start = 0;
        let w_first = start / WORD_BLOCKS;
        let w_last = (end - 1) / WORD_BLOCKS;
        let words = &self.atb_words_ref()[..=w_last];
        let mut wi = w_first;
        while wi <= w_last {
            if run == 0 {
                // Skip the words without a FREE field in one tight loop
                // (the masks below only ever clear fields).
                match words[wi..]
                    .iter()
                    .position(|&w| (u32::from_le(w) | (u32::from_le(w) >> 1)) & EVEN != EVEN)
                {
                    Some(k) => wi += k,
                    None => {
                        wi = w_last + 1;
                        break;
                    }
                }
            }
            let w = u32::from_le(words[wi]);
            // Bit 2j: block j of this word is FREE.
            let mut f = !(w | (w >> 1)) & EVEN;
            if wi == w_first {
                f &= EVEN << (2 * (start % WORD_BLOCKS));
            }
            if wi == w_last {
                let k = end - wi * WORD_BLOCKS;
                if k < WORD_BLOCKS {
                    f &= (1u32 << (2 * k)) - 1;
                }
            }
            let base = wi * WORD_BLOCKS;
            wi += 1;
            if f == 0 {
                run = 0;
                continue;
            }
            if first_free == 0 {
                first_free = base + (f.trailing_zeros() / 2) as usize;
            }
            if f == EVEN {
                if run == 0 {
                    run_start = base;
                }
                run += WORD_BLOCKS;
                if run >= n {
                    return (Some(run_start), first_free, (wi - w_first) as u32);
                }
                // Whole words of FREE blocks (0) in one tight loop, as many
                // as the run still needs (the last word's mask is applied
                // when the loop stops there).
                let upto = (wi + (n - run).div_ceil(WORD_BLOCKS)).min(w_last);
                let more = if wi < upto {
                    words[wi..upto]
                        .iter()
                        .position(|&w| w != 0)
                        .unwrap_or(upto - wi)
                } else {
                    0
                };
                if run + more * WORD_BLOCKS >= n {
                    return (Some(run_start), first_free, (wi + more - w_first) as u32);
                }
                run += more * WORD_BLOCKS;
                wi += more;
                continue;
            }
            // Both bits of every FREE field, for counting runs of ones.
            let both = f | (f << 1);
            if run > 0 && run + (both.trailing_ones() / 2) as usize >= n {
                return (Some(run_start), first_free, (wi - w_first) as u32);
            }
            if n < WORD_BLOCKS {
                // Bit 2j survives iff blocks j..j+n are all FREE.
                let mut m = f;
                let mut len = 1;
                while len < n && m != 0 {
                    let s = len.min(n - len);
                    m &= m >> (2 * s);
                    len += s;
                }
                if m != 0 {
                    let at = base + (m.trailing_zeros() / 2) as usize;
                    return (Some(at), first_free, (wi - w_first) as u32);
                }
            }
            // A run reaching the top of the word continues in the next.
            run = (both.leading_ones() / 2) as usize;
            run_start = base + WORD_BLOCKS - run;
        }
        (None, first_free, (wi - w_first) as u32)
    }

    /// Marks blocks `from..head + n` allocated (HEAD at `head`, TAIL after),
    /// zero-fills them and updates accounting. `from` is `head` for a fresh
    /// object or the old end for an in-place grow. A head at or above the
    /// lazy sweep's position is written MARK (R1, allocate black): the
    /// sweep turns it into HEAD instead of freeing it.
    fn claim(&mut self, head: usize, from: usize, n: usize) {
        let end = head + n;
        let mut tails = from;
        if from == head {
            // While marking incrementally every new object is black too
            // (ADR 0015 D8): `black_from` is 0 then, else `sweep_ptr`.
            #[cfg(feature = "incremental")]
            let black = head >= self.black_from;
            #[cfg(not(feature = "incremental"))]
            let black = head >= self.sweep_ptr;
            self.atb_set(head, if black { MARK } else { HEAD });
            tails += 1;
        }
        for b in tails..end {
            self.atb_set(b, TAIL);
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

    /// Frees blocks `from..to` and updates accounting: one object (its
    /// head at `from`) or the tail of one. Every caller frees eagerly
    /// (`free`, `grow`); the sweep frees blocks itself.
    fn release(&mut self, from: usize, to: usize) {
        // Never empty: `from` would be the next object's head, and its
        // seal bits are not this release's to clear.
        debug_assert!(from < to, "gc: empty release");
        if from < self.seal_top() {
            // An immortal object freed or relocated (`grow`) loses its
            // bits before its blocks are reused (ADR 0015 D7). The bits
            // are on heads only, so only `from` can carry them.
            self.unseal_head(from);
        }
        // Mark-stack entries in the released words go (ADR 0015 D8); the
        // callers shaded the words first.
        #[cfg(feature = "incremental")]
        if self.inc.active {
            self.inc_clamp_entries(from, to);
        }
        for b in from..to {
            self.atb_set(b, FREE);
        }
        self.used -= (to - from) * BLOCK_BYTES;
        if from < self.hint {
            self.hint = from;
        }
        self.lower_fit(from);
    }

    /// A free block appeared at `b`: no fit hint may lie above it.
    #[inline]
    pub(crate) fn lower_fit(&mut self, b: usize) {
        for f in &mut self.fit {
            if b < f.0 {
                f.0 = b;
            }
        }
    }

    /// Frees `r` immediately. Returns `false` (and does nothing) if `r` is
    /// not a live object. An object of up to [`FREE_LISTS`] blocks goes on
    /// its free list, so the next request of its size reuses it at once
    /// (the interpreter frees frames this way on return).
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
        // Its traced words are dropped: shade them (the deletion barrier,
        // ADR 0015 D8).
        #[cfg(feature = "incremental")]
        if self.inc.active {
            self.inc_shade_words(b, 0);
        }
        self.release(b, b + n);
        if self.emergency == r.offset() {
            self.emergency = 0;
        }
        #[cfg(test)]
        if self.lists_off {
            return true;
        }
        if n <= FREE_LISTS {
            self.push_list(b, n);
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
            if need < old {
                #[cfg(feature = "incremental")]
                if self.inc.active {
                    self.inc_shade_words(b, need * 4 - 1);
                }
                self.release(b + need, b + old);
            }
            return Ok(r);
        }
        let header = Header::from_bits(self.mem[b * 4]);
        let mut work = AllocWork::default();
        self.room_for(header.kind(), (need - old) * BLOCK_BYTES, &mut work)?;
        let end = b + need;
        // Unswept garbage is HEAD/TAIL, not FREE: growing over it fails
        // here and relocates.
        if end <= self.n_blocks && (b + old..end).all(|i| self.atb_get(i) == FREE) {
            self.claim(b, b + old, need);
            return Ok(r);
        }
        let new = self.alloc(header, new_payload_bytes)?;
        let src = b * 4 + 1..(b + old) * 4;
        self.mem.copy_within(src, new.word_index() + 1);
        // The copy is black and never traced: shade the old words.
        #[cfg(feature = "incremental")]
        if self.inc.active {
            self.inc_shade_words(b, 0);
        }
        self.release(b, b + old);
        if self.emergency == r.offset() {
            // The reserve moved; keep naming it, not the freed blocks.
            self.emergency = new.offset();
        }
        Ok(new)
    }

    // ---- lock, threshold, allocation timing ----------------------------------

    /// Locks the heap: every allocation and growth fails with
    /// [`AllocError::Locked`], except objects of kind `allow` (the opcode
    /// test of ADR 0015 D6 lets frames through). Freeing still works.
    pub fn lock(&mut self, allow: Option<u8>) {
        self.locked = true;
        self.lock_allow = allow.map_or(LOCK_ALLOW_NONE, u16::from);
        self.update_alloc_limit();
    }

    /// Undoes [`lock`](Self::lock).
    pub fn unlock(&mut self) {
        self.locked = false;
        self.lock_allow = LOCK_ALLOW_NONE;
        self.update_alloc_limit();
    }

    /// Whether the heap is locked.
    #[inline]
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Sets the collection threshold: once more than `bytes` (net: claimed
    /// minus freed eagerly) have been allocated since the last collection,
    /// allocation fails with [`AllocError::Threshold`] so that the VM
    /// collects. [`NO_THRESHOLD`] turns it off (the default).
    pub fn set_threshold(&mut self, bytes: usize) {
        self.threshold = bytes;
        self.update_alloc_limit();
    }

    /// The threshold ([`NO_THRESHOLD`]: off).
    #[inline]
    pub fn threshold(&self) -> usize {
        self.threshold
    }

    /// Times every allocation that misses its free list with `clock` (any
    /// tick counter; `None` stops it) and resets the maxima
    /// ([`HeapStats::alloc_max_ticks`], `alloc_sweep_max_ticks`, and the
    /// search and sweep counters). Two clock reads per such allocation, and
    /// two per sweep chunk inside one; the free-list path is not timed.
    pub fn set_alloc_clock(&mut self, clock: Option<fn() -> u64>) {
        self.alloc_clock = clock;
        self.alloc_max_ticks = 0;
        self.alloc_sweep_max_ticks = 0;
        self.search_words_max = 0;
        self.sweep_blocks_max = 0;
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
        // Words leaving the traced range are dropped: shade them (the
        // deletion barrier, ADR 0015 D8).
        #[cfg(feature = "incremental")]
        let before = if self.inc.active {
            self.traced_words(r.block())
        } else {
            0
        };
        let h = self.header(r).with_scan(scan);
        self.mem[r.word_index()] = h.bits();
        #[cfg(feature = "incremental")]
        if self.inc.active {
            let after = self.traced_words(r.block());
            for i in after..before {
                let w = self.mem[r.word_index() + 1 + i];
                self.inc_shade(w);
            }
        }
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
    ///
    /// With the store check of ADR 0015 D7: a reference stored into an
    /// immortal boot object ([`seal_boot`](Self::seal_boot)) makes it
    /// dirty, so the next collection traces it as a root. Every pointer
    /// store into a heap object goes through this, `try_set_word`, or
    /// [`set_reg`](Self::set_reg) for a frame. Always inline: the
    /// interpreter loop (RAM-placed on the boards) stores through it.
    #[inline(always)]
    pub fn set_word(&mut self, r: Ref, i: usize, w: u32) {
        debug_assert!(self.word_plausible(r.block(), i), "gc: bad word access");
        self.store_word(r.block(), r.word_index() + 1 + i, w);
    }

    /// Stores `w` at word `idx` of the object at block `b`, with the store
    /// check: the D7 check alone, or with the `incremental` prototype
    /// (ADR 0015 D8) one compare against `check_top` (`boot_top`, or
    /// `n_blocks` while marking) in front of the deletion barrier and the
    /// D7 check.
    #[inline(always)]
    fn store_word(&mut self, b: usize, idx: usize, w: u32) {
        #[cfg(feature = "incremental")]
        {
            if b < self.check_top {
                if self.reg_top != 0 {
                    self.satb(idx);
                }
                self.mem[idx] = w;
                self.store_check(b, w);
            } else {
                self.mem[idx] = w;
            }
        }
        #[cfg(not(feature = "incremental"))]
        {
            self.mem[idx] = w;
            self.store_check(b, w);
        }
    }

    /// Stores payload word `i` of a **frame** (the VM's frame kind,
    /// [`set_frame_kind`](Self::set_frame_kind)): no store check, since
    /// frames are never immortal (ADR 0015 D7). Register writes are most
    /// of a program's stores. Debug-asserts the kind, and checks like
    /// [`word`](Self::word).
    #[inline(always)]
    pub fn set_reg(&mut self, r: Ref, i: usize, w: u32) {
        debug_assert!(
            self.frame_kind == NO_FRAME_KIND || u16::from(self.kind(r)) == self.frame_kind,
            "gc: set_reg on an object that is not a frame"
        );
        debug_assert!(self.word_plausible(r.block(), i), "gc: bad word access");
        let idx = r.word_index() + 1 + i;
        // The deletion barrier for frames (ADR 0015 D8 prototype): its own
        // threshold, 0 unless marking incrementally.
        #[cfg(feature = "incremental")]
        if self.reg_top != 0 {
            self.satb(idx);
        }
        self.mem[idx] = w;
    }

    /// The store check (ADR 0015 D7), in this order: the word is a
    /// reference, the target lies below `check_top`, the target is
    /// immortal and clean; then `note_dirty` (out of line) checks the
    /// stored reference. One compare after the reference test while
    /// nothing is sealed or the target is newer than the boot set.
    #[inline(always)]
    fn store_check(&mut self, b: usize, w: u32) {
        if crate::value::is_heap_ref(w) && b < self.seal_top() {
            let k = (b >> 5) << 1;
            let bit = 1u32 << (b & 31);
            debug_assert!(k + 1 < self.seal.len());
            // SAFETY: `b < boot_top`, and the seal holds two words per 32
            // blocks of `0..boot_top` (`seal_marked`), so `k + 1` is in
            // bounds; unchecked, since this is inlined into every store.
            let (imm, dirty) =
                unsafe { (*self.seal.get_unchecked(k), *self.seal.get_unchecked(k + 1)) };
            if imm & bit != 0 && dirty & bit == 0 {
                self.note_dirty(b, w);
            }
        }
    }

    /// A reference was stored into the clean immortal object at `b`: if
    /// it names an object that is not immortal, `b` becomes dirty (part of
    /// the remembered set). Cold: at most once per object between
    /// collections for a newer reference.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_dirty(&mut self, b: usize, w: u32) {
        if !self.is_immortal((w >> 4) as usize) {
            self.seal[((b >> 5) << 1) + 1] |= 1 << (b & 31);
        }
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
            self.store_word(r.block(), r.word_index() + 1 + i, w);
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
        self.update_alloc_limit();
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
            // Claims raise `used`; eager releases and the sweep lower it,
            // the sweep raising `swept` by as much.
            allocated_since_gc: self.net_since_gc(),
            live_last: self.live_last,
            alloc_search_words_max: self.search_words_max,
            alloc_sweep_blocks_max: self.sweep_blocks_max,
            alloc_max_ticks: self.alloc_max_ticks,
            alloc_sweep_max_ticks: self.alloc_sweep_max_ticks,
            sweep_pending: self.sweep_pending(),
            threshold: self.threshold,
        }
    }

    /// Size in bytes of the largest run of free blocks (fragmentation
    /// diagnostics; not limited by [`limit`](Self::limit)). Finishes a
    /// pending lazy sweep first.
    pub fn largest_free_bytes(&mut self) -> usize {
        self.finish_sweep();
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
        self.stress
    }

    /// Turns gc-stress mode on or off at run time.
    pub fn set_stress(&mut self, on: bool) {
        self.stress = on;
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
    /// the heap base, so dumps are position-independent. Garbage a pending
    /// lazy sweep has not freed yet is not yielded.
    pub fn objects(&self) -> Objects<'_> {
        Objects {
            heap: self,
            next: 1,
        }
    }

    /// Checks every heap invariant: block 0 free, no MARK outside a
    /// collection (except live objects above a pending lazy sweep and
    /// immortal ones, ADR 0015 D7), the seal's ([`verify_seal`](Self::verify_seal)), no
    /// orphan TAIL, hint and `used` consistent with the ATB, the emergency
    /// reserve live, and every traced payload
    /// word and root-stack slot that looks like a heap reference naming a
    /// live object (above a pending sweep: a MARK one; unswept garbage is
    /// not checked). O(heap); meant for tests and gc-stress mode. Works in
    /// the middle of a lazy sweep, so tests can check after every chunk.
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
                MARK if !self.marking && b < self.sweep_ptr && !self.is_immortal(b) => {
                    return Err(VerifyError::StrayMark(b as u32))
                }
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
        let live = |w: u32| !crate::is_heap_ref(w) || self.is_live(crate::ref_of(w).block());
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
        self.verify_seal()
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
            if h.is_head(b) && (h.marking || h.is_live(b)) {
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
