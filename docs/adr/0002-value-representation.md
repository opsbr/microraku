# ADR 0002: Value representation (32-bit tagged word)

Status: accepted (2026-12-02); the Int range amended by ADR 0011
(2026-12-03): an Int outside the small range is a boxed 64-bit Int (a heap
or image `INT` object), never a small Int's word, and past 64 bits
arithmetic throws `X::Numeric::Overflow`. The tag scheme is unchanged.
Amended by ADR 0016 (2026-12-03): image references gain the C and I flag
bits (below, "Image-reference flags").

## Context

The design doc fixes a 32-bit tagged word shared by the 64-bit host and the
32-bit board, with heap references as offsets from the heap base, image
references into loaded bytecode images, and immediates. It leaves the low-bit
layout to an ADR.

## Decision

A `Value` is a `u32`. The low bits select the kind:

| Low bits | Kind | Payload |
| --- | --- | --- |
| `...1` | small Int | `(word as i32) >> 1`: a signed 31-bit integer (−2^30 … 2^30−1) |
| `..00` | heap reference | `word & !0xF` is the byte offset of the object's head block from the heap base (16-byte blocks, so the low 4 bits are free) |
| `.010` | image reference | image id = `word >> 29` (0–7); byte offset = `(word >> 3) & 0x03FF_FFFC` (64 MiB per image; objects are 4-aligned, so offset bits 0-1, word bits 3-4, are the I and C flags, ADR 0016) |
| `.110` | immediate | `word >> 3`: 0 = Nil, 1 = False, 2 = True, 3 = Empty (empty Slip), other values reserved |

Heap-reference flag bits (only meaningful when the low two bits are `00`):

- bit 2 (`0x4`), **U**: undefined. A heap reference to a class descriptor with
  U set is the type object (`Int`); with U clear it is the descriptor itself as
  seen by the meta layer. Instances never carry U.
- bit 3 (`0x8`), **I**: itemized (`$@a`, `$(...)`). Containers with I set do not
  flatten.

Image-reference flag bits (ADR 0016 D3; every 1.2 image already satisfies them):

- bit 4 (`0x10`), **C**: the object is a `LIST`, `MAP` or `PAIR` (format
  1.3), so `kind_of` tells an image container from an image string with
  one mask-and-compare.
- bit 3 (`0x8`), **I**: an itemized container, as on heap references; only
  together with C. I=1 with C=0 is reserved (the verifier refuses it, the
  VM never makes it).

The word `0` (heap offset 0, which the heap never hands out) is `EMPTY`: an
internal "no value / uninitialised slot" sentinel that Raku code never sees.

Two values are identical (`===` on value types aside) iff their words are equal
after masking the I bit.

## Consequences

- The GC recognises a heap reference as `word & 3 == 0 && word & !0xF != 0` and
  never needs to know anything else about values. `gc` exports this predicate;
  `vm-core::Value` must agree with it.
- Image references are never traced: images outlive every value that points
  into them (an image is only unloaded after a full collection that finds no
  references into it, or with the whole VM).
- Small-int overflow promotes to a boxed 64-bit Int (ADR 0011); a result
  outside 64 bits throws `X::Numeric::Overflow` (there is no bignum
  build); it never wraps silently. Native integer types (`int8`…`uint32`,
  `int64`) wrap on store, as the profile says.
- Num is a boxed `f64` (or `f32` in the `num32` build) on the heap.
