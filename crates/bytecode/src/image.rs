//! The image format: header, data area, constant table, globals table.
//!
//! An image is a read-only, position-independent byte string: everything in
//! it is referenced by byte offset from the image start, so it runs in place
//! from flash (XIP) or RAM. All words are little-endian `u32`s, 4-aligned.
//! See `docs/adr/0007-bytecode-and-image-format.md` for the full layout.
//!
//! * [`Image::from_bytes`] verifies an image and returns an [`ImageView`]
//!   that borrows the bytes; nothing is copied.
//! * [`ImageBuilder`] writes images (used by the compiler).
//!
//! Values in the constant table use the VM's value encoding
//! (`docs/adr/0002-value-representation.md`): small ints (`...1`),
//! immediates (`.110`) and *image references* (`.010`) with image id 0 and
//! the byte offset of a data-area object; the VM ORs in the id of the image
//! it loaded the constant from.

use alloc::vec::Vec;

use crate::verify::{self, VerifyError};

/// `"MRBC"` as a little-endian word.
pub const MAGIC: u32 = u32::from_le_bytes(*b"MRBC");
/// Major format version: an image with a different major version is
/// rejected.
pub const VERSION_MAJOR: u16 = 1;
/// Minor format version: images with a newer minor version are rejected
/// (they may use opcodes this VM does not know); older ones are accepted.
///
/// * 1.1: `ITEMASSIGN`, `TYPEASSIGN`, `RWPARAM`.
/// * 1.2 (ADR 0011): the `INT` data object (64-bit Int constants), and the
///   `NCOERCE`, `MMIOREAD` and `MMIOWRITE` instructions.
pub const VERSION_MINOR: u16 = 2;

/// Header size in words.
pub const HEADER_WORDS: usize = 16;
/// Header size in bytes.
pub const HEADER_BYTES: usize = HEADER_WORDS * 4;

/// Header word indices.
pub mod hdr {
    /// [`super::MAGIC`]
    pub const MAGIC: usize = 0;
    /// `major << 16 | minor`
    pub const VERSION: usize = 1;
    /// Image flags (`FLAG_*`).
    pub const FLAGS: usize = 2;
    /// Total image length in bytes.
    pub const LENGTH: usize = 3;
    /// CRC-32 of the whole image with this word read as zero.
    pub const CHECKSUM: usize = 4;
    /// Header length in words (16).
    pub const HEADER_WORDS: usize = 5;
    /// Data area byte offset.
    pub const DATA_OFF: usize = 6;
    /// Data area length in bytes.
    pub const DATA_LEN: usize = 7;
    /// Constant table byte offset.
    pub const CONST_OFF: usize = 8;
    /// Number of constants.
    pub const CONST_COUNT: usize = 9;
    /// Globals table byte offset.
    pub const GLOBALS_OFF: usize = 10;
    /// Number of globals.
    pub const GLOBALS_COUNT: usize = 11;
    /// Image reference (offset) of the main code object, or 0.
    pub const MAIN: usize = 12;
    /// Number of inline-cache slots the VM must allocate in RAM.
    pub const NCACHE: usize = 13;
    /// Image reference of the source name string, or 0.
    pub const SOURCE: usize = 14;
    /// Reserved, 0.
    pub const RESERVED: usize = 15;
}

/// Image flag: Num is `f32` (the `num32` build); the VM rejects a mismatch.
pub const FLAG_NUM32: u32 = 1;
/// Image flag: the image is a module or prelude (no main program).
pub const FLAG_LIBRARY: u32 = 2;
/// Every flag this version understands.
pub const KNOWN_FLAGS: u32 = FLAG_NUM32 | FLAG_LIBRARY;

/// Data-area object kinds (low byte of an object's header word; the high 24
/// bits are its size in words, header included).
pub mod kind {
    /// UTF-8 string: `[hdr, byte_len, char_count, bytes.. (zero-padded)]`.
    pub const STR: u8 = 1;
    /// Number: `[hdr, f64 low word, f64 high word]`.
    pub const NUM: u8 = 2;
    /// Code object; see [`super::code`].
    pub const CODE: u8 = 3;
    /// A 64-bit Int outside the small-Int range: `[hdr, low word, high
    /// word]` (two's complement). Values that fit a small Int are always
    /// small Ints, never `INT` objects (the verifier checks), so each Int
    /// has exactly one form (ADR 0011).
    pub const INT: u8 = 4;
}

