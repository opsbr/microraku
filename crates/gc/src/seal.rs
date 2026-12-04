//! The immortal boot prefix (ADR 0015 D7): objects live at the end of boot
//! are sealed, keep a sticky MARK and are never traced, rescanned, unmarked
//! or swept; a store check keeps a remembered set (dirty bits) of the
//! sealed objects that refer to newer ones, which every collection traces
//! as roots.
//!
//! The bitmaps live in the Rust heap (`Heap::seal`), sized at the seal: one
//! immortal and one dirty bit per block below `check_top`, interleaved a
//! 32-bit word each, so the store check's two loads are adjacent.

use alloc::vec::Vec;

use crate::heap::{AllocError, Heap, VerifyError, HEAD, MARK, WORD_BLOCKS};
use crate::value::{is_heap_ref, Header, Ref, BLOCK_BYTES};

/// What [`Heap::seal_boot`] sealed.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SealStats {
    /// `boot_top`: the block after the highest block in use; stores into
    /// objects below it are checked.
    pub boot_top: usize,
    /// Objects sealed (every live object below `boot_top` but frames).
    pub objects: usize,
    /// Their bytes.
    pub bytes: usize,
    /// Sealed objects that already refer to a newer object (a kept frame,
    /// say): dirty from the start.
    pub dirty: usize,
    /// Rust-heap bytes of the two bitmaps.
    pub bitmap_bytes: usize,
}

/// Spreads the 16 low bits of `x` to the even bits of a word (bit `j` to
/// bit `2j`).
#[inline(always)]
const fn spread16(x: u32) -> u32 {
    let mut x = x & 0xFFFF;
    x = (x | x << 8) & 0x00FF_00FF;
    x = (x | x << 4) & 0x0F0F_0F0F;
    x = (x | x << 2) & 0x3333_3333;
    (x | x << 1) & 0x5555_5555
}

impl Heap {
    /// Tells the heap which kind byte is the VM's frame: frames are never
    /// sealed, and [`set_reg`](Self::set_reg) writes only frames (debug
    /// builds assert it).
    pub fn set_frame_kind(&mut self, kind: u8) {
        self.frame_kind = u16::from(kind);
    }

    /// Seals every object in use as boot's (ADR 0015 D7), as
    /// [`Collection::seal`] does for the objects a marking reached: for a
    /// heap without garbage (just collected with [`Collection::finish`]),
    /// or for tests. Frames are not sealed.
    ///
    /// [`Collection::seal`]: crate::Collection::seal
    /// [`Collection::finish`]: crate::Collection::finish
    ///
    /// # Panics
    ///
    /// During a collection.
    pub fn seal_boot(&mut self) -> Result<SealStats, AllocError> {
        assert!(!self.marking, "gc: seal during a collection");
        self.finish_sweep();
        self.marking = true;
        for b in 1..self.n_blocks {
            if self.atb_get(b) == HEAD {
                self.atb_set(b, MARK);
            }
        }
        self.seal_marked()
    }

    /// Ends a marking by sealing what it reached (see
    /// [`Collection::seal`]): every marked object but frames becomes
    /// immortal; marked frames become plain heads; unmarked objects stay
    /// allocated (garbage the next collection sweeps). `boot_top` is the
    /// block after the highest marked object. On `Err` the marking is
    /// aborted and the old seal, if any, stays.
    pub(crate) fn seal_marked(&mut self) -> Result<SealStats, AllocError> {
        debug_assert!(self.marking && self.msp == 0 && self.ovf_lo > self.ovf_hi);
        // The highest marked head: a MARK field (both bits set).
        let mut top = 0;
        let words = self.atb_words_ref();
        for wi in (0..words.len()).rev() {
            let w = u32::from_le(words[wi]);
            let m = w & (w >> 1) & 0x5555_5555;
            if m != 0 {
                let h = wi * WORD_BLOCKS + (31 - m.leading_zeros() as usize) / 2;
                top = h + self.object_blocks(h);
                break;
            }
        }
        let n = top.div_ceil(32) * 2;
        let mut v: Vec<u32> = Vec::new();
        if v.try_reserve_exact(n).is_err() {
            self.abort_marking();
            return Err(AllocError::NoSpace);
        }
        v.resize(n, 0);
        // The old seal's objects are marked (sticky): they are part of
        // the new one.
        self.seal = v.into_boxed_slice();
        self.check_top = top;
        #[cfg(feature = "incremental")]
        {
            self.boot_top = top;
        }
        self.marking = false;
        let mut st = SealStats {
            boot_top: top,
            bitmap_bytes: n * 4,
            ..SealStats::default()
        };
        let frame = self.frame_kind;
        let mut frames = 0;
        let mut b = 1;
        while b < top {
            if self.atb_get(b) != MARK {
                b += 1;
                continue;
            }
            let len = self.object_blocks(b);
            if u16::from(Header::from_bits(self.mem[b * 4]).kind()) == frame {
                self.atb_set(b, HEAD);
                frames += 1;
            } else {
                self.seal[(b >> 5) << 1] |= 1 << (b & 31);
                st.objects += 1;
                st.bytes += len * BLOCK_BYTES;
            }
            b += len;
        }
        #[cfg(feature = "incremental")]
        {
            self.inc.sealed = self.sealed_bytes();
        }
        // Everything a marked object refers to is marked, and every marked
        // object is sealed now but frames: only a reference to a frame can
        // make a sealed object dirty from the start.
        let dirty_pass = if frames == 0 { 0 } else { n / 2 };
        for k in 0..dirty_pass {
            let mut imm = self.seal[2 * k];
            while imm != 0 {
                let j = imm.trailing_zeros() as usize;
                imm &= imm - 1;
                let b = k * 32 + j;
                if self.mortal_ref(b).is_some() {
                    self.seal[2 * k + 1] |= 1 << j;
                    st.dirty += 1;
                }
            }
        }
        Ok(st)
    }

