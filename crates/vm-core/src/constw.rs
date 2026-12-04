//! The compile-time value writer (ADR 0016 D7): [`Vm::write_const`] writes a
//! container value (a List, Seq, Array, Hash, Map or Pair, heap or image)
//! that compile-time code returned straight into the image being compiled,
//! as `LIST`, `MAP` and `PAIR` data objects (format 1.3, ADR 0016 D2). Both
//! evaluators (the host's and the board's REPL) use it.
//!
//! Two passes over the value, without Rust recursion (an explicit stack of
//! at most [`MAX_DEPTH`] frames):
//!
//! 1. **Measure**: decides storable or not, visits every container once
//!    (a container reached twice is one object, and its subtree is not
//!    walked again: a value that shares containers costs what it holds,
//!    not the number of paths through it), adds up an upper bound of the
//!    bytes the new objects and the builder's bookkeeping take, and
//!    records the containers in an order where each child comes before
//!    its parents. Its only allocations are that list and the sorted set
//!    of visited containers (fallible, within the budget).
//! 2. **Write**: the builder reserves the bytes at once (fallibly), then
//!    begins the containers in that order (every container reference
//!    points to a lower offset, ADR 0016 D2 as amended) and fills the
//!    slots. Containers of the evaluation image that were copied from the
//!    image being compiled (the mirror, ADR 0016 D6) are written as the
//!    words they came from, which are earlier, so lower, too.
//!
//! The writer reads the VM and never allocates in the GC heap, so the value
//! needs no rooting while it runs.

use alloc::vec::Vec;

use bytecode::image::{self as bi, BuildError, ImageBuilder, REF_I};

use crate::object::{kind, HF_MAP, LF_ARRAY, LF_SEQ};
use crate::value::I_BIT;
use crate::{Value, Vm};

/// The flags of image `LIST`s and `MAP`s ([`Vm::image_raw_flags`]), for
/// the natives that copy them (`&__const-copy`).
pub use bytecode::image::{list as image_list, map as image_map};

/// Containers nest at most this deep ("constant nested too deeply").
pub const MAX_DEPTH: usize = 16;

/// The bound on the measured bytes when there is no budget: an image's own
/// limit.
const NO_BUDGET_CAP: usize = bi::MAX_IMAGE_BYTES;

/// Rust-heap bytes of the builder's bookkeeping per entry of its string,
/// number and Int dedup lists (a `(String, u32)` or `(u64, u32)` on a 32-bit
/// target; an upper bound on 64-bit hosts' `(i64, u32)` too is not needed:
/// the budget only binds on boards).
const DEDUP_ENTRY: usize = 16;

/// Transient bytes the writer keeps per container (its entry in the
/// visited set, its place in the write order, its word in the image).
const PER_CONTAINER: usize = 16;

/// A container written by [`Vm::write_const`].
#[derive(Clone, Copy)]
pub struct ConstWord {
    /// Its constant-table word (C set, I clear).
    pub word: u32,
    /// It is, or holds, an Array or a Hash (`ARRAY`/`HASH` flags): the
    /// program copies it into the heap once (ADR 0016 D5).
    pub mutable: bool,
}

/// Why [`Vm::write_const`] wrote nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConstError {
    /// Containers nest more than [`MAX_DEPTH`] deep (or refer to
    /// themselves).
    TooDeep,
    /// The value needs more than the budget: at least this many bytes.
    TooLarge(usize),
    /// The builder refused (out of memory, a format limit).
    Build(BuildError),
    /// The value cannot be stored (ADR 0016 D1): this part of it is not a
    /// scalar or a container (an object, a type object, a Range, code), is
    /// a lazy list, a hole outside an Array, a key that is not a Str, or
    /// an item at the top (`constant x = $(1, 2)`). The code runs once more
    /// at run time.
    Unstorable(Value),
}

impl From<BuildError> for ConstError {
    fn from(e: BuildError) -> Self {
        ConstError::Build(e)
    }
}

/// Containers of the evaluation image that stand for containers of the
/// image being compiled (ADR 0016 D6's mirror): `map` pairs a local offset
/// in loaded image `image` with the word in the builder, sorted by offset.
#[derive(Clone, Copy)]
pub struct Mirror<'a> {
    /// The evaluation image's index (what `Vm::load_image` returned).
    pub image: usize,
    /// `(offset in the evaluation image, word in the builder)`, sorted.
    pub map: &'a [(u32, u32)],
}

