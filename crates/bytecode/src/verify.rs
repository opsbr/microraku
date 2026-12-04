//! The load-time verifier.
//!
//! Every image passes [`verify`] (through [`crate::Image::from_bytes`])
//! before it runs, whether it comes from flash, USB or a file. After it
//! succeeds the interpreter may assume:
//!
//! * the header, sections and data objects are in bounds and well formed;
//!   strings are valid UTF-8 with a correct codepoint count;
//! * every constant is a small Int, a known immediate, or a reference to the
//!   start of a data object; image references carry the C bit exactly for
//!   containers and I only with C (never in a constant word, ADR 0016 D3);
//! * containers (`LIST`, `MAP`, `PAIR`, format 1.3, only in images that
//!   declare minor ≥ 3) hold valid element words, references from a
//!   container to a container point to a higher offset (so every image
//!   value is a finite acyclic graph), `EMPTY` appears only in `ARRAY`
//!   lists, and a `MAP`'s keys are strings whose index is a strictly
//!   increasing permutation;
//! * in every code object: each opcode is known; register operands are
//!   below `nregs` (including the register ranges of calls and list
//!   builders); constant, global, upvalue, state and cache indices are in
//!   range and constants have the kind the instruction needs; jump targets,
//!   exception handlers and table ranges fall on instruction boundaries;
//!   execution cannot run off the end (the last instruction is `RET`,
//!   `THROW` or `JMP`); `CLOSURE` only captures registers/upvalues the
//!   enclosing code has; `ARG*` instructions only appear in code that
//!   receives an argument object.
//!
//! The verifier never panics on any input. It allocates only bitmaps, and
//! fallibly, so a board whose Rust heap is too small for an image gets
//! [`VerifyError::NoMemory`] instead of an allocation-failure abort:
//!
//! * one bit per data word (where objects start): `data_len / 32` bytes;
//! * one bit per inline-cache slot: at most 8 KiB;
//! * one bit per instruction word of the largest code object, reused for
//!   every code object: at most 8 KiB.
//!
//! [`scratch_bytes`] computes the total.

use alloc::string::String;
use alloc::vec::Vec;

use crate::image::{
    code, global, hdr, image_ref_offset, imm, is_image_ref, kind, list, map, word_at, CodeView,
    ImageView, HEADER_BYTES, HEADER_WORDS, KNOWN_FLAGS, MAGIC, MINOR_CONTAINERS, REF_C, REF_I,
    SMALL_INT_MAX, SMALL_INT_MIN, VERSION_MAJOR, VERSION_MINOR,
};
use crate::op::{self, Format, Op, UPVAL_FROM_PARENT};

/// Why an image was rejected. `at` fields are byte offsets in the image (for
/// code problems: of the code object) and `pc` an instruction index.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum VerifyError {
    /// Shorter than a header, or not a multiple of 4 bytes.
    Truncated,
    /// Wrong magic number (not an image).
    BadMagic,
    /// Format version mismatch.
    Version {
        /// Version found in the image (`major << 16 | minor`).
        found: u32,
        /// Version this VM implements.
        expected: u32,
    },
    /// Length field disagrees with the buffer.
    Length,
    /// Checksum mismatch (corrupt image).
    Checksum,
    /// Unknown image flag bits.
    Flags,
    /// Section table out of bounds or misaligned.
    Sections,
    /// Malformed data object.
    Object {
        /// Offset of the object.
        at: u32,
    },
    /// Malformed constant.
    Constant {
        /// Constant index.
        index: u32,
    },
    /// Malformed globals-table entry.
    Global {
        /// Entry index.
        index: u32,
    },
    /// Malformed main/source reference.
    Main,
    /// A code object's header or tables are inconsistent.
    CodeShape {
        /// Offset of the code object.
        at: u32,
    },
    /// The board ran out of RAM verifying the image: it is too large for
    /// this board (see [`scratch_bytes`]).
    NoMemory,
    /// An instruction is invalid.
    Insn {
        /// Offset of the code object.
        at: u32,
        /// Instruction index.
        pc: u32,
        /// What is wrong.
        what: &'static str,
    },
}