    /// The bitmaps' Rust-heap bytes (0 when nothing is sealed).
    pub fn seal_bytes(&self) -> usize {
        self.seal.len() * 4
    }

    /// Bytes of the immortal objects (O(boot set)).
    pub fn sealed_bytes(&self) -> usize {
        let mut n = 0;
        for k in 0..self.seal.len() / 2 {
            let mut imm = self.seal[2 * k];
            while imm != 0 {
                let j = imm.trailing_zeros() as usize;
                imm &= imm - 1;
                n += self.object_blocks(k * 32 + j) * BLOCK_BYTES;
            }
        }
        n
    }

    /// `boot_top` of the seal (0 when nothing is sealed).
    pub fn boot_top(&self) -> usize {
        self.seal_top()
    }

    /// The bound of the seal's bitmaps (`boot_top`): `check_top`, except
    /// while the incremental prototype raises `check_top` to `n_blocks`
    /// for its barrier (ADR 0015 D8).
    #[inline(always)]
    pub(crate) fn seal_top(&self) -> usize {
        #[cfg(feature = "incremental")]
        {
            self.boot_top
        }
        #[cfg(not(feature = "incremental"))]
        {
            self.check_top
        }
    }

    /// Whether `r` is an immortal (sealed) object.
    pub fn is_sealed(&self, r: Ref) -> bool {
        self.is_immortal(r.block())
    }

    /// Whether `r` is a sealed object in the remembered set (dirty).
    pub fn is_dirty(&self, r: Ref) -> bool {
        let b = r.block();
        self.is_immortal(b) && self.seal[((b >> 5) << 1) + 1] & (1 << (b & 31)) != 0
    }

    /// Whether block `b` is the head of an immortal object.
    #[inline]
    pub(crate) fn is_immortal(&self, b: usize) -> bool {
        b < self.seal_top() && self.seal[(b >> 5) << 1] & (1 << (b & 31)) != 0
    }

    /// The first traced word of the immortal object at `b` that refers to
    /// a block that is not immortal: (index, word).
    fn mortal_ref(&self, b: usize) -> Option<(usize, u32)> {
        let base = b * 4 + 1;
        (0..self.traced_words(b)).find_map(|i| {
            let w = self.mem[base + i];
            (is_heap_ref(w) && !self.is_immortal((w >> 4) as usize)).then_some((i, w))
        })
    }

    /// Clears the immortal and dirty bits of block `b` (the head of an
    /// object the caller frees or relocates; `b < check_top`).
    #[inline]
    pub(crate) fn unseal_head(&mut self, b: usize) {
        let k = (b >> 5) << 1;
        let bit = 1u32 << (b & 31);
        if self.seal[k] & bit != 0 {
            self.seal[k] &= !bit;
            self.seal[k + 1] &= !bit;
        }
    }

    /// The immortal fields of allocation-table word `wi` (both bits of
    /// each immortal block's field set): the sweep ORs them back in, so an
    /// immortal object keeps its MARK.
    #[inline(always)]
    pub(crate) fn immortal_fields(&self, wi: usize) -> u32 {
        let bits = self.seal[(wi >> 1) << 1] >> (16 * (wi & 1));
        spread16(bits) * 3
    }

    /// Traces the dirty immortal objects as roots (at the start of a
    /// collection) and clears the bit of each that no longer refers to a
    /// newer object.
    pub(crate) fn trace_dirty(&mut self) {
        for k in 0..self.seal.len() / 2 {
            let mut d = self.seal[2 * k + 1];
            while d != 0 {
                let j = d.trailing_zeros() as usize;
                d &= d - 1;
                let b = k * 32 + j;
                let base = b * 4 + 1;
                let mut keep = false;
                for i in base..base + self.traced_words(b) {
                    let w = self.mem[i];
                    if is_heap_ref(w) && !self.is_immortal((w >> 4) as usize) {
                        keep = true;
                        self.mark_root(w);
                    }
                }
                if !keep {
                    self.seal[2 * k + 1] &= !(1 << j);
                }
            }
        }
    }

    /// Checks the seal's invariants (part of [`verify`](Self::verify),
    /// O(boot set)): every immortal block is a marked head, every dirty
    /// bit is on an immortal block, and **every immortal object that
    /// refers to a block that is not immortal is dirty** (the exact
    /// remembered set: a store that missed the check shows here at the
    /// next collection, even when the newer object is also reachable
    /// another way). GC-stress runs call it after every collection.
    pub fn verify_seal(&self) -> Result<(), VerifyError> {
        for k in 0..self.seal.len() / 2 {
            let imm = self.seal[2 * k];
            let dirty = self.seal[2 * k + 1];
            if dirty & !imm != 0 {
                let j = (dirty & !imm).trailing_zeros() as usize;
                return Err(VerifyError::StrayDirty((k * 32 + j) as u32));
            }
            let mut m = imm;
            while m != 0 {
                let j = m.trailing_zeros() as usize;
                m &= m - 1;
                let b = k * 32 + j;
                if b == 0 || b >= self.n_blocks || self.atb_get(b) != MARK {
                    return Err(VerifyError::BadImmortal(b as u32));
                }
                if dirty & (1 << j) != 0 {
                    continue;
                }
                if let Some((i, w)) = self.mortal_ref(b) {
                    return Err(VerifyError::MissedStore {
                        object: Ref::from_block(b),
                        index: i as u32,
                        word: w,
                    });
                }
            }
        }
        Ok(())
    }
}
