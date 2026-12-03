//! [`Value`]: the 32-bit tagged word of ADR 0002.
//!
//! | Low bits | Kind | Payload |
//! | --- | --- | --- |
//! | `...1` | small Int | `(word as i32) >> 1`, −2^30 … 2^30−1 (larger Ints: boxed `INT` objects, ADR 0011) |
//! | `..00` | heap reference | `word & !0xF` = byte offset; bit 2 = U (type object), bit 3 = I (itemized) |
//! | `.010` | image reference | segment id `word >> 29`, byte offset `(word >> 3) & 0x03FF_FFFF` |
//! | `.110` | immediate | `word >> 3`: 0 Nil, 1 False, 2 True, 3 Empty (empty Slip) |
//!
//! The word `0` is [`Value::EMPTY`], an internal "no value" sentinel Raku
//! code never sees (unbound optional parameters, uninitialised state
//! variables, unused buffer slots).

use gc::Ref;

/// A microraku value: one 32-bit word.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
#[repr(transparent)]
pub struct Value(pub u32);

/// Smallest small Int. Ints outside `SMALL_INT_MIN..=SMALL_INT_MAX` are
/// boxed 64-bit Ints (heap or image `INT` objects, ADR 0011); read any Int
/// with [`Vm::int_of`](crate::Vm::int_of).
pub const SMALL_INT_MIN: i64 = -(1 << 30);
/// Largest small Int.
pub const SMALL_INT_MAX: i64 = (1 << 30) - 1;

/// U flag: a heap reference to a class descriptor with U set is the type
/// object.
pub const U_BIT: u32 = 0x4;
/// I flag: itemized (does not flatten).
pub const I_BIT: u32 = 0x8;

impl Value {
    /// The internal "no value" sentinel.
    pub const EMPTY: Value = Value(0);
    /// `Nil`
    pub const NIL: Value = Value(0b110);
    /// `False`
    pub const FALSE: Value = Value(1 << 3 | 0b110);
    /// `True`
    pub const TRUE: Value = Value(2 << 3 | 0b110);
    /// `Empty` (the empty Slip).
    pub const EMPTY_SLIP: Value = Value(3 << 3 | 0b110);

    /// A small Int; `v` must be in range ([`SMALL_INT_MIN`]..=[`SMALL_INT_MAX`]),
    /// which debug builds check (an out-of-range `v` would silently lose its
    /// top bit). For a value that may not fit, use
    /// [`Vm::int_result`](crate::Vm::int_result), which boxes.
    #[inline(always)]
    pub const fn int(v: i32) -> Value {
        debug_assert!(v as i64 >= SMALL_INT_MIN && v as i64 <= SMALL_INT_MAX);
        Value(((v << 1) | 1) as u32)
    }

    /// A small Int, or `None` if `v` is out of range.
    #[inline(always)]
    pub const fn try_int(v: i64) -> Option<Value> {
        if v >= SMALL_INT_MIN && v <= SMALL_INT_MAX {
            Some(Value::int(v as i32))
        } else {
            None
        }
    }

    /// A Bool.
    #[inline(always)]
    pub const fn bool(b: bool) -> Value {
        if b {
            Value::TRUE
        } else {
            Value::FALSE
        }
    }

    /// True for a small Int. Not every Int is small: boxed Ints are heap or
    /// image references ([`Vm::int_of`](crate::Vm::int_of) reads both).
    #[inline(always)]
    pub const fn is_small_int(self) -> bool {
        self.0 & 1 == 1
    }

    /// The small Int payload. Only for values known to be small Ints
    /// (internal counts, indices and flags; debug builds check): user values
    /// may be boxed Ints, which [`Vm::int_of`](crate::Vm::int_of) reads.
    #[inline(always)]
    pub const fn as_int(self) -> i32 {
        debug_assert!(self.is_small_int());
        (self.0 as i32) >> 1
    }

    /// The small Int, if this is one.
    #[inline(always)]
    pub const fn to_small_int(self) -> Option<i32> {
        if self.is_small_int() {
            Some(self.as_int())
        } else {
            None
        }
    }

    /// True for a heap reference (by the `gc` predicate).
    #[inline(always)]
    pub const fn is_heap(self) -> bool {
        gc::is_heap_ref(self.0)
    }

    /// The referenced heap object (flags masked off). Only meaningful if
    /// [`is_heap`](Self::is_heap).
    #[inline(always)]
    pub const fn heap_ref(self) -> Ref {
        gc::ref_of(self.0)
    }

    /// A plain heap reference (no flags).
    #[inline(always)]
    pub const fn from_ref(r: Ref) -> Value {
        Value(r.to_word())
    }

    /// The U flag (type object).
    #[inline(always)]
    pub const fn is_type_object(self) -> bool {
        self.is_heap() && self.0 & U_BIT != 0
    }

    /// The I flag (itemized).
    #[inline(always)]
    pub const fn is_itemized(self) -> bool {
        self.is_heap() && self.0 & I_BIT != 0
    }

    /// With the I flag set (heap references only; other values unchanged).
    #[inline(always)]
    pub const fn itemized(self) -> Value {
        if self.is_heap() {
            Value(self.0 | I_BIT)
        } else {
            self
        }
    }

    /// With the I flag clear.
    #[inline(always)]
    pub const fn decont(self) -> Value {
        if self.is_heap() {
            Value(self.0 & !I_BIT)
        } else {
            self
        }
    }

    /// True for an image reference.
    #[inline(always)]
    pub const fn is_image(self) -> bool {
        self.0 & 7 == 0b010
    }

    /// Segment id of an image reference.
    #[inline(always)]
    pub const fn image_seg(self) -> usize {
        (self.0 >> 29) as usize
    }

    /// Byte offset of an image reference within its segment.
    #[inline(always)]
    pub const fn image_off(self) -> usize {
        ((self.0 >> 3) & 0x03FF_FFFF) as usize
    }

    /// An image reference.
    #[inline(always)]
    pub const fn image(seg: usize, off: usize) -> Value {
        Value((seg as u32) << 29 | (off as u32) << 3 | 0b010)
    }

    /// True for an immediate (Nil, True, False, Empty).
    #[inline(always)]
    pub const fn is_imm(self) -> bool {
        self.0 & 7 == 0b110
    }

    /// True for EMPTY.
    #[inline(always)]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Identity (`===` for reference types): words equal after masking I.
    #[inline(always)]
    pub const fn same(self, other: Value) -> bool {
        self.decont().0 == other.decont().0
    }

    /// The raw word.
    #[inline(always)]
    pub const fn bits(self) -> u32 {
        self.0
    }
}
