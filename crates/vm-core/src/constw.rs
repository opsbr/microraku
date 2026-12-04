//! The compile-time value writer (ADR 0016 D7): [`Vm::write_const`] writes a
//! container value (a List, Seq, Array, Hash, Map or Pair, heap or image)
//! that compile-time code returned straight into the image being compiled,
//! as `LIST`, `MAP` and `PAIR` data objects (format 1.3, ADR 0016 D2). Both
//! evaluators (the host's and the board's REPL) use it.
//!
//! Two passes over the value, without Rust recursion (an explicit stack of
//! at most [`MAX_DEPTH`] frames):
//!
//! 1. **Measure**: decides storable or not and adds up an upper bound of
//!    the bytes the new objects and the builder's bookkeeping take
//!    (duplicates counted each time). Nothing allocates.
//! 2. **Write**: the builder reserves the bytes at once (fallibly), then
//!    every container the value reaches is begun in an order where each
//!    parent comes before its children (a container reached twice is one
//!    object), and the slots are filled. Containers of the evaluation
//!    image that were copied from the image being compiled (the mirror,
//!    ADR 0016 D6) are written as the words they came from.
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
/// limit, which also bounds the measure pass's work on a value that shares
/// containers (counted each time they are reached).
const NO_BUDGET_CAP: usize = bi::MAX_IMAGE_BYTES;

/// Rust-heap bytes of the builder's bookkeeping per entry of its string,
/// number and Int dedup lists (a `(String, u32)` or `(u64, u32)` on a 32-bit
/// target; an upper bound on 64-bit hosts' `(i64, u32)` too is not needed:
/// the budget only binds on boards).
const DEDUP_ENTRY: usize = 16;

/// Transient bytes the writer keeps per container (its id, its word in the
/// image, its place in the write order, a visited mark).
const PER_CONTAINER: usize = 13;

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

/// A container being walked: the next slot to visit, and for a map the
/// next raw entry slot of its heap Hash (deleted slots are skipped).
#[derive(Clone, Copy)]
struct Frame {
    c: Cont,
    slot: usize,
    raw: usize,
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
        self.frames[self.len] = Some(Frame { c, slot: 0, raw: 0 });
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

/// Upper bound of a value's cost, from the measure pass.
#[derive(Default)]
struct Measure {
    bytes: usize,
    words: usize,
    containers: usize,
    strs: usize,
    nums: usize,
    ints: usize,
    maps: usize,
    mutable: bool,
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
        let word = self.write(top, m.containers, out, mirror)?;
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
        let mut m = Measure::default();
        let mut st = Stack::new();
        self.count(&mut m, top);
        st.push(top)?;
        while let Some(f) = st.top() {
            let holes = f.c.kind == bi::kind::LIST && f.c.flags & bi::list::ARRAY != 0;
            let is_map = f.c.kind == bi::kind::MAP;
            let Some((slot, e)) = self.next_slot(f) else {
                st.pop();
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
                Node::Cont(c) => {
                    self.count(&mut m, c);
                    st.push(c)?;
                }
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
        m.containers += 1;
        m.words += b / 4;
        m.bytes += b + PER_CONTAINER;
        if c.kind == bi::kind::MAP {
            // The builder's list of maps, and its index sort at `finish`.
            m.maps += 1;
            m.bytes += 4 + 3 * c.slots;
        }
        m.mutable |= c.mutable();
    }

    /// The write pass: begins every container `top` reaches, parents
    /// first, then fills their slots. `containers` is the measure pass's
    /// count (duplicates included).
    fn write(
        &self,
        top: Cont,
        containers: usize,
        out: &mut ImageBuilder,
        mirror: Option<Mirror<'_>>,
    ) -> Result<u32, ConstError> {
        let oom = |_| ConstError::Build(BuildError::OutOfMemory);
        // 1. The distinct containers, by their value word.
        let mut ids: Vec<u32> = Vec::new();
        ids.try_reserve_exact(containers).map_err(oom)?;
        self.each_cont(top, mirror, &mut |c| {
            ids.push(c.v.0);
            true
        })?;
        ids.sort_unstable();
        ids.dedup();
        let n = ids.len();
        let index = |v: Value| ids.binary_search(&v.0).unwrap_or(0);
        // 2. A write order with every parent before its children: the
        //    reverse of a depth-first post-order (the graph is acyclic: the
        //    measure pass bounded its depth).
        let mut done: Vec<bool> = Vec::new();
        done.try_reserve_exact(n).map_err(oom)?;
        done.resize(n, false);
        let mut order: Vec<u32> = Vec::new();
        order.try_reserve_exact(n).map_err(oom)?;
        let mut st = Stack::new();
        done[index(top.v)] = true;
        st.push(top)?;
        while let Some(f) = st.top() {
            let holes = f.c.kind == bi::kind::LIST && f.c.flags & bi::list::ARRAY != 0;
            match self.next_slot(f) {
                Some((_, e)) => {
                    if let Node::Cont(c) = self.node(e, holes, mirror) {
                        let i = index(c.v);
                        if !done[i] {
                            done[i] = true;
                            st.push(c)?;
                        }
                    }
                }
                None => {
                    let v = f.c.v;
                    order.push(index(v) as u32);
                    st.pop();
                }
            }
        }
        // 3. Begin them, parents first.
        let mut words: Vec<u32> = Vec::new();
        words.try_reserve_exact(n).map_err(oom)?;
        words.resize(n, 0);
        let mut conts: Vec<Option<Cont>> = Vec::new();
        conts.try_reserve_exact(n).map_err(oom)?;
        conts.resize(n, None);
        self.each_cont(top, mirror, &mut |c| {
            conts[index(c.v)] = Some(c);
            true
        })?;
        for &i in order.iter().rev() {
            let Some(c) = conts[i as usize] else { continue };
            words[i as usize] = match c.kind {
                bi::kind::LIST => out.begin_list(c.slots, c.flags)?,
                bi::kind::MAP => out.begin_map(c.slots / 2, c.flags)?,
                _ => out.add_pair(bi::imm::NIL, bi::imm::NIL)?,
            };
        }
        // 4. Fill the slots.
        for c in conts.iter().flatten() {
            let parent = words[index(c.v)];
            let holes = c.kind == bi::kind::LIST && c.flags & bi::list::ARRAY != 0;
            let mut f = Frame {
                c: *c,
                slot: 0,
                raw: 0,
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

    /// Calls `f` on `top` and every container it reaches, depth first
    /// (a shared container once per path to it).
    fn each_cont(
        &self,
        top: Cont,
        mirror: Option<Mirror<'_>>,
        f: &mut dyn FnMut(Cont) -> bool,
    ) -> Result<(), ConstError> {
        let mut st = Stack::new();
        f(top);
        st.push(top)?;
        while let Some(fr) = st.top() {
            let holes = fr.c.kind == bi::kind::LIST && fr.c.flags & bi::list::ARRAY != 0;
            match self.next_slot(fr) {
                Some((_, e)) => {
                    if let Node::Cont(c) = self.node(e, holes, mirror) {
                        f(c);
                        st.push(c)?;
                    }
                }
                None => st.pop(),
            }
        }
        Ok(())
    }
}
