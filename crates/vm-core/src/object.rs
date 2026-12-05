//! Heap object kinds and layouts (ADR 0003 headers: `kind`, `flags`,
//! `scan`), with constructors and accessors.
//!
//! Every count or index stored in a traced payload word is a small Int, so
//! the collector ignores it; raw data (string bytes, `f64`) sits in objects
//! with `scan = 0`.
//!
//! | Kind | Payload words | Notes |
//! | --- | --- | --- |
//! | `STR` | `len, chars, bytes..` | scan 0; UTF-8 |
//! | `NUM` | `lo, hi` | scan 0; `f64` bits |
//! | `LIST` | `buf, len, cap` | scan 1; flags: [`LF_ARRAY`], [`LF_SEQ`], [`LF_LAZY`], [`LF_ISLAZY`], [`LF_CACHED`], [`LF_STREAM`], [`LF_SINK`]; a pending lazy list holds its generator in word 2 (scan 3) |
//! | `BUF` | `v0..` | element storage of a list or hash |
//! | `HASH` | `entries, index, count, used, cap` | see [`crate::hash`]; flag [`HF_MAP`] |
//! | `RAW` | raw `u32`s | scan 0 (hash index) |
//! | `PAIR` | `key, value` | |
//! | `RANGE` | `min, max, flags` | flags: [`RF_EXMIN`], [`RF_EXMAX`] |
//! | `CLOSURE` | `code, upvals.., states..` | code is an image reference |
//! | `BOX` | `value` | Scalar container for captured mutable variables |
//! | `FRAME` | `callable, caller, meta, regs..` | see [`crate::interp`] |
//! | `CLASS` | see [`crate::class`] | type objects carry the U flag |
//! | `INSTANCE` | `class, attrs..` | |
//! | `ITER` | `source, pos, end, mode` | |
//! | `ARGS` | `positional list, named hash, matched` | complex-signature calls |
//! | `FAILURE` | `exception, handled` | |
//! | `SLIP` | `list` | flattens into enclosing lists |
//! | `NATIVE` | `id, name` | a Rust builtin as a callable value |
//! | `ENUM` | `class, name, value` | enum values (Order, PromiseStatus) |
//! | `CORO` | see [`crate::coro`] | a coroutine: generator, task or root |
//! | `PROMISE` | `status, value, waiters, flags` | see [`crate::coro`] |
//! | `TIMER` | `next, target, deadline lo, deadline hi` | scan 2; the scheduler's timer list |
//! | `EVSUB` | see [`crate::events`] | scan 3; a HAL event subscription (a pin's edges, a HAL timer) |
//! | `INSTANT` | `lo, hi` | scan 0; `f64` seconds; flag [`TF_DURATION`]: a Duration, else an Instant of the HAL clock |
//! | `INT` | `lo, hi` | scan 0; an `i64` outside the small-Int range (ADR 0011; never a value that fits a small Int) |

use alloc::vec::Vec;
use gc::{Header, Ref, SCAN_ALL};

use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Object kinds.
pub mod kind {
    #![allow(missing_docs)]
    pub const STR: u8 = 1;
    pub const NUM: u8 = 2;
    pub const LIST: u8 = 3;
    pub const BUF: u8 = 4;
    pub const HASH: u8 = 5;
    pub const RAW: u8 = 6;
    pub const PAIR: u8 = 7;
    pub const RANGE: u8 = 8;
    pub const CLOSURE: u8 = 9;
    pub const BOX: u8 = 10;
    pub const FRAME: u8 = 11;
    pub const CLASS: u8 = 12;
    pub const INSTANCE: u8 = 13;
    pub const ITER: u8 = 14;
    pub const ARGS: u8 = 15;
    pub const FAILURE: u8 = 16;
    pub const SLIP: u8 = 17;
    pub const NATIVE: u8 = 18;
    pub const ENUM: u8 = 19;
    pub const CORO: u8 = 20;
    pub const PROMISE: u8 = 21;
    pub const TIMER: u8 = 22;
    pub const EVSUB: u8 = 23;
    pub const INSTANT: u8 = 24;
    pub const INT: u8 = 25;
}

/// HASH flag: an immutable `Map` (`.Map`, a `%` constant; ADR 0016 D4):
/// every write is refused (else a mutable `Hash`).
pub const HF_MAP: u8 = 1;

/// INSTANT flag: a `Duration` (else an `Instant`).
pub const TF_DURATION: u8 = 1;

/// LIST flag: a mutable Array (else an immutable List).
pub const LF_ARRAY: u8 = 1;
/// LIST flag: produced by a Seq-returning operation (gist as a List).
pub const LF_SEQ: u8 = 2;
/// LIST flag: lazy and not fully reified. Word 2 holds the generator (a
/// `CORO`) instead of the capacity, which is then the element buffer's
/// scan count; the header's scan is 3 so the generator is traced. Cleared
/// (with the capacity restored) when the generator finishes.
pub const LF_LAZY: u8 = 4;
/// LIST flag: `.is-lazy` (infinite sequences, `.lazy`): never reified
/// eagerly (`.elems` throws `X::Cannot::Lazy`, `.gist` prints `(...)`).
pub const LF_ISLAZY: u8 = 8;
/// LIST flag: a lazy Seq that keeps its elements (`.cache`, `.list`, bound
/// to an `@` parameter): a `for` loop does not consume it.
pub const LF_CACHED: u8 = 16;
/// LIST flag: the private list a `for` loop streams a consumed lazy Seq
/// through; elements it has read are dropped
/// ([`Vm::steal_lazy`](crate::Vm::steal_lazy)).
pub const LF_STREAM: u8 = 32;
/// LIST flag: the private list of a lazy Seq drained in sink context:
/// `take` discards the values.
pub const LF_SINK: u8 = 64;