/// What a value is, for the writer.
#[derive(Clone, Copy)]
enum Node {
    /// A small Int, Nil, True, False or a hole: its word as it is.
    Word(u32),
    /// A Str, Num or 64-bit Int: copied into the builder.
    Str(usize),
    Num,
    Int,
    /// A container to write.
    Cont(Cont),
    /// A mirrored container: this word in the builder.
    Mirror(u32),
    /// Not storable.
    No,
}

/// A container: its value (I clear), image kind, image flags and slots.
#[derive(Clone, Copy)]
struct Cont {
    v: Value,
    kind: u8,
    flags: u32,
    /// Slots: list elements, `2 * entries` for a map, 2 for a pair.
    slots: usize,
}

impl Cont {
    /// Bytes of its image object.
    fn bytes(&self) -> usize {
        match self.kind {
            bi::kind::LIST => 8 + 4 * self.slots,
            bi::kind::MAP => 4 * bi::map::size_words(self.slots / 2),
            _ => 12,
        }
    }

    fn mutable(&self) -> bool {
        match self.kind {
            bi::kind::LIST => self.flags & bi::list::ARRAY != 0,
            bi::kind::MAP => self.flags & bi::map::HASH != 0,
            _ => false,
        }
    }
}

/// A container being walked: the next slot to visit, for a map the next
/// raw entry slot of its heap Hash (deleted slots are skipped), and the
/// greatest height of its container children so far.
#[derive(Clone, Copy)]
struct Frame {
    c: Cont,
    slot: usize,
    raw: usize,
    h: u8,
}

/// The walk's explicit stack.
struct Stack {
    frames: [Option<Frame>; MAX_DEPTH],
    len: usize,
}

impl Stack {
    fn new() -> Self {
        Stack {
            frames: [None; MAX_DEPTH],
            len: 0,
        }
    }

    fn push(&mut self, c: Cont) -> Result<(), ConstError> {
        if self.len == MAX_DEPTH {
            return Err(ConstError::TooDeep);
        }
        self.frames[self.len] = Some(Frame {
            c,
            slot: 0,
            raw: 0,
            h: 0,
        });
        self.len += 1;
        Ok(())
    }

    fn top(&mut self) -> Option<&mut Frame> {
        self.len
            .checked_sub(1)
            .and_then(|i| self.frames[i].as_mut())
    }

    fn pop(&mut self) {
        self.len -= 1;
    }
}

/// Upper bound of a value's cost, from the measure pass, and the distinct
/// containers it reaches.
#[derive(Default)]
struct Measure {
    bytes: usize,
    words: usize,
    strs: usize,
    nums: usize,
    ints: usize,
    maps: usize,
    mutable: bool,
    /// Every container visited, by value word, with its height (1 for a
    /// container without container children; 0 while it is on the stack).
    seen: Vec<(u32, u8)>,
    /// The containers' value words, each child before its parents.
    order: Vec<u32>,
}

impl Vm {
    /// Writes the container `v` (a List, Seq, Array, Hash, Map or Pair, heap
    /// or image, with storable elements: ADR 0016 D1) into `out` and
    /// returns its word there; [`ConstError::Unstorable`] when it cannot be
    /// stored. `budget` bounds the
    /// bytes it may take (objects and bookkeeping, an upper bound measured
    /// before anything is written); `mirror` names the evaluation image's
    /// containers that stand for words of `out`.
    pub fn write_const(
        &self,
        v: Value,
        out: &mut ImageBuilder,
        mirror: Option<Mirror<'_>>,
        budget: usize,
    ) -> Result<ConstWord, ConstError> {
        if v.is_itemized() {
            // `constant x = $(1, 2)`: an item, which a constant-table word
            // cannot be (I is refused there); computed at run time.
            return Err(ConstError::Unstorable(v));
        }
        let top = match self.node(v, false, mirror) {
            Node::Cont(c) => c,
            Node::Mirror(w) => {
                return Ok(ConstWord {
                    word: w & !REF_I,
                    mutable: false,
                })
            }
            _ => return Err(ConstError::Unstorable(v)),
        };
        let cap = budget.min(NO_BUDGET_CAP);
        let m = self.measure(top, mirror, cap)?;
        out.reserve(m.words, m.strs, m.nums, m.ints, m.maps)?;
        let word = self.write(top, &m, out, mirror)?;
        Ok(ConstWord {
            word,
            mutable: m.mutable,
        })
    }