/// Smallest small Int (31-bit, ADR 0002).
pub const SMALL_INT_MIN: i64 = -(1 << 30);
/// Largest small Int.
pub const SMALL_INT_MAX: i64 = (1 << 30) - 1;

/// Code-object word layout.
pub mod code {
    /// `nregs:8 | nreq:8 | nopt:8 | flags:8`
    pub const SHAPE: usize = 1;
    /// `nupvals:16 | nstates:16`
    pub const CLOSURE: usize = 2;
    /// `ncode:16 | nexc:16`
    pub const COUNTS: usize = 3;
    /// `nlines:16 | reserved:16`
    pub const LINES: usize = 4;
    /// Image reference of the name string, or 0.
    pub const NAME: usize = 5;
    /// First instruction word.
    pub const CODE: usize = 6;

    /// Flag: arguments are copied into registers `0..` directly (only
    /// positionals, `nreq` required then `nopt` optional). Otherwise the
    /// argument object is in register 0 and the prologue binds parameters
    /// with `ARG*` instructions.
    pub const F_SIMPLE: u8 = 1;
    /// Flag: a method (register 0 or the first positional is `self`).
    pub const F_METHOD: u8 = 2;
    /// Flag: a routine (sub or method): the target of `return`.
    pub const F_ROUTINE: u8 = 4;
    /// Flag: takes any number of positionals (slurpy).
    pub const F_SLURPY: u8 = 8;
    /// Flag: the main body of an image.
    pub const F_MAIN: u8 = 16;
    /// Flag: a WhateverCode (`* + 1`); format 1.1.
    pub const F_WHATEVER: u8 = 32;
    /// Every flag this version understands.
    pub const F_KNOWN: u8 = 63;

    /// Largest number of instruction words in one code object.
    pub const MAX_CODE_WORDS: usize = 0xFFFF;
}

/// Globals-table entry flags.
pub mod global {
    /// The image defines this global (a new slot); otherwise it imports
    /// an existing one by name.
    pub const DEFINE: u32 = 1;
    /// The definition is visible to images loaded later (by name).
    pub const EXPORT: u32 = 2;
    /// Every flag this version understands.
    pub const KNOWN: u32 = 3;
}

/// Tag of an image reference value (`.010`).
pub const IMAGE_REF_TAG: u32 = 0b010;
/// Largest byte offset an image reference can hold.
pub const MAX_IMAGE_BYTES: usize = 1 << 26;

/// The image-relative reference value for a data-area object at `offset`.
#[inline]
pub const fn image_ref(offset: u32) -> u32 {
    offset << 3 | IMAGE_REF_TAG
}

/// The byte offset of an image reference value (any image id).
#[inline]
pub const fn image_ref_offset(word: u32) -> usize {
    ((word >> 3) & 0x03FF_FFFF) as usize
}

/// True if `word` is an image reference.
#[inline]
pub const fn is_image_ref(word: u32) -> bool {
    word & 7 == IMAGE_REF_TAG
}

/// Small-int constant value.
#[inline]
pub const fn small_int(v: i32) -> u32 {
    ((v << 1) | 1) as u32
}

/// Immediate value words (ADR 0002).
pub mod imm {
    /// Nil
    pub const NIL: u32 = 0b110;
    /// False
    pub const FALSE: u32 = 1 << 3 | 0b110;
    /// True
    pub const TRUE: u32 = 2 << 3 | 0b110;
    /// Empty (the empty Slip)
    pub const EMPTY_SLIP: u32 = 3 << 3 | 0b110;
}

