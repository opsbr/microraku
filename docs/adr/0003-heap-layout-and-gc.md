# ADR 0003: Heap layout, object header and GC contract

Status: accepted (2026-12-02)

## Decision

**Heap.** One contiguous region of 16-byte blocks. Block 0 is reserved so that
offset 0 never names an object (it backs `Value::EMPTY`). Allocation state is a
side bitmap with 2 bits per block (MicroPython's ATB): FREE, HEAD, TAIL, MARK.
The collector is non-moving mark-and-sweep, stop-the-world (since ADR
0015 step 2 the marking; the sweep is lazy, below), over everything but
the immortal boot prefix (ADR 0015 step 3, below).

**Object header.** The first 32-bit word of every object:

| Bits | Field | Owner |
| --- | --- | --- |
| 0–7 | `kind` | VM-defined object kind (Str, Array, Hash, Frame, Closure, ...) |
| 8–15 | `flags` | VM-defined |
| 16–31 | `scan` | number of payload words to trace, starting at word 1; `0xFFFF` = trace every word in the allocation after the header |

Payload word *i* is at byte offset `4 + 4*i` from the object's start. The GC
traces a payload word iff it is within `scan` and is a heap reference by the
ADR 0002 predicate. Raw data (string bytes, f64, bignum limbs) goes after the
traced words, or in an object with `scan = 0`.

**Roots.** The collector takes roots from:

1. A scoped root stack inside the heap (mruby's GC arena): `save()` returns a
   mark, `push(value)` roots a value, `restore(mark)` pops. Rust code that holds
   a heap value across any allocation must push it.
2. Roots the VM supplies at collection time (the running coroutine, globals,
   the event queue, inline caches holding heap values, the reserved OOM
   exception).

**Allocation.** `gc::Heap::alloc` never collects by itself (it has no access to
VM roots). The VM wraps it: on failure it collects with its roots and retries;
if that still fails it throws a preallocated out-of-memory exception. In the
`gc-stress` mode (a cargo feature and a runtime flag) the VM collects before
every allocation; CI runs the spec tests in this mode.

**Accounting.** The heap records capacity, bytes in use, peak bytes in use,
allocation count and collection count, plus the maximum pause (measured by the
caller's clock), for the ratchets.

Amended by ADR 0015 D2/D9 (2026-12-03, M7 step "metrics first"): a
collection is driven in three calls the VM times separately with its pause
clock (the `gc` crate has no clock): `begin_collection` plus `mark` of the
VM's roots (marking: roots and drain), `rescan` (the overflow rescan) and
`finish` (the sweep); `CollectStats` carries the overflow count and the
rescan's blocks. The heap also counts bytes claimed and bytes released
eagerly (`free`, `grow`; not by the sweep), so net allocation since the last
collection is known, the live bytes of the last sweep, the region's size,
and the longest first-fit search (allocation-table words spanned).

Amended by ADR 0015 D2 (2026-12-03, M7 step 1): the region holds the
arena, the allocation table (whole 32-bit words) and the **mark stack**
(64 entries, 512 B, so the `Heap` value stays small where boards keep it
in stack frames). An entry is one object being traced, as (next word, end
word): marking is depth first and resumable, the parent keeps the index
where it stopped, a child found at a parent's last word takes the
parent's entry, so the stack holds a path and a wide object takes one
entry. A child that does not fit is marked and recorded for the overflow
rescan, which stays for deep chains. The sweep is table-driven: one
allocation-table word (16 blocks) per step, skipping words of FREE blocks
and of TAILs (kept or freed whole), four 256-entry table lookups per
other word. The `gc` crate builds at opt-level 3 in every firmware
profile.

Amended by ADR 0015 D4-D6 (2026-12-03, M7 step 2): **marking is
stop-the-world; sweeping is lazy.** `Collection::finish_lazy` ends the
pause after marking; a sweep pointer separates the swept region, above
which MARK is a live object and HEAD garbage. Allocation sweeps the next
chunk (16 table words, 256 blocks) when the free lists and the swept
region cannot serve it, idle time (`Vm::idle`) sweeps on, and the next
collection finishes the rest first; `finish` (explicit collections,
`Heap::collect`) still sweeps at once. Three rules keep it safe: a new
object whose head is at or above the sweep pointer is written MARK
(allocate black, R1); a chunk runs on to the end of an object being freed
across its end, so a chunk never starts inside garbage (R2; the sweep
pointer is a block number, the next chunk's first word swept field by
field); free-list entries are validated against the table before use and
the rest of a list is dropped at an invalid one (R3). Allocation: a
request of up to 4 blocks takes the run at the free hint (the lowest free
block) when it fits, else pops its size's free list (fed by `free`, so a
frame freed on return is reused at once; links in the run's first word),
else first fit in the swept region a table word at a time, with separate
fit hints for small and large requests. `used` counts unswept garbage
until it is swept; `allocated_since_gc` is net allocation since the last
marking (`used + swept` against its value then). `Heap::set_threshold`
asks for a collection after so many net bytes (`AllocError::Threshold`),
`Heap::lock` makes allocation fail (`AllocError::Locked`, the `--print-allocs`
opcode test); both and the limit share the fast path's one compare.

Amended by ADR 0015 D7 (2026-12-03, M7 step 3): **the heap has an
immortal boot prefix.** At the end of boot the VM marks from its roots
and seals what the marking reached instead of sweeping
(`Collection::seal`): every marked object below `boot_top` (the block
after the highest marked object), frames excepted, becomes immortal;
boot's garbage stays allocated until the program's first collection. It keeps a sticky MARK and is never traced, rescanned,
unmarked or swept; a reference into it ends the mark. Two bitmaps in the
Rust heap, sized at the seal (1 bit per block below `boot_top` each,
interleaved a word at a time), record the immortal heads and the dirty
ones: **roots include the dirty immortal objects**, traced after the
root stack; a collection clears the bit of one that no longer refers to a
newer object. **Every pointer store into a heap object goes through
`set_word`/`try_set_word`, or `set_reg` for a frame**: the store check in
`set_word` (a reference, a target below `boot_top`, an immortal and
clean target, then the out-of-line `note_dirty`, which tests the stored
reference) keeps the remembered set exact; `set_reg` has no check (frames
are never immortal) and debug-asserts the frame kind. The payload byte
views (`payload_mut`, `bytes_mut`) are for raw data (string bytes) only.
`release` (every eager free: `free`, `grow`'s relocation and shrink)
clears the bits of the blocks it frees; the overflow rescan, an aborted
collection and `verify` (`StrayMark`) exempt immortal blocks, and
`verify` checks the exact remembered set (every immortal object that
refers to a block that is not immortal is dirty), after every collection
in GC-stress runs. Holes below `boot_top` (once that first collection
frees them) are ordinary free space; the seal's marking is not counted in
`collections`.

ADR 0015 D8 (2026-12-03, M7 step 4) decided **not** to make marking
incremental in M7 (its gate's no-go on both boards): marking stays
stop-the-world. Its prototype lives behind the `gc` crate's `incremental`
feature, which no firmware enables: there the store rule above also
carries a deletion barrier (while marking, `set_word`, `try_set_word` and
`set_reg` shade the word they overwrite; `free`, `grow` and a shrinking
`set_scan` shade the words they drop), new objects are allocated black
and marking runs in increments (`Heap::inc_*`); without the feature the
heap is as described here.

## Consequences

- No reference counting; `DESTROY` (out of profile) would have no timing
  guarantee anyway.
- Large arrays use separate storage objects so the header's 16-bit `scan` field
  is rarely `0xFFFF`.