    /// Classifies `v` (an element word, I possibly set). `hole` allows
    /// EMPTY (an element of an Array).
    fn node(&self, v: Value, hole: bool, mirror: Option<Mirror<'_>>) -> Node {
        if v.is_small_int() || matches!(v, Value::NIL | Value::TRUE | Value::FALSE) {
            return Node::Word(v.0);
        }
        if v.is_empty() {
            return if hole { Node::Word(0) } else { Node::No };
        }
        let k = self.kind_of(v);
        match k {
            kind::STR => return Node::Str(self.str_bytes(v).len()),
            kind::NUM => return Node::Num,
            kind::INT => return Node::Int,
            kind::LIST | kind::HASH | kind::PAIR => {}
            0 if v.is_image() => {
                // An image string, number or Int.
                return match self.image_kind(v) {
                    bi::kind::STR => Node::Str(self.str_bytes(v).len()),
                    bi::kind::NUM => Node::Num,
                    bi::kind::INT => Node::Int,
                    _ => Node::No,
                };
            }
            _ => return Node::No,
        }
        let d = v.decont();
        if d.is_image() {
            if let Some(m) = mirror {
                if let Some((img, off)) = self.image_of(d) {
                    if img == m.image {
                        if let Ok(i) = m.map.binary_search_by_key(&(off as u32), |p| p.0) {
                            return Node::Mirror(m.map[i].1 | (v.0 & I_BIT));
                        }
                    }
                }
            }
        }
        let (ik, flags, slots) = match k {
            kind::LIST => {
                if !d.is_image() && (self.lazy_pending(d) || self.is_lazy_list(d)) {
                    return Node::No;
                }
                let flags = if d.is_image() {
                    self.image_raw_flags(d)
                } else {
                    let f = self.list_flags(d);
                    if f & LF_ARRAY != 0 {
                        bi::list::ARRAY
                    } else if f & LF_SEQ != 0 {
                        bi::list::SEQ
                    } else {
                        0
                    }
                };
                (bi::kind::LIST, flags, self.list_len(d))
            }
            kind::HASH => {
                let flags = if d.is_image() {
                    self.image_raw_flags(d)
                } else if self.hash_flags(d) & HF_MAP != 0 {
                    0
                } else {
                    bi::map::HASH
                };
                let n = self.hash_len(d);
                if n > bi::map::MAX_ENTRIES {
                    return Node::No;
                }
                (bi::kind::MAP, flags, 2 * n)
            }
            _ => (bi::kind::PAIR, 0, 2),
        };
        Node::Cont(Cont {
            v: d,
            kind: ik,
            flags,
            slots,
        })
    }

    /// The next slot of the container in `f`: `(slot, element)`, or `None`
    /// when it has no more.
    fn next_slot(&self, f: &mut Frame) -> Option<(usize, Value)> {
        let i = f.slot;
        if i >= f.c.slots {
            return None;
        }
        f.slot += 1;
        let v = f.c.v;
        Some(match f.c.kind {
            bi::kind::LIST => (i, self.list_get(v, i)),
            bi::kind::PAIR => (
                i,
                if i == 0 {
                    self.pair_key(v)
                } else {
                    self.pair_value(v)
                },
            ),
            _ => {
                if i % 2 == 0 {
                    // The next live entry (a heap Hash may have deleted
                    // slots, with an EMPTY key).
                    while f.raw < self.hash_used(v) && self.hash_slot(v, f.raw).0.is_empty() {
                        f.raw += 1;
                    }
                    (i, self.hash_slot(v, f.raw).0)
                } else {
                    let r = f.raw;
                    f.raw += 1;
                    (i, self.hash_slot(v, r).1)
                }
            }
        })
    }