/// [`Ctl::Reify`](crate::Ctl::Reify) target: every element, refused for
/// `.is-lazy` lists.
pub const REIFY_ALL: u32 = 0x7FFF_FFFF;
/// [`Ctl::Reify`](crate::Ctl::Reify) target: every element, even of an
/// `.is-lazy` list (`.eager`).
pub const REIFY_EAGER: u32 = u32::MAX;

/// RANGE flag: `^..`
pub const RF_EXMIN: i32 = 1;
/// RANGE flag: `..^`
pub const RF_EXMAX: i32 = 2;

/// ITER modes.
pub mod iter_mode {
    #![allow(missing_docs)]
    /// `source` is a list; `pos` the next index.
    pub const LIST: i32 = 0;
    /// Integer range with small bounds below `SMALL_INT_MAX`: `pos` next
    /// value, `end` last value (inclusive).
    pub const INT_RANGE: i32 = 1;
    /// Any other Int range, including ranges without an upper end: the
    /// position and end are raw `i64` words after the traced ones (see
    /// `Vm::make_iter`).
    pub const INT64_RANGE: i32 = 2;
    /// One item (`source`); `pos` 0 or 1.
    pub const ONE: i32 = 3;
    /// Hash pairs: `source` the hash, `pos` the next entry slot.
    pub const HASH: i32 = 4;
    /// String range: `source` the current string (or EMPTY when done),
    /// `end` the last string.
    pub const STR_RANGE: i32 = 5;
    /// Num range: `source` the current Num, `end` the limit.
    pub const NUM_RANGE: i32 = 6;
}

impl Vm {
    // ---- strings ----------------------------------------------------------

    /// A new heap string from UTF-8 bytes (the caller guarantees validity).
    pub fn new_str_bytes(&mut self, s: &[u8], chars: usize) -> VmResult<Value> {
        let r = self.alloc(Header::new(kind::STR, 0, 0), 8 + s.len())?;
        self.heap.set_word(r, 0, s.len() as u32);
        self.heap.set_word(r, 1, chars as u32);
        self.heap.payload_mut(r, 8, s.len()).copy_from_slice(s);
        Ok(Value::from_ref(r))
    }

    /// A new heap string of `len` zero bytes and `chars` codepoints, to be
    /// filled with [`str_copy_into`](Self::str_copy_into). Builds large
    /// strings directly on the GC heap (no Rust-heap temporaries, so a
    /// too-large result is a clean out-of-memory exception).
    pub fn new_str_zeroed(&mut self, len: usize, chars: usize) -> VmResult<Value> {
        if len > (1 << 26) {
            return Err(self.oom());
        }
        let r = self.alloc(Header::new(kind::STR, 0, 0), 8 + len)?;
        self.heap.set_word(r, 0, len as u32);
        self.heap.set_word(r, 1, chars as u32);
        Ok(Value::from_ref(r))
    }

    /// Copies the bytes of the Str `src` into the heap string `dst` (from
    /// [`new_str_zeroed`](Self::new_str_zeroed)) at byte offset `at`;
    /// returns the offset after them. Copies through a small stack buffer,
    /// since both may live in the heap.
    pub fn str_copy_into(&mut self, dst: Value, at: usize, src: Value) -> usize {
        let n = self.str_bytes(src).len();
        let mut buf = [0u8; 64];
        let mut done = 0;
        while done < n {
            let k = (n - done).min(buf.len());
            buf[..k].copy_from_slice(&self.str_bytes(src)[done..done + k]);
            self.heap
                .payload_mut(dst.heap_ref(), 8 + at + done, k)
                .copy_from_slice(&buf[..k]);
            done += k;
        }
        at + n
    }

    /// Copies `len` bytes of the heap string `dst` from byte offset `from`
    /// to byte offset `to`, inside `dst` (the ranges may overlap): the
    /// doubling step of `Vm::repeat`, one copy per
    /// doubling instead of one call per repetition. Both ranges must lie
    /// inside the string's bytes.
    pub fn str_copy_within(&mut self, dst: Value, from: usize, to: usize, len: usize) {
        let r = dst.heap_ref();
        let total = self.heap.word(r, 0) as usize;
        debug_assert!(from + len <= total && to + len <= total);
        self.heap
            .payload_mut(r, 8, total)
            .copy_within(from..from + len, to);
    }