/// Reads the little-endian word at byte offset `off`.
#[inline(always)]
pub fn word_at(bytes: &[u8], off: usize) -> u32 {
    let b = &bytes[off..off + 4];
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Namespace for [`Image::from_bytes`].
pub struct Image;

impl Image {
    /// Verifies `bytes` and returns a view borrowing them. Every image must
    /// pass this before it runs; afterwards the interpreter may assume it is
    /// well formed (registers, constants, jump targets in range).
    pub fn from_bytes(bytes: &[u8]) -> Result<ImageView<'_>, VerifyError> {
        verify::verify(bytes)?;
        Ok(ImageView { bytes })
    }
}

/// A verified image (or one being verified). Cheap to copy.
#[derive(Clone, Copy)]
pub struct ImageView<'a> {
    pub(crate) bytes: &'a [u8],
}

/// A string object in an image.
#[derive(Clone, Copy)]
pub struct StrView<'a> {
    /// UTF-8 bytes.
    pub bytes: &'a [u8],
    /// Number of codepoints.
    pub chars: u32,
}

/// One entry of the globals table.
#[derive(Clone, Copy)]
pub struct GlobalEntry<'a> {
    /// The global's name, e.g. `$x`, `&say`, `Int`.
    pub name: &'a str,
    /// `global::*` flags.
    pub flags: u32,
}

/// An exception-table entry: a throw at `pc` in `start..end` stores the
/// exception in register `reg` and jumps to `handler`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct ExcEntry {
    /// First covered pc (word index).
    pub start: u16,
    /// One past the last covered pc.
    pub end: u16,
    /// Handler pc.
    pub handler: u16,
    /// Register receiving the exception.
    pub reg: u8,
}

/// A code object in an image.
#[derive(Clone, Copy)]
pub struct CodeView<'a> {
    bytes: &'a [u8],
    /// Byte offset of the code object in the image.
    pub offset: usize,
}

impl<'a> ImageView<'a> {
    /// A view without verification, for the verifier itself and tests.
    pub(crate) fn unchecked(bytes: &'a [u8]) -> Self {
        ImageView { bytes }
    }

    /// The image bytes.
    #[inline]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    #[inline]
    fn hdr(&self, i: usize) -> u32 {
        word_at(self.bytes, i * 4)
    }

    /// Image flags.
    pub fn flags(&self) -> u32 {
        self.hdr(hdr::FLAGS)
    }

    /// Number of constants.
    pub fn const_count(&self) -> usize {
        self.hdr(hdr::CONST_COUNT) as usize
    }

    /// Constant `i` (image-relative value word).
    #[inline(always)]
    pub fn constant(&self, i: usize) -> u32 {
        word_at(self.bytes, self.hdr(hdr::CONST_OFF) as usize + i * 4)
    }

    /// Number of globals.
    pub fn global_count(&self) -> usize {
        self.hdr(hdr::GLOBALS_COUNT) as usize
    }