impl VerifyError {
    /// A one-line description, without `core::fmt`.
    pub fn render(&self) -> String {
        let mut s = String::new();
        match self {
            VerifyError::Truncated => s.push_str("image truncated"),
            VerifyError::BadMagic => s.push_str("not a microraku bytecode image (bad magic)"),
            VerifyError::Version { found, expected } => {
                s.push_str("bytecode format version ");
                push_version(&mut s, *found);
                s.push_str(" is not supported by this VM (expects ");
                push_version(&mut s, *expected);
                s.push_str("); recompile the program with a matching compiler");
            }
            VerifyError::Length => s.push_str("image length field does not match its size"),
            VerifyError::Checksum => s.push_str("image checksum mismatch (corrupt image)"),
            VerifyError::Flags => s.push_str("image uses unknown flags"),
            VerifyError::Sections => s.push_str("image section table is invalid"),
            VerifyError::Object { at } => {
                s.push_str("malformed data object at offset ");
                push_u32(&mut s, *at);
            }
            VerifyError::Constant { index } => {
                s.push_str("malformed constant #");
                push_u32(&mut s, *index);
            }
            VerifyError::Global { index } => {
                s.push_str("malformed globals entry #");
                push_u32(&mut s, *index);
            }
            VerifyError::Main => s.push_str("invalid main or source reference"),
            VerifyError::NoMemory => s.push_str(NO_MEMORY),
            VerifyError::CodeShape { at } => {
                s.push_str("malformed code object at offset ");
                push_u32(&mut s, *at);
            }
            VerifyError::Insn { at, pc, what } => {
                s.push_str("invalid instruction in code object at offset ");
                push_u32(&mut s, *at);
                s.push_str(", pc ");
                push_u32(&mut s, *pc);
                s.push_str(": ");
                s.push_str(what);
            }
        }
        s
    }
}

/// The version word this VM implements.
pub const fn current_version() -> u32 {
    (VERSION_MAJOR as u32) << 16 | VERSION_MINOR as u32
}

fn push_version(s: &mut String, v: u32) {
    push_u32(s, v >> 16);
    s.push('.');
    push_u32(s, v & 0xFFFF);
}

/// Appends the decimal form of `n`.
pub fn push_u32(s: &mut String, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        s.push(b as char);
    }
}

/// The message for [`VerifyError::NoMemory`] (also used by loaders that
/// run out of RAM linking an image).
pub const NO_MEMORY: &str =
    "not enough RAM to load the image: the program is too large for this board";

/// A fixed-size bit set, allocated fallibly.
struct Bits(Vec<u32>);

impl Bits {
    fn new(nbits: usize) -> Result<Bits, VerifyError> {
        let mut b = Bits(Vec::new());
        b.reset(nbits)?;
        Ok(b)
    }

    /// Clears the set and sizes it for `nbits` bits; never aborts on an
    /// allocation failure.
    fn reset(&mut self, nbits: usize) -> Result<(), VerifyError> {
        let words = nbits.div_ceil(32);
        self.0.clear();
        self.0
            .try_reserve_exact(words)
            .map_err(|_| VerifyError::NoMemory)?;
        self.0.resize(words, 0);
        Ok(())
    }

    #[inline]
    fn get(&self, i: usize) -> bool {
        self.0.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0)
    }

    #[inline]
    fn set(&mut self, i: usize) {
        if let Some(w) = self.0.get_mut(i / 32) {
            *w |= 1 << (i % 32);
        }
    }
}

/// Bytes of Rust heap [`verify`] needs at most for an image with
/// `data_len` bytes of data objects, `ncache` inline-cache slots and
/// `max_code_words` instruction words in its largest code object.
pub const fn scratch_bytes(data_len: usize, ncache: usize, max_code_words: usize) -> usize {
    ((data_len / 4).div_ceil(32) + ncache.div_ceil(32) + (max_code_words + 1).div_ceil(32)) * 4
}