    /// Copies `bytes` (valid UTF-8, outside the GC heap) into the heap
    /// string `dst` (from [`new_str_zeroed`](Self::new_str_zeroed)) at byte
    /// offset `at`; returns the offset after them, or `None` (writing
    /// nothing) when they would not fit in the string's length, so a
    /// miscounted size can never write past the object.
    pub fn str_write_bytes(&mut self, dst: Value, at: usize, bytes: &[u8]) -> Option<usize> {
        let r = dst.heap_ref();
        let end = at.checked_add(bytes.len())?;
        if end > self.heap.word(r, 0) as usize {
            return None;
        }
        self.heap
            .payload_mut(r, 8 + at, bytes.len())
            .copy_from_slice(bytes);
        Some(end)
    }

    /// A new heap string holding bytes `from..to` of the Str `src` (on char
    /// boundaries), copied without a Rust-heap temporary. `src` must be
    /// rooted.
    pub fn str_slice(&mut self, src: Value, from: usize, to: usize) -> VmResult<Value> {
        let chars = count_chars(&self.str_bytes(src)[from..to]);
        let d = self.new_str_zeroed(to - from, chars)?;
        let mut buf = [0u8; 64];
        let mut at = from;
        while at < to {
            let k = (to - at).min(buf.len());
            buf[..k].copy_from_slice(&self.str_bytes(src)[at..at + k]);
            self.heap
                .payload_mut(d.heap_ref(), 8 + at - from, k)
                .copy_from_slice(&buf[..k]);
            at += k;
        }
        Ok(d)
    }

    /// For an all-ASCII Str `src` (rooted): a new heap string with every
    /// byte mapped by `f` (which must map ASCII to ASCII), built in place on
    /// the GC heap. `None` for non-ASCII strings.
    pub fn str_map_ascii(&mut self, src: Value, f: fn(u8) -> u8) -> VmResult<Option<Value>> {
        let n = {
            let b = self.str_bytes(src);
            if !b.is_ascii() {
                return Ok(None);
            }
            b.len()
        };
        let d = self.new_str_zeroed(n, n)?;
        let mut buf = [0u8; 64];
        let mut at = 0;
        while at < n {
            let k = (n - at).min(buf.len());
            buf[..k].copy_from_slice(&self.str_bytes(src)[at..at + k]);
            for x in &mut buf[..k] {
                *x = f(*x);
            }
            self.heap
                .payload_mut(d.heap_ref(), 8 + at, k)
                .copy_from_slice(&buf[..k]);
            at += k;
        }
        Ok(Some(d))
    }

    /// A new heap string.
    pub fn new_str(&mut self, s: &str) -> VmResult<Value> {
        let chars = count_chars(s.as_bytes());
        self.new_str_bytes(s.as_bytes(), chars)
    }

    /// The bytes and codepoint count of a Str value (image or heap), or
    /// `None` if `v` is not a string.
    #[inline]
    pub fn str_parts(&self, v: Value) -> Option<(&[u8], usize)> {
        if v.is_heap() {
            let r = v.heap_ref();
            if v.is_type_object() || self.heap.header(r).kind() != kind::STR {
                return None;
            }
            let len = self.heap.word(r, 0) as usize;
            let chars = self.heap.word(r, 1) as usize;
            Some((self.heap.payload(r, 8, len), chars))
        } else if v.is_image() {
            let (img, off) = self.image_of(v)?;
            let view = self.images[img].view;
            if view.kind_at(off) != bytecode::image::kind::STR {
                return None;
            }
            let s = view.str_at(off);
            Some((s.bytes, s.chars as usize))
        } else {
            None
        }
    }

    /// The bytes of a Str value; empty for non-strings.
    #[inline]
    pub fn str_bytes(&self, v: Value) -> &[u8] {
        self.str_parts(v).map(|p| p.0).unwrap_or(b"")
    }

    /// The text of a Str value; empty for non-strings.
    pub fn str_of(&self, v: Value) -> &str {
        // Strings are valid UTF-8 by construction (verified images, and
        // every heap string is built from `&str` data).
        core::str::from_utf8(self.str_bytes(v)).unwrap_or("")
    }

    /// True if `v` is a (defined) Str.
    #[inline]
    pub fn is_str(&self, v: Value) -> bool {
        self.str_parts(v).is_some()
    }

    // ---- numbers ----------------------------------------------------------

    /// A new boxed Num.
    pub fn new_num(&mut self, f: f64) -> VmResult<Value> {
        let r = self.alloc(Header::new(kind::NUM, 0, 0), 8)?;
        let bits = f.to_bits();
        self.heap.set_word(r, 0, bits as u32);
        self.heap.set_word(r, 1, (bits >> 32) as u32);
        Ok(Value::from_ref(r))
    }

    /// The value of a Num (heap or image), or `None`.
    #[inline]
    pub fn num_of(&self, v: Value) -> Option<f64> {
        if v.is_heap() {
            let r = v.heap_ref();
            if v.is_type_object() || self.heap.header(r).kind() != kind::NUM {
                return None;
            }
            let lo = self.heap.word(r, 0) as u64;
            let hi = self.heap.word(r, 1) as u64;
            Some(f64::from_bits(hi << 32 | lo))
        } else if v.is_image() {
            let (img, off) = self.image_of(v)?;
            let view = self.images[img].view;
            if view.kind_at(off) != bytecode::image::kind::NUM {
                return None;
            }
            Some(view.num_at(off))
        } else {
            None
        }
    }