    /// Globals-table entry `i`.
    pub fn global(&self, i: usize) -> GlobalEntry<'a> {
        let off = self.hdr(hdr::GLOBALS_OFF) as usize + i * 8;
        let name = self.str_at(image_ref_offset(word_at(self.bytes, off)));
        GlobalEntry {
            // Verified UTF-8.
            name: core::str::from_utf8(name.bytes).unwrap_or(""),
            flags: word_at(self.bytes, off + 4),
        }
    }

    /// The `global::*` flags of globals-table entry `i` (no name lookup).
    #[inline]
    pub fn global_flags(&self, i: usize) -> u32 {
        word_at(self.bytes, self.hdr(hdr::GLOBALS_OFF) as usize + i * 8 + 4)
    }

    /// The name of globals-table entry `i` as bytes (verified UTF-8; no
    /// re-validation, unlike [`global`](Self::global)).
    #[inline]
    pub fn global_name_bytes(&self, i: usize) -> &'a [u8] {
        let off = self.hdr(hdr::GLOBALS_OFF) as usize + i * 8;
        self.str_at(image_ref_offset(word_at(self.bytes, off))).bytes
    }

    /// Offset of the main code object, if any.
    pub fn main(&self) -> Option<usize> {
        match self.hdr(hdr::MAIN) {
            0 => None,
            w => Some(image_ref_offset(w)),
        }
    }

    /// Number of inline-cache slots.
    pub fn ncache(&self) -> usize {
        self.hdr(hdr::NCACHE) as usize
    }

    /// The source name, if recorded.
    pub fn source_name(&self) -> Option<&'a str> {
        match self.hdr(hdr::SOURCE) {
            0 => None,
            w => core::str::from_utf8(self.str_at(image_ref_offset(w)).bytes).ok(),
        }
    }

    /// Kind byte of the data object at `off`.
    #[inline]
    pub fn kind_at(&self, off: usize) -> u8 {
        self.bytes[off]
    }

    /// The string object at `off`.
    #[inline]
    pub fn str_at(&self, off: usize) -> StrView<'a> {
        let len = word_at(self.bytes, off + 4) as usize;
        let chars = word_at(self.bytes, off + 8);
        StrView {
            bytes: &self.bytes[off + 12..off + 12 + len],
            chars,
        }
    }

    /// The number object at `off`.
    #[inline]
    pub fn num_at(&self, off: usize) -> f64 {
        let lo = word_at(self.bytes, off + 4) as u64;
        let hi = word_at(self.bytes, off + 8) as u64;
        f64::from_bits(hi << 32 | lo)
    }

    /// The Int object at `off`.
    #[inline]
    pub fn int_at(&self, off: usize) -> i64 {
        let lo = word_at(self.bytes, off + 4) as u64;
        let hi = word_at(self.bytes, off + 8) as u64;
        (hi << 32 | lo) as i64
    }

    /// The code object at `off`.
    #[inline]
    pub fn code_at(&self, off: usize) -> CodeView<'a> {
        CodeView {
            bytes: self.bytes,
            offset: off,
        }
    }

    /// Every data-area object as `(offset, kind)`, in order. Only
    /// meaningful on a verified image.
    pub fn objects(&self) -> impl Iterator<Item = (usize, u8)> + 'a {
        let bytes = self.bytes;
        let start = word_at(bytes, hdr::DATA_OFF * 4) as usize;
        let end = start + word_at(bytes, hdr::DATA_LEN * 4) as usize;
        let mut off = start;
        core::iter::from_fn(move || {
            if off >= end {
                return None;
            }
            let h = word_at(bytes, off);
            let here = off;
            off += ((h >> 8) as usize).max(1) * 4;
            Some((here, h as u8))
        })
    }
}

impl<'a> CodeView<'a> {
    #[inline(always)]
    fn w(&self, i: usize) -> u32 {
        word_at(self.bytes, self.offset + i * 4)
    }

    /// Number of registers.
    #[inline]
    pub fn nregs(&self) -> usize {
        self.w(code::SHAPE) as u8 as usize
    }

    /// Required positional parameters.
    #[inline]
    pub fn nreq(&self) -> usize {
        (self.w(code::SHAPE) >> 8) as u8 as usize
    }

    /// Optional positional parameters.
    #[inline]
    pub fn nopt(&self) -> usize {
        (self.w(code::SHAPE) >> 16) as u8 as usize
    }

    /// `code::F_*` flags.
    #[inline]
    pub fn flags(&self) -> u8 {
        (self.w(code::SHAPE) >> 24) as u8
    }

    /// Number of upvalues.
    #[inline]
    pub fn nupvals(&self) -> usize {
        (self.w(code::CLOSURE) & 0xFFFF) as usize
    }

    /// Number of state slots.
    #[inline]
    pub fn nstates(&self) -> usize {
        (self.w(code::CLOSURE) >> 16) as usize
    }

    /// Number of instruction words.
    #[inline]
    pub fn ncode(&self) -> usize {
        (self.w(code::COUNTS) & 0xFFFF) as usize
    }

    /// Number of exception-table entries.
    #[inline]
    pub fn nexc(&self) -> usize {
        (self.w(code::COUNTS) >> 16) as usize
    }

    /// Number of line-table entries.
    #[inline]
    pub fn nlines(&self) -> usize {
        (self.w(code::LINES) & 0xFFFF) as usize
    }

