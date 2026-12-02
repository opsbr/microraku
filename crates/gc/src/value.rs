//! Heap references and object headers: the only parts of the value
//! representation (ADR 0002) and object layout (ADR 0003) the collector needs.

/// Size of one heap block in bytes. Objects occupy a whole number of blocks.
pub const BLOCK_BYTES: usize = 16;
/// Size of a payload word (and of the header word) in bytes.
pub const WORD_BYTES: usize = 4;
/// Size of the object header in bytes; payload word 0 follows it.
pub const HEADER_BYTES: usize = 4;
/// Payload words that fit in a one-block object (16 bytes minus the header).
pub const WORDS_IN_HEAD_BLOCK: usize = (BLOCK_BYTES - HEADER_BYTES) / WORD_BYTES;
/// `scan` value meaning "trace every payload word in the allocation".
pub const SCAN_ALL: u16 = 0xFFFF;
/// Largest number of blocks a heap may have: offsets must fit in a `u32`.
pub const MAX_BLOCKS: usize = 1 << 28;

/// The ADR 0002 heap-reference predicate.
///
/// A word is a heap reference iff its low two bits are `00` and its block
/// offset (`word & !0xF`) is non-zero. Bits 2 and 3 (the U and I flags) are
/// ignored. The word `0` (`EMPTY`) is not a reference. `vm-core::Value` must
/// agree with this predicate.
#[inline]
pub const fn is_heap_ref(word: u32) -> bool {
    word & 3 == 0 && word & !0xF != 0
}

/// The object a heap-reference word points to: masks off the low 4 bits
/// (tag and U/I flags).
///
/// This does not check [`is_heap_ref`]; use [`Ref::from_word`] for a checked
/// conversion.
#[inline]
pub const fn ref_of(word: u32) -> Ref {
    Ref(word & !0xF)
}

/// A reference to a heap object: the byte offset of its head block from the
/// heap base. Always a multiple of 16.
///
/// A `Ref` is plain data and may be stale or bogus. Every heap accessor is
/// memory-safe for any `Ref`; the unchecked accessors debug-assert validity
/// and panic on offsets outside the arena, the `try_*` accessors return
/// `None` for anything that is not a live object.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(transparent)]
pub struct Ref(u32);

impl Ref {
    /// `Some(ref)` iff `word` is a heap reference by [`is_heap_ref`].
    #[inline]
    pub const fn from_word(word: u32) -> Option<Ref> {
        if is_heap_ref(word) {
            Some(ref_of(word))
        } else {
            None
        }
    }

    /// The byte offset of the object's head block from the heap base.
    #[inline]
    pub const fn offset(self) -> u32 {
        self.0
    }

    /// The reference as a value word with the U and I flags clear.
    #[inline]
    pub const fn to_word(self) -> u32 {
        self.0
    }

    #[inline]
    pub(crate) const fn block(self) -> usize {
        (self.0 >> 4) as usize
    }

    #[inline]
    pub(crate) const fn from_block(block: usize) -> Ref {
        Ref((block as u32) << 4)
    }

    /// Index of the header word in the arena's word array.
    #[inline]
    pub(crate) const fn word_index(self) -> usize {
        (self.0 >> 2) as usize
    }
}

/// The first word of every object (ADR 0003).
///
/// | Bits  | Field  |
/// | ----- | ------ |
/// | 0–7   | `kind` (VM-defined) |
/// | 8–15  | `flags` (VM-defined) |
/// | 16–31 | `scan`: payload words to trace from word 0; [`SCAN_ALL`] = all |
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(transparent)]
pub struct Header(u32);

impl Header {
    /// Packs a header.
    #[inline]
    pub const fn new(kind: u8, flags: u8, scan: u16) -> Header {
        Header(kind as u32 | (flags as u32) << 8 | (scan as u32) << 16)
    }

    /// A header from its raw word.
    #[inline]
    pub const fn from_bits(bits: u32) -> Header {
        Header(bits)
    }

    /// The raw header word.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// The VM-defined object kind.
    #[inline]
    pub const fn kind(self) -> u8 {
        self.0 as u8
    }

    /// The VM-defined flag byte.
    #[inline]
    pub const fn flags(self) -> u8 {
        (self.0 >> 8) as u8
    }

    /// Number of payload words the collector traces, starting at word 0.
    #[inline]
    pub const fn scan(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// This header with the flag byte replaced.
    #[inline]
    pub const fn with_flags(self, flags: u8) -> Header {
        Header((self.0 & !0xFF00) | (flags as u32) << 8)
    }

    /// This header with the scan count replaced.
    #[inline]
    pub const fn with_scan(self, scan: u16) -> Header {
        Header((self.0 & 0xFFFF) | (scan as u32) << 16)
    }
}

/// Number of blocks an object with `payload_bytes` of payload occupies, or
/// `None` on arithmetic overflow.
#[inline]
pub const fn blocks_for(payload_bytes: usize) -> Option<usize> {
    match payload_bytes.checked_add(HEADER_BYTES + BLOCK_BYTES - 1) {
        Some(t) => Some(t / BLOCK_BYTES),
        None => None,
    }
}