    /// A new boxed Int. Only [`int_result`](Self::int_result) calls this:
    /// `v` must be outside the small-Int range (canonical form, ADR 0011).
    pub(crate) fn new_boxed_int(&mut self, v: i64) -> VmResult<Value> {
        debug_assert!(Value::try_int(v).is_none());
        let r = self.alloc(Header::new(kind::INT, 0, 0), 8)?;
        self.heap.set_word(r, 0, v as u64 as u32);
        self.heap.set_word(r, 1, (v as u64 >> 32) as u32);
        Ok(Value::from_ref(r))
    }

    /// The value of any Int: a small Int, a heap `INT` or an image `INT`.
    /// `None` for everything else (Bool, enums and Int type objects too).
    #[inline]
    pub fn int_of(&self, v: Value) -> Option<i64> {
        if v.is_small_int() {
            return Some(v.as_int() as i64);
        }
        self.boxed_int_of(v)
    }

    /// The value of a boxed Int (heap or image), or `None`.
    #[inline]
    pub fn boxed_int_of(&self, v: Value) -> Option<i64> {
        if v.is_heap() {
            let r = v.heap_ref();
            if v.is_type_object() || self.heap.header(r).kind() != kind::INT {
                return None;
            }
            let lo = self.heap.word(r, 0) as u64;
            let hi = self.heap.word(r, 1) as u64;
            Some((hi << 32 | lo) as i64)
        } else if v.is_image() {
            let (img, off) = self.image_of(v)?;
            let view = self.images[img].view;
            if view.kind_at(off) != bytecode::image::kind::INT {
                return None;
            }
            Some(view.int_at(off))
        } else {
            None
        }
    }

    /// True for any (defined) Int, small or boxed.
    #[inline]
    pub fn is_int(&self, v: Value) -> bool {
        v.is_small_int() || self.boxed_int_of(v).is_some()
    }

    // ---- Instant and Duration ----------------------------------------------

    /// A new `Instant` (seconds of the HAL clock, `now`) or, with
    /// `duration`, a `Duration` (seconds).
    pub fn new_instant(&mut self, secs: f64, duration: bool) -> VmResult<Value> {
        let flags = if duration { TF_DURATION } else { 0 };
        let r = self.alloc(Header::new(kind::INSTANT, flags, 0), 8)?;
        let bits = secs.to_bits();
        self.heap.set_word(r, 0, bits as u32);
        self.heap.set_word(r, 1, (bits >> 32) as u32);
        Ok(Value::from_ref(r))
    }

    /// The seconds of an `Instant` or `Duration`, and whether it is a
    /// Duration; `None` for anything else.
    #[inline]
    pub fn instant_of(&self, v: Value) -> Option<(f64, bool)> {
        if !v.is_heap() || v.is_type_object() {
            return None;
        }
        let r = v.heap_ref();
        let h = self.heap.header(r);
        if h.kind() != kind::INSTANT {
            return None;
        }
        let lo = self.heap.word(r, 0) as u64;
        let hi = self.heap.word(r, 1) as u64;
        Some((f64::from_bits(hi << 32 | lo), h.flags() & TF_DURATION != 0))
    }

    // ---- generic object access -------------------------------------------

    /// The kind of a heap object, without [`kind_of`](Self::kind_of)'s image
    /// branch: for tests against kinds an image value never has (Ranges,
    /// Failures, Slips, instances, ...), where the image path would only
    /// cost code.
    #[inline(always)]
    pub fn heap_kind(&self, v: Value) -> u8 {
        if v.is_heap() && !v.is_type_object() {
            self.heap.header(v.heap_ref()).kind()
        } else {
            0
        }
    }

    /// The heap kind of `v` (0 for non-heap values and type objects). An
    /// image container (ADR 0016 D3) answers the heap kind it stands for:
    /// [`kind::LIST`] for a `LIST`, [`kind::HASH`] for a `MAP`,
    /// [`kind::PAIR`] for a `PAIR`; read it only through the accessors
    /// (`list_len`, `list_get`, `hash_slot`, `pair_key`, ...), never with
    /// [`field`](Self::field).
    #[inline(always)]
    pub fn kind_of(&self, v: Value) -> u8 {
        if v.is_heap() && !v.is_type_object() {
            self.heap.header(v.heap_ref()).kind()
        } else if v.is_image_container() {
            self.image_container_kind(v)
        } else {
            0
        }
    }

    /// Payload word `i` of the heap object `v` (heap references only).
    #[inline]
    pub fn field(&self, v: Value, i: usize) -> Value {
        Value(self.heap.word(v.heap_ref(), i))
    }

    /// Stores payload word `i` of the heap object `v` (with the store
    /// check, ADR 0015 D7). Always inline, as `Heap::set_word`. Asserts,
    /// also in release builds, that `v` is a heap reference: a write meant
    /// for an image container is a deterministic panic, never a write
    /// through an aliased word (ADR 0016 D3).
    #[inline(always)]
    pub fn set_field(&mut self, v: Value, i: usize, x: Value) {
        assert_heap(v);
        self.heap.set_word(v.heap_ref(), i, x.0)
    }