    /// The routine's name, if any.
    pub fn name(&self) -> Option<&'a str> {
        match self.w(code::NAME) {
            0 => None,
            w => {
                let v = ImageView::unchecked(self.bytes);
                core::str::from_utf8(v.str_at(image_ref_offset(w)).bytes).ok()
            }
        }
    }

    /// Byte offset (in the image) of instruction word 0.
    #[inline(always)]
    pub fn code_start(&self) -> usize {
        self.offset + code::CODE * 4
    }

    /// Instruction word `pc`.
    #[inline(always)]
    pub fn insn(&self, pc: usize) -> u32 {
        word_at(self.bytes, self.code_start() + pc * 4)
    }

    fn upval_start(&self) -> usize {
        self.code_start() + self.ncode() * 4
    }

    /// Upvalue descriptor `i` (`UPVAL_FROM_PARENT` bit plus index).
    pub fn upval(&self, i: usize) -> u16 {
        let off = self.upval_start() + i * 2;
        u16::from_le_bytes([self.bytes[off], self.bytes[off + 1]])
    }

    fn exc_start(&self) -> usize {
        self.upval_start() + self.nupvals().div_ceil(2) * 4
    }

    /// Exception-table entry `i`.
    pub fn exc(&self, i: usize) -> ExcEntry {
        let off = self.exc_start() + i * 8;
        let w0 = word_at(self.bytes, off);
        let w1 = word_at(self.bytes, off + 4);
        ExcEntry {
            start: w0 as u16,
            end: (w0 >> 16) as u16,
            handler: w1 as u16,
            reg: (w1 >> 16) as u8,
        }
    }

    fn line_start(&self) -> usize {
        self.exc_start() + self.nexc() * 8
    }

    /// Line-table entry `i` as `(pc, line)`: instructions from `pc` up to
    /// the next entry come from `line`.
    pub fn line_entry(&self, i: usize) -> (usize, u32) {
        let w = word_at(self.bytes, self.line_start() + i * 4);
        ((w & 0xFFFF) as usize, w >> 16)
    }

    /// The source line of the instruction at `pc` (0 if unknown).
    pub fn line_of(&self, pc: usize) -> u32 {
        let n = self.nlines();
        let (mut lo, mut hi) = (0, n);
        // Last entry with entry.pc <= pc.
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.line_entry(mid).0 <= pc {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            0
        } else {
            self.line_entry(lo - 1).1
        }
    }

    /// Size of the code object in words, header included.
    pub fn size_words(&self) -> usize {
        (self.w(0) >> 8) as usize
    }
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

/// A code object to add with [`ImageBuilder::add_code`].
#[derive(Clone, Default)]
pub struct CodeDesc {
    /// Name (routines), or `None`.
    pub name: Option<alloc::string::String>,
    /// Number of registers (at most 255).
    pub nregs: u8,
    /// Required positional parameters.
    pub nreq: u8,
    /// Optional positional parameters.
    pub nopt: u8,
    /// `code::F_*` flags.
    pub flags: u8,
    /// Upvalue descriptors.
    pub upvals: Vec<u16>,
    /// Number of state slots.
    pub nstates: u16,
    /// Instruction words.
    pub code: Vec<u32>,
    /// Exception table (innermost handlers first).
    pub exc: Vec<ExcEntry>,
    /// Line table: `(pc, line)` sorted by pc.
    pub lines: Vec<(u16, u16)>,
}

/// Builds an image. Strings and numbers are deduplicated.
///
/// Every buffer grows fallibly: when the heap cannot hold the next
/// doubling, the builder records it ([`ImageBuilder::out_of_memory`]), the
/// adders return placeholder references, and [`ImageBuilder::finish`] fails
/// with [`BuildError::OutOfMemory`]. A compiler on a small board polls the
/// flag and stops early; the program never aborts on a buffer whose size
/// follows the input.
#[derive(Default)]
pub struct ImageBuilder {
    oom: bool,
    data: Vec<u32>,
    consts: Vec<u32>,
    globals: Vec<(u32, u32)>,
    strs: Vec<(alloc::string::String, u32)>,
    nums: Vec<(u64, u32)>,
    ints: Vec<(i64, u32)>,
    main: u32,
    ncache: u32,
    flags: u32,
    source: u32,
}