    /// The measure pass.
    fn measure(
        &self,
        top: Cont,
        mirror: Option<Mirror<'_>>,
        cap: usize,
    ) -> Result<Measure, ConstError> {
        let oom = |_| ConstError::Build(BuildError::OutOfMemory);
        let mut m = Measure::default();
        let mut st = Stack::new();
        self.count(&mut m, top);
        m.seen.try_reserve(1).map_err(oom)?;
        m.seen.push((top.v.0, 0));
        st.push(top)?;
        while let Some(f) = st.top() {
            let holes = f.c.kind == bi::kind::LIST && f.c.flags & bi::list::ARRAY != 0;
            let is_map = f.c.kind == bi::kind::MAP;
            let Some((slot, e)) = self.next_slot(f) else {
                // Done: its height is known, and it follows its children.
                let (w, h) = (f.c.v.0, f.h + 1);
                if let Ok(i) = m.seen.binary_search_by_key(&w, |p| p.0) {
                    m.seen[i].1 = h;
                }
                m.order.try_reserve(1).map_err(oom)?;
                m.order.push(w);
                st.pop();
                if let Some(p) = st.top() {
                    p.h = p.h.max(h);
                }
                continue;
            };
            let n = self.node(e, holes, mirror);
            if is_map && slot % 2 == 0 && !matches!(n, Node::Str(_)) {
                return Err(ConstError::Unstorable(e));
            }
            match n {
                Node::Word(_) | Node::Mirror(_) => {}
                Node::Str(len) => {
                    m.strs += 1;
                    m.words += 3 + len.div_ceil(4);
                    m.bytes += 12 + 4 * len.div_ceil(4) + DEDUP_ENTRY + len;
                }
                Node::Num | Node::Int => {
                    if matches!(n, Node::Num) {
                        m.nums += 1;
                    } else {
                        m.ints += 1;
                    }
                    m.words += 3;
                    m.bytes += 12 + DEDUP_ENTRY;
                }
                Node::Cont(c) => match m.seen.binary_search_by_key(&c.v.0, |p| p.0) {
                    Ok(i) => {
                        // Reached before: one object. On the stack (height
                        // 0) it contains itself; otherwise its height must
                        // still fit below this frame.
                        let h = m.seen[i].1;
                        if h == 0 || st.len + h as usize > MAX_DEPTH {
                            return Err(ConstError::TooDeep);
                        }
                        if let Some(p) = st.top() {
                            p.h = p.h.max(h);
                        }
                    }
                    Err(i) => {
                        m.seen.try_reserve(1).map_err(oom)?;
                        m.seen.insert(i, (c.v.0, 0));
                        self.count(&mut m, c);
                        st.push(c)?;
                    }
                },
                Node::No => return Err(ConstError::Unstorable(e)),
            }
            if m.bytes > cap {
                return Err(ConstError::TooLarge(m.bytes));
            }
        }
        if m.bytes > cap {
            return Err(ConstError::TooLarge(m.bytes));
        }
        Ok(m)
    }

    /// Adds a container's own cost to `m`.
    fn count(&self, m: &mut Measure, c: Cont) {
        let b = c.bytes();
        m.words += b / 4;
        m.bytes += b + PER_CONTAINER;
        if c.kind == bi::kind::MAP {
            // The builder's list of maps, and its index sort at `finish`.
            m.maps += 1;
            m.bytes += 4 + 3 * c.slots;
        }
        m.mutable |= c.mutable();
    }

    /// The write pass: begins the containers the measure pass found, each
    /// child before its parents, then fills their slots.
    fn write(
        &self,
        top: Cont,
        m: &Measure,
        out: &mut ImageBuilder,
        mirror: Option<Mirror<'_>>,
    ) -> Result<u32, ConstError> {
        let n = m.seen.len();
        let index = |v: Value| m.seen.binary_search_by_key(&v.0, |p| p.0).unwrap_or(0);
        let cont = |w: u32| match self.node(Value(w), false, mirror) {
            Node::Cont(c) => Ok(c),
            _ => Err(ConstError::Build(BuildError::BadContainer)),
        };
        // 1. Begin them, children first (ADR 0016 D2 as amended: every
        //    container reference points to a lower offset, which a
        //    mirrored earlier constant's word already does).
        let mut words: Vec<u32> = Vec::new();
        words
            .try_reserve_exact(n)
            .map_err(|_| ConstError::Build(BuildError::OutOfMemory))?;
        words.resize(n, 0);
        for &w in &m.order {
            let c = cont(w)?;
            words[index(c.v)] = match c.kind {
                bi::kind::LIST => out.begin_list(c.slots, c.flags)?,
                bi::kind::MAP => out.begin_map(c.slots / 2, c.flags)?,
                _ => out.add_pair(bi::imm::NIL, bi::imm::NIL)?,
            };
        }
        // 2. Fill the slots.
        for &w in &m.order {
            let c = cont(w)?;
            let parent = words[index(c.v)];
            let holes = c.kind == bi::kind::LIST && c.flags & bi::list::ARRAY != 0;
            let mut f = Frame {
                c,
                slot: 0,
                raw: 0,
                h: 0,
            };
            while let Some((slot, e)) = self.next_slot(&mut f) {
                let w = match self.node(e, holes, mirror) {
                    Node::Word(w) | Node::Mirror(w) => w,
                    Node::Str(_) => out.add_str(self.str_of(e)),
                    Node::Num => out.add_num(self.num_of(e).unwrap_or(0.0)),
                    Node::Int => out.add_int(self.int_of(e).unwrap_or(0)),
                    Node::Cont(child) => words[index(child.v)] | (e.0 & I_BIT),
                    Node::No => return Err(ConstError::Build(BuildError::BadContainer)),
                };
                if out.out_of_memory() {
                    return Err(ConstError::Build(BuildError::OutOfMemory));
                }
                out.set_slot(parent, slot, w)?;
            }
        }
        Ok(words[index(top.v)])
    }
}