    /// Allocates an object of `kind` with `n` payload words, all traced
    /// (or `scan` given explicitly).
    pub fn alloc_obj(&mut self, kind: u8, flags: u8, n: usize) -> VmResult<Ref> {
        // Bounded before the byte size is computed (no overflow on 32-bit
        // targets): such objects could never fit the heap anyway.
        if n > (1 << 26) {
            return Err(self.oom());
        }
        let scan = if n >= SCAN_ALL as usize {
            SCAN_ALL
        } else {
            n as u16
        };
        self.alloc(Header::new(kind, flags, scan), n * 4)
    }

    // ---- lists -------------------------------------------------------------

    /// A new empty list (`LF_ARRAY` for an Array) with room for `cap`.
    pub fn new_list_cap(&mut self, flags: u8, cap: usize) -> VmResult<Value> {
        let cap = cap.max(1);
        let buf = self.alloc_obj(kind::BUF, 0, cap)?;
        let mark = self.heap.save();
        self.root(buf.to_word())?;
        let r = self.alloc_obj(kind::LIST, flags, 3);
        self.heap.restore(mark);
        let r = r?;
        self.heap.set_word(r, 0, buf.to_word());
        self.heap.set_word(r, 1, Value::int(0).0);
        self.heap.set_word(r, 2, Value::int(cap as i32).0);
        Ok(Value::from_ref(r))
    }

    /// A new empty Array.
    pub fn new_array(&mut self) -> VmResult<Value> {
        self.new_list_cap(LF_ARRAY, 4)
    }

    /// A new list holding `items` (which the caller keeps rooted, e.g. in
    /// registers, or which are not heap values).
    pub fn new_list_from(&mut self, flags: u8, items: &[Value]) -> VmResult<Value> {
        let l = self.new_list_cap(flags, items.len())?;
        let buf = self.field(l, 0);
        for (i, v) in items.iter().enumerate() {
            self.set_field(buf, i, *v);
        }
        self.set_field(l, 1, Value::int(items.len() as i32));
        Ok(l)
    }

    /// True for a List or Array (defined).
    #[inline]
    pub fn is_list(&self, v: Value) -> bool {
        self.kind_of(v) == kind::LIST
    }

    /// True for an Array (a heap list with [`LF_ARRAY`]; an image list
    /// never is one, ADR 0016 D3).
    #[inline]
    pub fn is_array(&self, v: Value) -> bool {
        self.heap_list_flags(v) & LF_ARRAY != 0
    }

    /// The `LF_*` flags of a heap list, 0 for anything else.
    #[inline(always)]
    fn heap_list_flags(&self, v: Value) -> u8 {
        if v.is_heap() && !v.is_type_object() {
            let h = self.heap.header(v.heap_ref());
            if h.kind() == kind::LIST {
                return h.flags();
            }
        }
        0
    }

    /// The `LF_*` flags of a list (heap or image): an image `LIST` has
    /// [`LF_SEQ`] when it was a Seq, never [`LF_ARRAY`] or a lazy flag.
    #[inline]
    pub fn list_flags(&self, l: Value) -> u8 {
        if l.is_image() {
            return self.image_list_flags(l);
        }
        self.heap.header(l.heap_ref()).flags()
    }

    /// Number of elements of a list (heap or image).
    #[inline(always)]
    pub fn list_len(&self, l: Value) -> usize {
        if l.is_image() {
            return self.image_list_len(l);
        }
        self.field(l, 1).as_int() as usize
    }

    /// Element `i` of a list, heap or image (EMPTY slots read as EMPTY).
    /// An image element is rebased to its image and keeps its I bit.
    #[inline]
    pub fn list_get(&self, l: Value, i: usize) -> Value {
        if l.is_image() {
            return self.image_list_get(l, i);
        }
        let buf = self.field(l, 0);
        self.field(buf, i)
    }

    /// Stores element `i < len` of a heap list (asserts, also in release
    /// builds, that `l` is one: callers refuse image lists first).
    #[inline]
    pub fn list_set_raw(&mut self, l: Value, i: usize, v: Value) {
        assert_heap(l);
        let buf = self.field(l, 0);
        self.set_field(buf, i, v)
    }

