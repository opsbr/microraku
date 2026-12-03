//! The scoped root stack (mruby's GC arena).

use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};

use crate::heap::Heap;

/// A saved root-stack depth, from [`Heap::save`], for [`Heap::restore`].
///
/// It is a plain depth, so it is `Copy` and may be restored any number of
/// times, as in mruby's arena idiom:
///
/// ```
/// # let mut heap = gc::Heap::new(1024);
/// let mark = heap.save();
/// for i in 0..10u32 {
///     heap.push(i << 1 | 1); // temporaries of this iteration
///     // ... allocate ...
///     heap.restore(mark); // drop this iteration's roots
/// }
/// assert_eq!(heap.root_depth(), 0);
/// ```
///
/// An interpreter may likewise keep one mark per frame or handler and
/// restore it on several unwind paths.
#[derive(Clone, Copy, PartialEq, Eq)]
#[must_use = "pass the mark to Heap::restore to pop the roots pushed after it"]
pub struct RootMark(u32);

impl RootMark {
    /// The root-stack depth the mark records.
    #[inline]
    pub fn depth(self) -> usize {
        self.0 as usize
    }
}

/// The position of a pushed root, for reading or replacing it later.
///
/// A slot is invalid once a [`Heap::restore`] has popped it. Using it then
/// panics if the stack is shallower than the slot, but if roots have been
/// pushed past it again it silently names an unrelated, newer root: do not
/// keep slots across the restore that pops them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RootSlot(u32);

/// The root stack is full for [`Heap::try_push`]: only the
/// [`ROOT_RESERVE`] slots are left (see [`Heap::set_root_capacity`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RootStackFull;

/// Root slots [`Heap::try_push`] leaves free: the code that reports a full
/// root stack (an interpreter building its exception) and code on its way
/// back to the nearest [`Heap::restore`] may still [`Heap::push`] that
/// many. Code whose depth grows with the data (recursion) must use
/// `try_push`, so a deeply nested structure ends in an error instead of a
/// panic (ADR 0014, D3).
pub const ROOT_RESERVE: usize = 16;

impl Heap {
    /// The current root-stack depth, to [`restore`](Self::restore) later.
    #[inline]
    pub fn save(&self) -> RootMark {
        RootMark(self.roots.len() as u32)
    }

    /// Pops every root pushed since `mark` was taken. Marks must be restored
    /// in LIFO order: restoring a mark deeper than the current stack is a bug
    /// (debug-asserted; a no-op in release). Restoring the same mark again
    /// is fine.
    #[inline]
    pub fn restore(&mut self, mark: RootMark) {
        debug_assert!(
            mark.0 as usize <= self.roots.len(),
            "gc: root marks restored out of order"
        );
        self.roots.truncate(mark.0 as usize);
    }

    /// Roots `word` (any value word; non-references are kept but ignored by
    /// the collector) until the enclosing [`restore`](Self::restore).
    ///
    /// It may use the [`ROOT_RESERVE`], so only code whose root depth is
    /// bounded (no recursion over data) should call it.
    ///
    /// # Panics
    ///
    /// If the root stack is at capacity. Use [`try_push`](Self::try_push)
    /// where overflow must be recoverable.
    #[inline]
    pub fn push(&mut self, word: u32) -> RootSlot {
        let len = self.roots.len();
        if len >= self.root_cap {
            root_overflow();
        }
        self.roots.push(word);
        RootSlot(len as u32)
    }

    /// Like [`push`](Self::push), but reports a full stack as an error,
    /// and already when only the [`ROOT_RESERVE`] is left, so that the
    /// caller can still build its report.
    #[inline]
    pub fn try_push(&mut self, word: u32) -> Result<RootSlot, RootStackFull> {
        let len = self.roots.len();
        if len >= self.root_soft {
            return Err(RootStackFull);
        }
        self.roots.push(word);
        Ok(RootSlot(len as u32))
    }

    /// The word in a root slot.
    ///
    /// # Panics
    ///
    /// If the slot has been popped.
    #[inline]
    pub fn root(&self, slot: RootSlot) -> u32 {
        self.roots[slot.0 as usize]
    }

    /// Replaces the word in a root slot (for a rooted accumulator).
    ///
    /// # Panics
    ///
    /// If the slot has been popped.
    #[inline]
    pub fn set_root(&mut self, slot: RootSlot, word: u32) {
        self.roots[slot.0 as usize] = word;
    }

    /// Current root-stack depth.
    #[inline]
    pub fn root_depth(&self) -> usize {
        self.roots.len()
    }

    /// Maximum root-stack depth.
    #[inline]
    pub fn root_capacity(&self) -> usize {
        self.root_cap
    }

    /// Sets the root-stack capacity, reallocating its storage once so that
    /// pushes never allocate. [`try_push`](Self::try_push) stops at
    /// `cap - ROOT_RESERVE`.
    ///
    /// # Panics
    ///
    /// If more than `cap` roots are currently pushed.
    pub fn set_root_capacity(&mut self, cap: usize) {
        assert!(
            self.roots.len() <= cap,
            "gc: root stack deeper than new capacity"
        );
        let mut v = Vec::with_capacity(cap);
        v.extend_from_slice(&self.roots);
        self.roots = v;
        self.root_cap = cap;
        self.root_soft = cap.saturating_sub(ROOT_RESERVE);
    }

    /// Lets [`try_push`](Self::try_push) use the [`ROOT_RESERVE`] too
    /// (`open`), or not; returns whether it was open. The code that reports
    /// a full stack opens it while it builds its report, so the helpers it
    /// calls need no special case.
    pub fn open_root_reserve(&mut self, open: bool) -> bool {
        let was = self.root_soft == self.root_cap;
        self.root_soft = if open {
            self.root_cap
        } else {
            self.root_cap.saturating_sub(ROOT_RESERVE)
        };
        was
    }

    /// Opens a root scope: an RAII guard that dereferences to the heap and
    /// pops everything pushed through it when dropped.
    ///
    /// Use it where the code holding values only needs the heap; VM code
    /// that also needs other VM state should use
    /// [`save`](Self::save)/[`restore`](Self::restore) instead, since the
    /// guard mutably borrows the heap for its whole lifetime.
    #[inline]
    pub fn scope(&mut self) -> RootScope<'_> {
        let mark = self.roots.len();
        RootScope { heap: self, mark }
    }
}

#[cold]
#[inline(never)]
fn root_overflow() -> ! {
    panic!("gc: root stack overflow")
}

/// RAII root scope; see [`Heap::scope`].
pub struct RootScope<'h> {
    heap: &'h mut Heap,
    mark: usize,
}

impl Deref for RootScope<'_> {
    type Target = Heap;

    #[inline]
    fn deref(&self) -> &Heap {
        self.heap
    }
}

impl DerefMut for RootScope<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Heap {
        self.heap
    }
}

impl Drop for RootScope<'_> {
    #[inline]
    fn drop(&mut self) {
        self.heap.roots.truncate(self.mark);
    }
}
