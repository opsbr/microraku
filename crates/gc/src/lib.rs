//! `gc`: microraku's heap, allocator, mark-and-sweep collector and root stack.
//!
//! Implements `docs/adr/0003-heap-layout-and-gc.md` with the heap-reference
//! predicate of `docs/adr/0002-value-representation.md`. `no_std` + `alloc`,
//! no dependencies.
//!
//! # Layout
//!
//! * The heap is one contiguous arena of 16-byte blocks ([`BLOCK_BYTES`]).
//!   Block 0 is reserved, so offset 0 never names an object (it backs the
//!   `EMPTY` value word `0`).
//! * A side table (the ATB) holds 2 bits per block: FREE, HEAD, TAIL, MARK.
//!   It and the mark stack (512 bytes) follow the arena in the same region.
//!   Requests of 1-4 blocks take the run at the free hint (the lowest
//!   free block) when it fits, else pop per-size free lists that eager
//!   frees feed (validated hints threaded through free runs); the rest
//!   take the first fit from the hint, a table word at a time. The
//!   collector is non-moving; marking is stop-the-world, sweeping may be
//!   lazy (ADR 0015 D4).
//! * A [`Ref`] is an object's byte offset from the heap base, so heap dumps
//!   ([`Heap::objects`]) are position-independent and identical on the 64-bit
//!   host and the 32-bit board.
//! * Every object starts with a [`Header`] word: `kind` (bits 0–7) and
//!   `flags` (8–15) belong to the VM; `scan` (16–31) is the number of payload
//!   words, starting at word 0, the collector traces ([`SCAN_ALL`] = every
//!   word in the allocation). Payload word *i* is at byte `4 + 4*i`. Put raw
//!   data (string bytes, `f64`, bignum limbs) after the traced words, or use
//!   `scan = 0`.
//! * A traced word keeps an object alive iff [`is_heap_ref`] holds for it:
//!   low two bits `00` and a non-zero block offset. Small ints, image
//!   references, immediates and `EMPTY` are ignored, as are references to
//!   anything that is not a live object head.
//!
//! # Contract with the VM
//!
//! * [`Heap::alloc`] never collects; it has no access to the VM's roots.
//!   The VM wraps it: on error, collect with its roots and retry; if that
//!   fails, [`Heap::release_emergency`] and throw the preallocated
//!   out-of-memory exception. In gc-stress mode ([`Heap::stress`], also the
//!   `stress` cargo feature) the VM collects before *every* allocation and
//!   may call [`Heap::verify`] after each collection.
//! * Roots are the scoped root stack ([`Heap::save`] / [`Heap::push`] /
//!   [`Heap::restore`], or the RAII [`Heap::scope`]), the emergency reserve,
//!   and whatever the VM passes at collection time ([`Heap::collect`], or
//!   [`Heap::begin_collection`] + [`Collection::mark`] to enumerate roots
//!   without allocating; [`Collection::rescan`] completes the marking as its own
//!   step, so the VM can time it). Only [`Collection::finish`] sweeps: a collection
//!   dropped early (an error return or unwind during root enumeration) is
//!   aborted and frees nothing.
//! * **Rust code that holds a heap value across any allocation must push it
//!   on the root stack.** Interpreter registers and frames are VM roots.
//! * Marking is depth first on a fixed [`MARK_STACK_LEN`]-entry stack, kept
//!   in the heap's region, and never recurses or allocates. An entry is an
//!   object being traced as (next word, end word), so the stack holds the
//!   path from a root: a wide object takes one entry, and a child found at
//!   its parent's last word takes the parent's (ADR 0015 D2). On overflow
//!   (chains deeper than the stack, linked through an earlier word) it
//!   falls back to rescanning the heap for marked objects (as MicroPython
//!   does), limited to the block range of the overflowed objects and
//!   rewinding to the lowest one, so long chains are linear whichever way
//!   their links point.
//! * The sweep is table-driven: one allocation-table word (16 blocks) per
//!   step, skipping words of free blocks and of an object's TAILs. It runs
//!   at once ([`Collection::finish`]) or lazily
//!   ([`Collection::finish_lazy`]): a sweep pointer separates the swept
//!   region; above it MARK is live and HEAD garbage. Allocation sweeps the
//!   next chunk ([`Heap::sweep_chunk`]) when the lists and the swept
//!   region cannot serve it, a new object above the pointer is written
//!   MARK (allocate black), a chunk ends at an object boundary, and list
//!   entries are validated against the table before use (rules R1-R3).
//! * [`Collection::seal`] ends the boot marking by sealing the objects it
//!   reached (ADR 0015 D7; [`Heap::seal_boot`] seals every object in
//!   use): they keep a sticky MARK and are never traced, rescanned,
//!   unmarked or swept. **Every pointer store into a heap object goes
//!   through [`Heap::set_word`] / [`Heap::try_set_word`]**, whose store
//!   check puts a sealed object that receives a reference to a newer one
//!   in the remembered set (dirty bits, traced as roots), **or through
//!   [`Heap::set_reg`] for a frame** ([`Heap::set_frame_kind`]: frames are
//!   never sealed). The payload byte views ([`Heap::payload_mut`],
//!   [`Heap::bytes_mut`]) are for raw data only (string bytes).
//! * With the `incremental` feature (ADR 0015 D8's prototype, which no
//!   firmware enables; its gate decided no-go) marking can also run in
//!   increments (`Heap::inc_start`, `inc_step`, `inc_finish`): the store
//!   rule then carries a deletion barrier, new objects are black, and
//!   allocation asks for a step (`AllocError::Incremental`). Without it
//!   marking is stop-the-world only.
//! * [`Heap::set_threshold`] makes allocation ask for a collection
//!   ([`AllocError::Threshold`]) after so many net bytes; [`Heap::lock`]
//!   makes it fail ([`AllocError::Locked`]). Both, and the limit, share
//!   the one compare of the fast path.
//! * Object sizes are not stored: size queries ([`Heap::size_blocks`],
//!   [`Heap::bytes`], ...) walk the allocation table and cost O(object
//!   size). Word access ([`Heap::word`]) is O(1). Keep lengths the VM needs
//!   often in the payload.
//! * Accesses are memory-safe for any `Ref`: unchecked accessors such as
//!   [`Heap::word`] debug-assert that the reference is live and panic rather
//!   than leave the arena; `try_*` variants return `None`.
//!
//! # Example
//!
//! A sketch of the VM-side allocation wrapper and a builtin that holds a
//! value across an allocation:
//!
//! ```
//! use gc::{AllocError, Header, Heap, Ref};
//!
//! const KIND_PAIR: u8 = 1;
//! const KIND_OOM: u8 = 2;
//!
//! struct Vm {
//!     heap: Heap,
//!     globals: Vec<u32>, // stands in for registers, frames, caches, ...
//! }
//!
//! impl Vm {
//!     /// Every VM allocation goes through here.
//!     fn alloc(&mut self, header: Header, payload_bytes: usize) -> Result<Ref, AllocError> {
//!         if self.heap.stress() {
//!             self.heap.collect(self.globals.iter().copied());
//!         }
//!         match self.heap.alloc(header, payload_bytes) {
//!             Ok(r) => Ok(r),
//!             Err(_) => {
//!                 // A caller-timed pause would go to `heap.record_pause(us)`.
//!                 self.heap.collect(self.globals.iter().copied());
//!                 self.heap.alloc(header, payload_bytes).or_else(|e| {
//!                     // Out of memory: free the reserve so the exception fits.
//!                     self.heap.release_emergency();
//!                     let _exc = self.heap.alloc(Header::new(KIND_OOM, 0, 0), 12);
//!                     Err(e)
//!                 })
//!             }
//!         }
//!     }
//!
//!     /// Builds the pair `(car, cdr)`; `car` and `cdr` are held across the
//!     /// allocation, so they are rooted first.
//!     fn cons(&mut self, car: u32, cdr: u32) -> Result<Ref, AllocError> {
//!         let mark = self.heap.save();
//!         self.heap.push(car);
//!         self.heap.push(cdr);
//!         let r = self.alloc(Header::new(KIND_PAIR, 0, 2), 8);
//!         self.heap.restore(mark);
//!         let r = r?;
//!         self.heap.set_word(r, 0, car);
//!         self.heap.set_word(r, 1, cdr);
//!         Ok(r)
//!     }
//! }
//!
//! let mut vm = Vm { heap: Heap::new(4096), globals: Vec::new() };
//! vm.heap.reserve_emergency(32).unwrap();
//! let a = vm.cons(1, 3).unwrap(); // small ints 0 and 1
//! let list = vm.cons(a.to_word(), 0).unwrap();
//! vm.globals.push(list.to_word());
//! let _garbage = vm.cons(5, 7).unwrap();
//!
//! let stats = vm.heap.collect(vm.globals.iter().copied());
//! assert_eq!(stats.freed_objects, 1);
//! assert!(vm.heap.is_object(a));
//! assert_eq!(gc::ref_of(vm.heap.word(list, 0)), a);
//! vm.heap.verify().unwrap();
//! ```
#![no_std]

extern crate alloc;

mod collect;
mod heap;
#[cfg(feature = "incremental")]
mod incr;
mod roots;
mod seal;
mod value;

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "incremental"))]
mod tests_incr;

pub use collect::Collection;
#[cfg(feature = "incremental")]
pub use incr::{IncStats, ASSIST_BYTES, OBJECT_UNITS, QUANTUM_UNITS};
pub use heap::{
    AllocError, CollectStats, Heap, HeapStats, ObjectInfo, Objects, VerifyError,
    DEFAULT_ROOT_CAPACITY, FREE_LISTS, MARK_STACK_LEN, NO_THRESHOLD, SWEEP_CHUNK_WORDS,
};
pub use roots::{RootMark, RootScope, RootSlot, RootStackFull, ROOT_RESERVE};
pub use seal::SealStats;
pub use value::{
    blocks_for, is_heap_ref, ref_of, Header, Ref, BLOCK_BYTES, HEADER_BYTES, MAX_BLOCKS, SCAN_ALL,
    WORDS_IN_HEAD_BLOCK, WORD_BYTES,
};