    /// Ensures capacity for `need` elements (the list must be rooted by the
    /// caller). An image list is immutable: the immutable-List error.
    pub fn list_reserve(&mut self, l: Value, need: usize) -> VmResult<()> {
        if !l.is_heap() {
            return Err(self.immutable_error(l));
        }
        let cap = self.list_cap(l);
        if need <= cap {
            return Ok(());
        }
        let mut new_cap = cap.max(4);
        while new_cap < need {
            new_cap = new_cap * 2;
        }
        if new_cap > (1 << 24) {
            return Err(self.die_str("List too large"));
        }
        if self.heap.stress() {
            // GC stress: growing may move or reuse memory like any
            // allocation, so collect here too (the caller must have rooted
            // `l` and anything else it holds).
            self.stress_gc();
        }
        let buf = self.field(l, 0).heap_ref();
        let grown = match self.heap.grow(buf, new_cap * 4) {
            Ok(r) => r,
            #[cfg(feature = "incremental")]
            Err(gc::AllocError::Incremental) => {
                match self.inc_retry(|h| h.grow(buf, new_cap * 4)) {
                    Ok(r) => r,
                    Err(_) => return Err(self.oom()),
                }
            }
            Err(e) => {
                #[cfg(feature = "incremental")]
                let completed = self.heap.inc_active();
                if let Some(c) = self.gc_failure(e) {
                    return Err(c);
                }
                match self.heap.grow(self.field(l, 0).heap_ref(), new_cap * 4) {
                    Ok(r) => r,
                    #[cfg(feature = "incremental")]
                    Err(gc::AllocError::NoSpace | gc::AllocError::Limit) if completed => {
                        self.collect_as(crate::GcKind::Alloc);
                        match self.heap.grow(self.field(l, 0).heap_ref(), new_cap * 4) {
                            Ok(r) => r,
                            Err(_) => return Err(self.oom()),
                        }
                    }
                    #[cfg(feature = "incremental")]
                    Err(gc::AllocError::Incremental) => {
                        let b = self.field(l, 0).heap_ref();
                        match self.inc_retry(|h| h.grow(b, new_cap * 4)) {
                            Ok(r) => r,
                            Err(_) => return Err(self.oom()),
                        }
                    }
                    Err(_) => return Err(self.oom()),
                }
            }
        };
        let scan = if new_cap >= SCAN_ALL as usize {
            SCAN_ALL
        } else {
            new_cap as u16
        };
        self.heap.set_scan(grown, scan);
        self.set_field(l, 0, Value::from_ref(grown));
        if self.heap.header(l.heap_ref()).flags() & LF_LAZY == 0 {
            self.set_field(l, 2, Value::int(new_cap as i32));
        }
        Ok(())
    }

    /// Capacity of a list's element buffer. The buffer's scan count always
    /// equals the capacity (or is `SCAN_ALL`, tracing the whole allocation),
    /// which is how a lazy list, whose word 2 holds its generator, knows it.
    /// An image list's capacity is its length (it never grows).
    #[inline]
    pub fn list_cap(&self, l: Value) -> usize {
        if l.is_image() {
            return self.image_list_len(l);
        }
        if self.heap.header(l.heap_ref()).flags() & LF_LAZY == 0 {
            return self.field(l, 2).as_int() as usize;
        }
        let buf = self.field(l, 0).heap_ref();
        let scan = self.heap.header(buf).scan();
        if scan == SCAN_ALL {
            self.heap.payload_words(buf)
        } else {
            scan as usize
        }
    }

    /// Appends `v` (both must be rooted by the caller or be non-heap). An
    /// image list: the immutable-List error.
    pub fn list_push(&mut self, l: Value, v: Value) -> VmResult<()> {
        let len = self.list_len(l);
        if len + 1 > self.list_cap(l) {
            let mark = self.heap.save();
            self.root(l.0)?;
            self.root(v.0)?;
            let r = self.list_reserve(l, len + 1);
            self.heap.restore(mark);
            r?;
        }
        self.list_set_raw(l, len, v);
        self.set_field(l, 1, Value::int(len as i32 + 1));
        Ok(())
    }

    /// Sets the length (shrinking clears the dropped slots; growing fills
    /// with `fill`). An image list: the immutable-List error.
    pub fn list_set_len(&mut self, l: Value, n: usize, fill: Value) -> VmResult<()> {
        if !l.is_heap() {
            return Err(self.immutable_error(l));
        }
        let len = self.list_len(l);
        if n > len {
            let mark = self.heap.save();
            self.root(l.0)?;
            self.root(fill.0)?;
            let r = self.list_reserve(l, n);
            self.heap.restore(mark);
            r?;
            for i in len..n {
                self.list_set_raw(l, i, fill);
            }
        } else {
            for i in n..len {
                self.list_set_raw(l, i, Value::EMPTY);
            }
        }
        self.set_field(l, 1, Value::int(n as i32));
        Ok(())
    }

    /// Copies the elements of a list (heap or image) into a Rust vector.
    pub fn list_items(&self, l: Value) -> Vec<Value> {
        let n = self.list_len(l);
        (0..n).map(|i| self.list_get(l, i)).collect()
    }

    // ---- pairs, ranges, boxes, slips, failures -----------------------------

    /// The key of a Pair (heap or image).
    #[inline]
    pub fn pair_key(&self, p: Value) -> Value {
        if p.is_image() {
            return self.image_pair_part(p, false);
        }
        self.field(p, 0)
    }

    /// The value of a Pair (heap or image).
    #[inline]
    pub fn pair_value(&self, p: Value) -> Value {
        if p.is_image() {
            return self.image_pair_part(p, true);
        }
        self.field(p, 1)
    }