/// The image would exceed a format limit.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum BuildError {
    /// More than 64 MiB of data.
    TooLarge,
    /// More than 65536 constants.
    TooManyConstants,
    /// More than 65536 globals.
    TooManyGlobals,
    /// A code object has more than 65535 instruction words.
    CodeTooLong,
    /// More than 65536 inline-cache slots.
    TooManyCaches,
    /// The heap could not hold the image while it was built.
    OutOfMemory,
}

impl BuildError {
    /// A short description.
    pub fn as_str(self) -> &'static str {
        match self {
            BuildError::TooLarge => "image too large",
            BuildError::TooManyConstants => "too many constants (more than 65536)",
            BuildError::TooManyGlobals => "too many globals (more than 65536)",
            BuildError::CodeTooLong => "routine too long (more than 65535 instructions)",
            BuildError::TooManyCaches => "too many method call sites (more than 65536)",
            BuildError::OutOfMemory => "out of memory while building the image",
        }
    }
}

impl ImageBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets image flags (`FLAG_*`).
    pub fn set_flags(&mut self, flags: u32) {
        self.flags = flags;
    }

    fn data_offset(&self) -> u32 {
        (HEADER_BYTES + self.data.len() * 4) as u32
    }

    /// The offset (from the image start) at which the next data-area
    /// object will be placed: every object added from now on is at or after
    /// it (a linked image records where each unit's objects begin).
    pub fn data_end(&self) -> u32 {
        self.data_offset()
    }

    /// True once a buffer could not grow: [`finish`](Self::finish) will
    /// fail with [`BuildError::OutOfMemory`].
    pub fn out_of_memory(&self) -> bool {
        self.oom
    }

    /// Makes room for `n` more elements of `v`, or records that the heap is
    /// full (false).
    fn room<T>(oom: &mut bool, v: &mut Vec<T>, n: usize) -> bool {
        if v.capacity() - v.len() >= n {
            return true;
        }
        if *oom || v.try_reserve(n).is_err() {
            *oom = true;
            return false;
        }
        true
    }

    /// Adds (or finds) a string object; returns its image-reference value.
    pub fn add_str(&mut self, s: &str) -> u32 {
        if let Some(&(_, r)) = self.strs.iter().find(|(t, _)| t == s) {
            return r;
        }
        let off = self.data_offset();
        let words = 3 + s.len().div_ceil(4);
        let mut copy = alloc::string::String::new();
        if !Self::room(&mut self.oom, &mut self.data, words)
            || !Self::room(&mut self.oom, &mut self.strs, 1)
            || copy.try_reserve_exact(s.len()).is_err()
        {
            self.oom = true;
            return 0;
        }
        copy.push_str(s);
        self.data.push(kind::STR as u32 | (words as u32) << 8);
        self.data.push(s.len() as u32);
        self.data.push(s.chars().count() as u32);
        for chunk in s.as_bytes().chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            self.data.push(u32::from_le_bytes(b));
        }
        let r = image_ref(off);
        self.strs.push((copy, r));
        r
    }

    /// Adds (or finds) a number object; returns its image-reference value.
    pub fn add_num(&mut self, n: f64) -> u32 {
        let bits = n.to_bits();
        if let Some(&(_, r)) = self.nums.iter().find(|(b, _)| *b == bits) {
            return r;
        }
        let off = self.data_offset();
        if !Self::room(&mut self.oom, &mut self.data, 3) || !Self::room(&mut self.oom, &mut self.nums, 1) {
            return 0;
        }
        self.data.push(kind::NUM as u32 | 3 << 8);
        self.data.push(bits as u32);
        self.data.push((bits >> 32) as u32);
        let r = image_ref(off);
        self.nums.push((bits, r));
        r
    }

    /// The constant word of the Int `v`: a small Int when it fits, else an
    /// `INT` data object (added once per value).
    pub fn add_int(&mut self, v: i64) -> u32 {
        if (SMALL_INT_MIN..=SMALL_INT_MAX).contains(&v) {
            return small_int(v as i32);
        }
        if let Some(&(_, r)) = self.ints.iter().find(|(x, _)| *x == v) {
            return r;
        }
        let off = self.data_offset();
        if !Self::room(&mut self.oom, &mut self.data, 3) || !Self::room(&mut self.oom, &mut self.ints, 1) {
            return 0;
        }
        self.data.push(kind::INT as u32 | 3 << 8);
        self.data.push(v as u64 as u32);
        self.data.push((v as u64 >> 32) as u32);
        let r = image_ref(off);
        self.ints.push((v, r));
        r
    }

    /// Adds a code object; returns its image-reference value.
    pub fn add_code(&mut self, c: &CodeDesc) -> Result<u32, BuildError> {
        if c.code.len() > code::MAX_CODE_WORDS
            || c.exc.len() > 0xFFFF
            || c.lines.len() > 0xFFFF
            || c.upvals.len() > 0xFFFF
        {
            return Err(BuildError::CodeTooLong);
        }
        let name = match &c.name {
            Some(n) => self.add_str(n),
            None => 0,
        };
        let off = self.data_offset();
        let words = code::CODE
            + c.code.len()
            + c.upvals.len().div_ceil(2)
            + c.exc.len() * 2
            + c.lines.len();
        if self.oom || !Self::room(&mut self.oom, &mut self.data, 1 + words) {
            return Err(BuildError::OutOfMemory);
        }
        self.data.push(kind::CODE as u32 | (words as u32) << 8);
        self.data.push(
            c.nregs as u32 | (c.nreq as u32) << 8 | (c.nopt as u32) << 16 | (c.flags as u32) << 24,
        );
        self.data
            .push(c.upvals.len() as u32 | (c.nstates as u32) << 16);
        self.data
            .push(c.code.len() as u32 | (c.exc.len() as u32) << 16);
        self.data.push(c.lines.len() as u32);
        self.data.push(name);
        self.data.extend_from_slice(&c.code);
        for pair in c.upvals.chunks(2) {
            let hi = if pair.len() > 1 { pair[1] as u32 } else { 0 };
            self.data.push(pair[0] as u32 | hi << 16);
        }
        for e in &c.exc {
            self.data.push(e.start as u32 | (e.end as u32) << 16);
            self.data.push(e.handler as u32 | (e.reg as u32) << 16);
        }
        for &(pc, line) in &c.lines {
            self.data.push(pc as u32 | (line as u32) << 16);
        }
        Ok(image_ref(off))
    }

    /// Adds (or finds) a constant value word; returns its index.
    pub fn add_const(&mut self, value: u32) -> Result<u16, BuildError> {
        if let Some(i) = self.consts.iter().position(|&v| v == value) {
            return Ok(i as u16);
        }
        if self.consts.len() >= 0x10000 {
            return Err(BuildError::TooManyConstants);
        }
        if !Self::room(&mut self.oom, &mut self.consts, 1) {
            return Err(BuildError::OutOfMemory);
        }
        self.consts.push(value);
        Ok((self.consts.len() - 1) as u16)
    }

    /// Adds a globals-table entry; returns its index. Entries are not
    /// deduplicated (a REPL line may redefine a name).
    pub fn add_global(&mut self, name: &str, flags: u32) -> Result<u16, BuildError> {
        if self.globals.len() >= 0x10000 {
            return Err(BuildError::TooManyGlobals);
        }
        let r = self.add_str(name);
        if !Self::room(&mut self.oom, &mut self.globals, 1) {
            return Err(BuildError::OutOfMemory);
        }
        self.globals.push((r, flags));
        Ok((self.globals.len() - 1) as u16)
    }

    /// Sets the main code object (an image reference from [`add_code`]).
    ///
    /// [`add_code`]: Self::add_code
    pub fn set_main(&mut self, code_ref: u32) {
        self.main = code_ref;
    }

    /// Reserves `n` more inline-cache slots; returns the first index.
    pub fn add_caches(&mut self, n: u32) -> Result<u16, BuildError> {
        let first = self.ncache;
        if first + n > 0x10000 {
            return Err(BuildError::TooManyCaches);
        }
        self.ncache += n;
        Ok(first as u16)
    }

    /// Records the source name.
    pub fn set_source(&mut self, name: &str) {
        self.source = self.add_str(name);
    }

    /// Serialises the image (with its checksum). The image is written
    /// straight into one buffer of its exact size, reserved fallibly.
    pub fn finish(self) -> Result<Vec<u8>, BuildError> {
        if self.oom {
            return Err(BuildError::OutOfMemory);
        }
        let data_off = HEADER_BYTES;
        let data_len = self.data.len() * 4;
        let const_off = data_off + data_len;
        let globals_off = const_off + self.consts.len() * 4;
        let total = globals_off + self.globals.len() * 8;
        if total >= MAX_IMAGE_BYTES {
            return Err(BuildError::TooLarge);
        }
        let mut bytes: Vec<u8> = Vec::new();
        bytes
            .try_reserve_exact(total)
            .map_err(|_| BuildError::OutOfMemory)?;
        let header = [
            MAGIC,
            (VERSION_MAJOR as u32) << 16 | VERSION_MINOR as u32,
            self.flags,
            total as u32,
            0,
            HEADER_WORDS as u32,
            data_off as u32,
            data_len as u32,
            const_off as u32,
            self.consts.len() as u32,
            globals_off as u32,
            self.globals.len() as u32,
            self.main,
            self.ncache,
            self.source,
            0,
        ];
        let globals = self.globals.iter().flat_map(|&(n, f)| [n, f]);
        let words = header
            .iter()
            .chain(&self.data)
            .chain(&self.consts)
            .copied()
            .chain(globals);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }

        let crc = image_checksum(&bytes);
        bytes[hdr::CHECKSUM * 4..hdr::CHECKSUM * 4 + 4].copy_from_slice(&crc.to_le_bytes());
        Ok(bytes)
    }
}

