# ADR 0003: Heap layout, object header and GC contract

Status: accepted (2026-12-02)

## Decision

**Heap.** One contiguous region of 16-byte blocks. Block 0 is reserved so that
offset 0 never names an object (it backs `Value::EMPTY`). Allocation state is a
side bitmap with 2 bits per block (MicroPython's ATB): FREE, HEAD, TAIL, MARK.
The collector is non-moving mark-and-sweep, stop-the-world.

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

## Consequences

- No reference counting; `DESTROY` (out of profile) would have no timing
  guarantee anyway.
- Large arrays use separate storage objects so the header's 16-bit `scan` field
  is rarely `0xFFFF`.