struct Ctx<'a> {
    bytes: &'a [u8],
    /// Data words where an object starts (bit `(offset - data_off) / 4`).
    starts: Bits,
    data_off: usize,
    data_len: usize,
    nconst: usize,
    nglobals: usize,
    ncache: usize,
    const_off: usize,
}

impl Ctx<'_> {
    /// The kind of the object an image reference points at, if `word` is a
    /// valid reference: to the start of a data object, with C set exactly
    /// for a container (`LIST`, `MAP`, `PAIR`) and I only together with C
    /// (I=1, C=0 is reserved, ADR 0016 D3).
    fn kind_of_ref(&self, word: u32) -> Option<u8> {
        if !is_image_ref(word) || word >> 29 != 0 {
            return None;
        }
        let off = image_ref_offset(word);
        if off < self.data_off || off - self.data_off >= self.data_len {
            return None;
        }
        if !self.starts.get((off - self.data_off) / 4) {
            return None;
        }
        let k = word_at(self.bytes, off) as u8;
        if (word & REF_C != 0) != kind::is_container(k) || word & (REF_C | REF_I) == REF_I {
            return None;
        }
        Some(k)
    }

    /// True if `w` is a valid element word of the container at `owner`
    /// (list elements, map values, pair keys and values): a small Int,
    /// `NIL`, `TRUE`, `FALSE`, `EMPTY` when `holes` (an `ARRAY` list), a
    /// reference to a string, number or Int, or a container reference (I
    /// allowed) to an object after `owner`.
    fn element_ok(&self, w: u32, owner: usize, holes: bool) -> bool {
        if w & 1 == 1 {
            return true;
        }
        if w & 7 == 0b110 {
            return matches!(w, imm::NIL | imm::FALSE | imm::TRUE);
        }
        if w == imm::EMPTY {
            return holes;
        }
        match self.kind_of_ref(w) {
            Some(kind::STR | kind::NUM | kind::INT) => true,
            Some(k) if kind::is_container(k) => image_ref_offset(w) > owner,
            _ => false,
        }
    }

    /// The element words of the container at `off` (shape already checked
    /// by `check_object`), and a `MAP`'s keys and index.
    fn check_container(&self, off: usize) -> Result<(), VerifyError> {
        let bad = Err(VerifyError::Object { at: off as u32 });
        let view = ImageView::unchecked(self.bytes);
        match view.kind_at(off) {
            kind::LIST => {
                let holes = view.list_flags(off) & list::ARRAY != 0;
                for i in 0..view.list_len(off) {
                    if !self.element_ok(view.list_elem(off, i), off, holes) {
                        return bad;
                    }
                }
            }
            kind::PAIR => {
                let (k, v) = view.pair_at(off);
                if !self.element_ok(k, off, false) || !self.element_ok(v, off, false) {
                    return bad;
                }
            }
            _ => {
                let n = view.map_len(off);
                for i in 0..n {
                    let (k, v) = view.map_entry(off, i);
                    if self.kind_of_ref(k) != Some(kind::STR) || !self.element_ok(v, off, false) {
                        return bad;
                    }
                }
                // Index entries below n naming strictly increasing keys:
                // distinct, so a permutation, and the keys are distinct.
                let mut prev: Option<&[u8]> = None;
                for j in 0..n {
                    let e = view.map_index(off, j);
                    if e >= n {
                        return bad;
                    }
                    let key = view
                        .str_at(image_ref_offset(view.map_entry(off, e).0))
                        .bytes;
                    if prev.is_some_and(|p| p >= key) {
                        return bad;
                    }
                    prev = Some(key);
                }
            }
        }
        Ok(())
    }

    fn const_kind(&self, i: usize) -> Option<u8> {
        if i >= self.nconst {
            return None;
        }
        self.kind_of_ref(word_at(self.bytes, self.const_off + i * 4))
    }
}