    /// A new Pair.
    pub fn new_pair(&mut self, k: Value, v: Value) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(k.0)?;
        self.root(v.0)?;
        let r = self.alloc_obj(kind::PAIR, 0, 2);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, k);
        self.set_field(r, 1, v);
        Ok(r)
    }

    /// A new Range.
    pub fn new_range(&mut self, min: Value, max: Value, flags: i32) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(min.0)?;
        self.root(max.0)?;
        let r = self.alloc_obj(kind::RANGE, 0, 3);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, min);
        self.set_field(r, 1, max);
        self.set_field(r, 2, Value::int(flags));
        Ok(r)
    }

    /// A new Scalar box holding `v`.
    pub fn new_box(&mut self, v: Value) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(v.0)?;
        let r = self.alloc_obj(kind::BOX, 0, 1);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, v);
        Ok(r)
    }

    /// A new Slip of the list `l`.
    pub fn new_slip(&mut self, l: Value) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(l.0)?;
        let r = self.alloc_obj(kind::SLIP, 0, 1);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, l);
        Ok(r)
    }

    /// A new (unhandled) Failure wrapping the exception `e`.
    pub fn new_failure(&mut self, e: Value) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(e.0)?;
        let r = self.alloc_obj(kind::FAILURE, 0, 2);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, e);
        self.set_field(r, 1, Value::int(0));
        Ok(r)
    }

    /// True for a Failure.
    #[inline]
    pub fn is_failure(&self, v: Value) -> bool {
        self.heap_kind(v) == kind::FAILURE
    }

    /// Marks a Failure handled.
    pub fn failure_handle(&mut self, v: Value) {
        if self.is_failure(v) {
            self.set_field(v, 1, Value::int(1));
        }
    }
}

// ---- lazy lists ------------------------------------------------------------

impl Vm {
    /// True for a lazy list whose generator has not finished (more
    /// elements may still come; [`list_len`](Self::list_len) counts only
    /// the reified ones).
    #[inline(always)]
    pub fn lazy_pending(&self, v: Value) -> bool {
        self.heap_list_flags(v) & LF_LAZY != 0
    }

    /// True for an `.is-lazy` list (infinite sequence, `.lazy`).
    #[inline]
    pub fn is_lazy_list(&self, v: Value) -> bool {
        self.heap_list_flags(v) & LF_ISLAZY != 0
    }

    /// Asks for at least `n` reified elements of `l`: `Err(Ctl::Reify)`
    /// when `l` is a pending lazy list with fewer. Rust code calls this
    /// before reading a list it may not have reified and before any side
    /// effect: the interpreter runs the generator, then retries the whole
    /// operation (`docs/adr/0008-coroutines-and-scheduler.md`).
    #[inline(always)]
    pub fn need_elems(&self, l: Value, n: usize) -> VmResult<()> {
        if self.lazy_pending(l) && self.list_len(l) < n {
            return Err(crate::Ctl::Reify(l, n.min(REIFY_ALL as usize) as u32));
        }
        Ok(())
    }

    /// Asks for every element of `l` (see [`need_elems`](Self::need_elems)).
    #[inline]
    pub fn need_all(&self, l: Value) -> VmResult<()> {
        if self.lazy_pending(l) {
            return Err(crate::Ctl::Reify(l, REIFY_ALL));
        }
        Ok(())
    }

    /// Makes the list `l` lazy with generator `gen` (a `CORO`).
    pub(crate) fn make_list_lazy(&mut self, l: Value, gen: Value, is_lazy: bool) {
        let r = l.heap_ref();
        let mut f = self.heap.header(r).flags() | LF_LAZY;
        if is_lazy {
            f |= LF_ISLAZY;
        }
        self.heap.set_flags(r, f);
        self.set_field(l, 2, gen);
        self.heap.set_scan(r, 3);
        self.lazy_seen = true;
    }

    /// The generator of a pending lazy list finished (or was dropped):
    /// restore the plain list layout. The elements and `.is-lazy` stay.
    pub(crate) fn finish_lazy(&mut self, l: Value) {
        if !self.lazy_pending(l) {
            return;
        }
        let cap = self.list_cap(l);
        let r = l.heap_ref();
        let f = self.heap.header(r).flags() & !LF_LAZY;
        self.heap.set_flags(r, f);
        self.set_field(l, 2, Value::int(cap as i32));
        self.heap.set_scan(r, 1);
    }

    /// The generator coroutine of a pending lazy list.
    #[inline]
    pub(crate) fn lazy_gen(&self, l: Value) -> Value {
        self.field(l, 2)
    }
}

// ---- image containers (ADR 0016 D3) ------------------------------------------
//
// A `LIST`, `MAP` or `PAIR` in a loaded image is a value as it is: its image
// reference (C set, I when itemized). The accessors above branch to these
// functions on the image tag; they are cold and never inlined, so the hot
// paths (and the RP2040's RAM-placed run loop) pay one compare.

impl Vm {
    /// The image and the local offset of an image container. Verified
    /// references always resolve; an unresolvable one (a bug) reads as an
    /// empty object in image 0 instead of panicking on a board.
    #[inline(never)]
    fn image_obj(&self, v: Value) -> Option<(bytecode::ImageView<'static>, usize, usize)> {
        let (img, off) = self.image_of(v)?;
        let view = self.images[img].view;
        (off < view.bytes().len()).then_some((view, img, off))
    }

    /// [`kind_of`](Self::kind_of) of an image container.
    #[cold]
    #[inline(never)]
    pub(crate) fn image_container_kind(&self, v: Value) -> u8 {
        use bytecode::image::kind as ik;
        match self.image_obj(v).map(|(view, _, off)| view.kind_at(off)) {
            Some(ik::LIST) => kind::LIST,
            Some(ik::MAP) => kind::HASH,
            Some(ik::PAIR) => kind::PAIR,
            _ => 0,
        }
    }