/// Recomputes and stores the checksum of an image buffer (for tools and
/// tests that patch images).
pub fn reseal(bytes: &mut [u8]) {
    if bytes.len() >= HEADER_BYTES {
        let crc = image_checksum(bytes);
        bytes[hdr::CHECKSUM * 4..hdr::CHECKSUM * 4 + 4].copy_from_slice(&crc.to_le_bytes());
    }
}

/// CRC-32 (IEEE 802.3, reflected, as in zlib), with a 16-entry table.
pub fn crc32(data: &[u8]) -> u32 {
    const T: [u32; 16] = [
        0x0000_0000,
        0x1DB7_1064,
        0x3B6E_20C8,
        0x26D9_30AC,
        0x76DC_4190,
        0x6B6B_51F4,
        0x4DB2_6158,
        0x5005_713C,
        0xEDB8_8320,
        0xF00F_9344,
        0xD6D6_A3E8,
        0xCB61_B38C,
        0x9B64_C2B0,
        0x86D3_D2D4,
        0xA00A_E278,
        0xBDBD_F21C,
    ];
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        crc = (crc >> 4) ^ T[(crc & 15) as usize];
        crc = (crc >> 4) ^ T[(crc & 15) as usize];
    }
    !crc
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    const T: [u32; 16] = [
        0x0000_0000,
        0x1DB7_1064,
        0x3B6E_20C8,
        0x26D9_30AC,
        0x76DC_4190,
        0x6B6B_51F4,
        0x4DB2_6158,
        0x5005_713C,
        0xEDB8_8320,
        0xF00F_9344,
        0xD6D6_A3E8,
        0xCB61_B38C,
        0x9B64_C2B0,
        0x86D3_D2D4,
        0xA00A_E278,
        0xBDBD_F21C,
    ];
    for &b in data {
        crc ^= b as u32;
        crc = (crc >> 4) ^ T[(crc & 15) as usize];
        crc = (crc >> 4) ^ T[(crc & 15) as usize];
    }
    crc
}

/// The image checksum: CRC-32 of every byte of the image, with the
/// checksum word itself read as zero (so the header is covered too).
pub fn image_checksum(bytes: &[u8]) -> u32 {
    let at = hdr::CHECKSUM * 4;
    let mut crc = crc32_update(!0, &bytes[..at]);
    crc = crc32_update(crc, &[0; 4]);
    !crc32_update(crc, &bytes[at + 4..])
}