/// Verifies an image; see the module documentation for what is checked.
pub fn verify(bytes: &[u8]) -> Result<(), VerifyError> {
    if bytes.len() < HEADER_BYTES || bytes.len() % 4 != 0 {
        return Err(VerifyError::Truncated);
    }
    let h = |i: usize| word_at(bytes, i * 4);
    if h(hdr::MAGIC) != MAGIC {
        return Err(VerifyError::BadMagic);
    }
    let version = h(hdr::VERSION);
    if (version >> 16) as u16 != VERSION_MAJOR || (version & 0xFFFF) as u16 > VERSION_MINOR {
        return Err(VerifyError::Version {
            found: version,
            expected: current_version(),
        });
    }
    if h(hdr::LENGTH) as usize != bytes.len() {
        return Err(VerifyError::Length);
    }
    if crate::image::image_checksum(bytes) != h(hdr::CHECKSUM) {
        return Err(VerifyError::Checksum);
    }
    if h(hdr::FLAGS) & !KNOWN_FLAGS != 0 {
        return Err(VerifyError::Flags);
    }
    if h(hdr::HEADER_WORDS) as usize != HEADER_WORDS || h(hdr::RESERVED) != 0 {
        return Err(VerifyError::Sections);
    }
    // Sections are contiguous: header, data, constants, globals.
    let data_off = h(hdr::DATA_OFF) as usize;
    let data_len = h(hdr::DATA_LEN) as usize;
    let const_off = h(hdr::CONST_OFF) as usize;
    let nconst = h(hdr::CONST_COUNT) as usize;
    let globals_off = h(hdr::GLOBALS_OFF) as usize;
    let nglobals = h(hdr::GLOBALS_COUNT) as usize;
    let ncache = h(hdr::NCACHE) as usize;
    if data_off != HEADER_BYTES
        || data_len % 4 != 0
        || data_off.checked_add(data_len) != Some(const_off)
        || nconst > 0x10000
        || nglobals > 0x10000
        || ncache > 0x10000
        || const_off.checked_add(nconst * 4) != Some(globals_off)
        || globals_off.checked_add(nglobals * 8) != Some(bytes.len())
    {
        return Err(VerifyError::Sections);
    }

    // Walk the data area.
    let mut starts = Bits::new(data_len / 4)?;
    let mut max_code = 0;
    let mut off = data_off;
    let end = data_off + data_len;
    while off < end {
        let w = word_at(bytes, off);
        let size = (w >> 8) as usize;
        let k = w as u8;
        if size == 0 || size > (end - off) / 4 {
            return Err(VerifyError::Object { at: off as u32 });
        }
        check_object(bytes, off, k, size)?;
        if k == kind::CODE {
            let ncode = (word_at(bytes, off + code::COUNTS * 4) & 0xFFFF) as usize;
            max_code = max_code.max(ncode);
        }
        // Containers are format 1.3: an image that labels itself older
        // (a builder bug) fails here, not as "unknown kind" on old firmware.
        if kind::is_container(k) && ((version & 0xFFFF) as u16) < MINOR_CONTAINERS {
            return Err(VerifyError::Object { at: off as u32 });
        }
        starts.set((off - data_off) / 4);
        off += size * 4;
    }
    let cx = Ctx {
        bytes,
        starts,
        data_off,
        data_len,
        nconst,
        nglobals,
        ncache,
        const_off,
    };

    // Constants: a container reference has C set and I clear.
    for i in 0..nconst {
        let w = word_at(bytes, const_off + i * 4);
        let ok = if w & 1 == 1 {
            true
        } else if w & 7 == 0b110 {
            matches!(w, imm::NIL | imm::FALSE | imm::TRUE | imm::EMPTY_SLIP)
        } else {
            w & REF_I == 0 && cx.kind_of_ref(w).is_some()
        };
        if !ok {
            return Err(VerifyError::Constant { index: i as u32 });
        }
    }
    // Container elements and map indexes (every object start is known).
    let mut off = data_off;
    while off < end {
        let w = word_at(bytes, off);
        if kind::is_container(w as u8) {
            cx.check_container(off)?;
        }
        off += (w >> 8) as usize * 4;
    }
    // Globals.
    for i in 0..nglobals {
        let name = word_at(bytes, globals_off + i * 8);
        let flags = word_at(bytes, globals_off + i * 8 + 4);
        if cx.kind_of_ref(name) != Some(kind::STR) || flags & !global::KNOWN != 0 {
            return Err(VerifyError::Global { index: i as u32 });
        }
    }
    // Main and source.
    let main = h(hdr::MAIN);
    if main != 0 {
        if cx.kind_of_ref(main) != Some(kind::CODE) {
            return Err(VerifyError::Main);
        }
        let m = ImageView::unchecked(bytes).code_at(image_ref_offset(main));
        // The main body runs without a closure object.
        if m.nupvals() != 0 || m.nstates() != 0 {
            return Err(VerifyError::Main);
        }
    }
    let src = h(hdr::SOURCE);
    if src != 0 && cx.kind_of_ref(src) != Some(kind::STR) {
        return Err(VerifyError::Main);
    }
    // Code objects.
    let view = ImageView::unchecked(bytes);
    // Inline-cache slots in use (a bit set): each slot belongs to exactly
    // one call or attribute site, so the VM never reads a method cached by
    // a CALLM as the attribute slot of a GETATTR (or vice versa).
    let mut caches = Bits::new(ncache)?;
    // Instruction boundaries, reused for every code object.
    let mut boundary = Bits::new(max_code + 1)?;
    let mut off = data_off;
    while off < end {
        let w = word_at(bytes, off);
        if w as u8 == kind::CODE {
            let c = view.code_at(off);
            boundary.reset(c.ncode() + 1)?;
            verify_code(&cx, c, &mut caches, &mut boundary)?;
        }
        off += (w >> 8) as usize * 4;
    }
    Ok(())
}