    #[cold]
    #[inline(never)]
    fn image_list_flags(&self, l: Value) -> u8 {
        match self.image_obj(l) {
            Some((view, _, off)) if view.list_flags(off) & bytecode::image::list::SEQ != 0 => {
                LF_SEQ
            }
            _ => 0,
        }
    }

    #[cold]
    #[inline(never)]
    fn image_list_len(&self, l: Value) -> usize {
        match self.image_obj(l) {
            Some((view, _, off)) => view.list_len(off),
            None => 0,
        }
    }

    #[cold]
    #[inline(never)]
    fn image_list_get(&self, l: Value, i: usize) -> Value {
        match self.image_obj(l) {
            Some((view, img, off)) if i < view.list_len(off) => {
                self.rebase(img, view.list_elem(off, i))
            }
            _ => Value::EMPTY,
        }
    }

    /// `INDEX` of an image container `t` by `i` (ADR 0016 D3): element `i`
    /// of an image `LIST` (a hole reads as `Any`, as on the heap path), or
    /// `None` when `t` is not a list, `i` is not a small Int in range: the
    /// caller's slow path (`index_value`) answers those. One cold call with
    /// one image lookup, where `kind_of`, `list_len` and `list_get` made
    /// three: a read in `t/qemu/const-table.raku` measured 438 -> 269
    /// instructions on the M33 (a heap read 187), 570 -> 365 as ARMv6-M (249),
    /// 2026-12-04.
    #[cold]
    #[inline(never)]
    pub(crate) fn image_index(&self, t: Value, i: Value) -> Option<Value> {
        if !i.is_small_int() || i.as_int() < 0 {
            return None;
        }
        let (img, off) = self.image_of(t)?;
        let view = self.images[img].view;
        let n = i.as_int() as usize;
        if off >= view.bytes().len()
            || view.kind_at(off) != bytecode::image::kind::LIST
            || n >= view.list_len(off)
        {
            return None;
        }
        let v = self.rebase(img, view.list_elem(off, n));
        Some(if v.is_empty() {
            self.type_object(crate::Bt::Any)
        } else {
            v
        })
    }

    #[cold]
    #[inline(never)]
    fn image_pair_part(&self, p: Value, value: bool) -> Value {
        match self.image_obj(p) {
            Some((view, img, off)) => {
                let (k, v) = view.pair_at(off);
                self.rebase(img, if value { v } else { k })
            }
            None => Value::NIL,
        }
    }

    /// The flags word of an image `LIST` (`SEQ`, `ARRAY`) or `MAP`
    /// (`HASH`) as the image stores them (0 for a `PAIR`): what
    /// [`Vm::write_const`] copies and `&__const-copy` reads.
    #[cold]
    #[inline(never)]
    pub fn image_raw_flags(&self, v: Value) -> u32 {
        use bytecode::image::kind as ik;
        match self.image_obj(v) {
            Some((view, _, off)) => match view.kind_at(off) {
                ik::LIST => view.list_flags(off),
                ik::MAP => view.map_flags(off),
                _ => 0,
            },
            None => 0,
        }
    }

    /// Number of entries of an image `MAP`.
    #[cold]
    #[inline(never)]
    pub(crate) fn image_map_len(&self, h: Value) -> usize {
        match self.image_obj(h) {
            Some((view, _, off)) => view.map_len(off),
            None => 0,
        }
    }

    /// Key and value of entry `i` (insertion order) of an image `MAP`.
    #[cold]
    #[inline(never)]
    pub(crate) fn image_map_slot(&self, h: Value, i: usize) -> (Value, Value) {
        match self.image_obj(h) {
            Some((view, img, off)) if i < view.map_len(off) => {
                let (k, v) = view.map_entry(off, i);
                (self.rebase(img, k), self.rebase(img, v))
            }
            _ => (Value::EMPTY, Value::EMPTY),
        }
    }

    /// The entry of an image `MAP` with the key bytes `key` (binary search
    /// through its index).
    #[cold]
    #[inline(never)]
    pub(crate) fn image_map_find(&self, h: Value, key: &[u8]) -> Option<usize> {
        let (view, _, off) = self.image_obj(h)?;
        view.map_find(off, key)
    }
}

/// Asserts, in release builds too, that `v` is not an image reference (nor
/// a small Int or an immediate): the infallible writers' net (ADR 0016
/// D3). One test of the two tag bits, so it stays cheap where it is
/// inlined (every `set_field`); `heap_ref`'s debug assertion checks the
/// full heap predicate.
#[inline(always)]
pub(crate) fn assert_heap(v: Value) {
    if v.0 & 3 != 0 {
        not_heap();
    }
}

#[cold]
#[inline(never)]
fn not_heap() -> ! {
    panic!("write to a value that is not a heap object (an image constant?)")
}

/// Number of codepoints in UTF-8 bytes.
pub fn count_chars(s: &[u8]) -> usize {
    s.iter().filter(|&&b| b & 0xC0 != 0x80).count()
}