fn check_object(bytes: &[u8], off: usize, k: u8, size: usize) -> Result<(), VerifyError> {
    let bad = Err(VerifyError::Object { at: off as u32 });
    match k {
        kind::STR => {
            if size < 3 {
                return bad;
            }
            let len = word_at(bytes, off + 4) as usize;
            let chars = word_at(bytes, off + 8) as usize;
            if len.div_ceil(4) != size - 3 {
                return bad;
            }
            let s = match core::str::from_utf8(&bytes[off + 12..off + 12 + len]) {
                Ok(s) => s,
                Err(_) => return bad,
            };
            if s.chars().count() != chars {
                return bad;
            }
            Ok(())
        }
        kind::NUM => {
            if size != 3 {
                return bad;
            }
            Ok(())
        }
        kind::INT => {
            // Canonical form (ADR 0011): an Int that fits a small Int must
            // be one, so `===` can compare boxed payloads and small words
            // separately.
            if size != 3 {
                return bad;
            }
            let v = (word_at(bytes, off + 8) as u64) << 32 | word_at(bytes, off + 4) as u64;
            if (SMALL_INT_MIN..=SMALL_INT_MAX).contains(&(v as i64)) {
                return bad;
            }
            Ok(())
        }
        kind::CODE => {
            if size < code::CODE {
                return Err(VerifyError::CodeShape { at: off as u32 });
            }
            let w = |i: usize| word_at(bytes, off + i * 4);
            let ncode = (w(code::COUNTS) & 0xFFFF) as usize;
            let nexc = (w(code::COUNTS) >> 16) as usize;
            let nup = (w(code::CLOSURE) & 0xFFFF) as usize;
            let nlines = (w(code::LINES) & 0xFFFF) as usize;
            let want = code::CODE + ncode + nup.div_ceil(2) + nexc * 2 + nlines;
            if want != size || w(code::LINES) >> 16 != 0 {
                return Err(VerifyError::CodeShape { at: off as u32 });
            }
            Ok(())
        }
        // Format 1.3 containers (ADR 0016 D2): shape and flags here, the
        // element words once every object start is known.
        kind::LIST => {
            let flags = word_at(bytes, off + 4);
            if size < 2 || flags & !list::KNOWN != 0 || flags == list::SEQ | list::ARRAY {
                return bad;
            }
            Ok(())
        }
        kind::MAP => {
            if size < 2 {
                return bad;
            }
            let w1 = word_at(bytes, off + 4);
            let n = (w1 & 0x00FF_FFFF) as usize;
            if w1 >> 24 & !map::KNOWN != 0 || n > map::MAX_ENTRIES || map::size_words(n) != size {
                return bad;
            }
            // The pad half-word after an odd number of index entries.
            if n % 2 == 1 && word_at(bytes, off + (size - 1) * 4) >> 16 != 0 {
                return bad;
            }
            Ok(())
        }
        kind::PAIR => {
            if size != 3 {
                return bad;
            }
            Ok(())
        }
        _ => bad,
    }
}

/// Verifies one code object; `boundary` is clear and sized for it.
fn verify_code(
    cx: &Ctx<'_>,
    c: CodeView<'_>,
    caches: &mut Bits,
    boundary: &mut Bits,
) -> Result<(), VerifyError> {
    let at = c.offset as u32;
    let shape = Err(VerifyError::CodeShape { at });
    let nregs = c.nregs();
    let ncode = c.ncode();
    let flags = c.flags();
    let simple = flags & code::F_SIMPLE != 0;
    if flags & !code::F_KNOWN != 0 || ncode == 0 || nregs == 0 {
        return shape;
    }
    if simple && c.nreq() + c.nopt() > nregs {
        return shape;
    }
    let name = word_at(cx.bytes, c.offset + code::NAME * 4);
    if name != 0 && cx.kind_of_ref(name) != Some(kind::STR) {
        return shape;
    }
    let nup = c.nupvals();
    let nstates = c.nstates();

    // Pass 1: instruction boundaries.
    let mut pc = 0;
    let mut last = Op::Nop;
    while pc < ncode {
        boundary.set(pc);
        let w = c.insn(pc);
        let op = match Op::from_u8(op::op_byte(w)) {
            Some(op) => op,
            None => return insn(at, pc, "unknown opcode"),
        };
        let len = op.format().len();
        if pc + len > ncode {
            return insn(at, pc, "extension word past the end of the code");
        }
        last = op;
        pc += len;
    }
    boundary.set(ncode);
    if !matches!(last, Op::Ret | Op::Throw | Op::Jmp) {
        return insn(at, ncode - 1, "code does not end in RET, THROW or JMP");
    }

    // Pass 2: operands.
    let reg = |r: usize| r < nregs;
    let mut pc = 0;
    while pc < ncode {
        let w = c.insn(pc);
        let op = match Op::from_u8(op::op_byte(w)) {
            Some(op) => op,
            None => return insn(at, pc, "unknown opcode"),
        };
        let fmt = op.format();
        let next = pc + fmt.len();
        let (a, b, cc) = (op::a(w), op::b(w), op::c(w));
        let jump_ok = |off: i32| {
            let t = next as i64 + off as i64;
            t >= 0 && (t as usize) < ncode && boundary.get(t as usize)
        };
        let ok: Result<(), &'static str> = match fmt {
            Format::None => Ok(()),
            Format::R => chk(reg(a), "register out of range"),
            Format::RR => chk(reg(a) && reg(b), "register out of range"),
            Format::RRR => chk(reg(a) && reg(b) && reg(cc), "register out of range"),
            Format::RI => {
                if !reg(a) {
                    Err("register out of range")
                } else if op == Op::LoadBool {
                    chk(b <= 1, "bad boolean immediate")
                } else {
                    Ok(())
                }
            }
            Format::RU => chk(reg(a) && b < nup, "upvalue index out of range"),
            Format::RS => chk(reg(a) && b < nstates, "state index out of range"),
            Format::RK => {
                if !(reg(a) && op::bx(w) < cx.nconst) {
                    Err("constant index out of range")
                } else if cx.const_kind(op::bx(w)) == Some(kind::CODE) {
                    // A code object used directly as a value has no closure
                    // object, so it must not need one.
                    chk(
                        code_is_static(cx, op::bx(w)),
                        "code with upvalues loaded without CLOSURE",
                    )
                } else {
                    Ok(())
                }
            }
            Format::RKCode => {
                if !reg(a) {
                    Err("register out of range")
                } else if cx.const_kind(op::bx(w)) != Some(kind::CODE) {
                    Err("constant is not a code object")
                } else {
                    check_closure(cx, c, op::bx(w))
                }
            }
            Format::RKStr => chk(
                reg(a) && cx.const_kind(op::bx(w)) == Some(kind::STR),
                "constant is not a string",
            ),
            Format::RG => chk(
                reg(a) && op::bx(w) < cx.nglobals,
                "global index out of range",
            ),
            Format::RsI => chk(reg(a), "register out of range"),
            Format::RJ => {
                if !reg(a) {
                    Err("register out of range")
                } else {
                    chk(jump_ok(op::sbx(w)), "jump target out of range")
                }
            }
            Format::J => chk(jump_ok(op::sax_of(w)), "jump target out of range"),
            Format::RRange => chk(reg(a) && b + cc <= nregs, "register range out of range"),
            Format::Call => chk(a + b + 2 * cc < nregs, "call registers out of range"),
            Format::CallExt => {
                let e = c.insn(pc + 1);
                if a + b + 2 * cc >= nregs {
                    Err("call registers out of range")
                } else {
                    check_ext(cx, e).and_then(|_| claim_cache(caches, e))
                }
            }
            Format::RRExt => {
                if !(reg(a) && reg(b)) {
                    Err("register out of range")
                } else {
                    let e = c.insn(pc + 1);
                    check_ext(cx, e).and_then(|_| claim_cache(caches, e))
                }
            }
            Format::RRPair => chk(reg(a) && b + 1 < nregs, "register out of range"),
            Format::RRPairExt => {
                if !(reg(a) && b + 1 < nregs) {
                    Err("register out of range")
                } else {
                    let e = c.insn(pc + 1);
                    check_ext(cx, e).and_then(|_| claim_cache(caches, e))
                }
            }
            Format::RRRExtI => {
                let e = c.insn(pc + 1);
                if !(reg(a) && reg(b) && reg(cc)) {
                    Err("register out of range")
                } else {
                    chk(e <= 3, "bad extension immediate")
                }
            }
            Format::III => chk(a <= b && cc <= 1, "bad argument-count check"),
            Format::RRs8 => chk(reg(a) && reg(b), "register out of range"),
            Format::RRName => {
                let e = c.insn(pc + 1);
                if !(reg(a) && reg(b)) {
                    Err("register out of range")
                } else if cx.const_kind(op::ext_k(e)) != Some(kind::STR) || op::ext_c(e) != 0 {
                    Err("bad name extension word")
                } else {
                    Ok(())
                }
            }
            Format::RIName => {
                let e = c.insn(pc + 1);
                if !reg(a) {
                    Err("register out of range")
                } else if b == 0 || b > op::native::MAX as usize {
                    Err("bad native type code")
                } else if cx.const_kind(op::ext_k(e)) != Some(kind::STR) || op::ext_c(e) != 0 {
                    Err("bad name extension word")
                } else {
                    Ok(())
                }
            }
            Format::Mmio => {
                // Structure only: which addresses may be accessed is the
                // board HAL's decision (allow-list or simulated map), so a
                // hand-crafted image can reach nothing the HAL refuses.
                let e = c.insn(pc + 1);
                if !(reg(a) && reg(b)) {
                    Err("register out of range")
                } else if cc & !(op::MMIO_SIGNED as usize) != 0 {
                    Err("bad MMIO flags")
                } else if cx.const_kind(op::ext_k(e)) != Some(kind::STR) {
                    Err("bad name extension word")
                } else if op::ext_c(e) % 4 != 0 {
                    Err("misaligned MMIO register offset")
                } else {
                    Ok(())
                }
            }
        };
        if let Err(what) = ok {
            return insn(at, pc, what);
        }
        if matches!(
            op,
            Op::ArgPos
                | Op::ArgNamed
                | Op::ArgSlurpy
                | Op::ArgRest
                | Op::ArgSlurpyHash
                | Op::ArgCheck
        ) && simple
        {
            return insn(at, pc, "argument binding in code with simple arguments");
        }
        pc = next;
    }

    // Exception table.
    for i in 0..c.nexc() {
        let e = c.exc(i);
        let (s, en, hd) = (e.start as usize, e.end as usize, e.handler as usize);
        if s > en
            || en > ncode
            || hd >= ncode
            || !boundary.get(s)
            || !boundary.get(en)
            || !boundary.get(hd)
            || (e.reg as usize) >= nregs
        {
            return shape;
        }
    }
    // Line table.
    let mut prev = 0;
    for i in 0..c.nlines() {
        let (p, _) = c.line_entry(i);
        if p < prev || p > ncode {
            return shape;
        }
        prev = p;
    }
    Ok(())
}

fn chk(ok: bool, what: &'static str) -> Result<(), &'static str> {
    if ok {
        Ok(())
    } else {
        Err(what)
    }
}

fn insn<T>(at: u32, pc: usize, what: &'static str) -> Result<T, VerifyError> {
    Err(VerifyError::Insn {
        at,
        pc: pc as u32,
        what,
    })
}

fn check_ext(cx: &Ctx<'_>, e: u32) -> Result<(), &'static str> {
    if cx.const_kind(op::ext_k(e)) != Some(kind::STR) {
        Err("name constant is not a string")
    } else if op::ext_c(e) >= cx.ncache {
        Err("inline-cache slot out of range")
    } else {
        Ok(())
    }
}

/// Marks the inline-cache slot of extension word `e` as used; a slot used
/// by a second site is rejected.
fn claim_cache(caches: &mut Bits, e: u32) -> Result<(), &'static str> {
    let i = op::ext_c(e);
    if caches.get(i) {
        return Err("inline-cache slot shared by two sites");
    }
    caches.set(i);
    Ok(())
}

/// True when the code object at constant `k` needs no closure object (no
/// upvalues and no state slots).
fn code_is_static(cx: &Ctx<'_>, k: usize) -> bool {
    let w = word_at(cx.bytes, cx.const_off + k * 4);
    let c = ImageView::unchecked(cx.bytes).code_at(image_ref_offset(w));
    c.nupvals() == 0 && c.nstates() == 0
}

/// A `CLOSURE` in `parent` creating the code at constant `k`: its upvalue
/// descriptors must name registers or upvalues `parent` has.
fn check_closure(cx: &Ctx<'_>, parent: CodeView<'_>, k: usize) -> Result<(), &'static str> {
    let w = word_at(cx.bytes, cx.const_off + k * 4);
    let child = ImageView::unchecked(cx.bytes).code_at(image_ref_offset(w));
    for i in 0..child.nupvals() {
        let d = child.upval(i);
        let idx = (d & !UPVAL_FROM_PARENT) as usize;
        let ok = if d & UPVAL_FROM_PARENT != 0 {
            idx < parent.nupvals()
        } else {
            idx < parent.nregs()
        };
        if !ok {
            return Err("closure captures a register or upvalue out of range");
        }
    }
    Ok(())
}
