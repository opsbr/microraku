//! The NOR flash interface the program store ([`crate::store`]) and the
//! board runtime write through, and a simulator for host tests.
//!
//! NOR semantics: erasing sets every byte of a sector to `0xFF`;
//! programming can only clear bits (a programmed byte becomes
//! `old & new`), so a byte must be erased before it is programmed with a
//! different value. Offsets are from the start of flash.
//!
//! On the Pico 2 the port implements [`Flash`] over embassy-rp's
//! `Flash::blocking_{read,erase,write}` (which run from RAM with XIP
//! paused) and maps [`Flash::mapped`] to the XIP window at `0x1000_0000`.

/// Why a flash operation failed.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub enum FlashError {
    /// Outside the flash.
    OutOfRange,
    /// Not aligned as the operation requires (sector for erase; a program
    /// must not cross a page).
    Misaligned,
    /// The driver reported an error.
    Device,
    /// The simulator's power was cut (tests only).
    PowerLoss,
}

impl FlashError {
    /// A short message.
    pub fn as_str(self) -> &'static str {
        match self {
            FlashError::OutOfRange => "flash access out of range",
            FlashError::Misaligned => "misaligned flash access",
            FlashError::Device => "flash device error",
            FlashError::PowerLoss => "power lost during a flash operation",
        }
    }
}

/// A NOR flash.
pub trait Flash {
    /// Erase granularity (bytes); erases are whole, aligned sectors.
    fn sector_size(&self) -> u32;
    /// Program page (bytes); a program never crosses a page boundary.
    fn page_size(&self) -> u32;
    /// Reads `buf.len()` bytes at `offset`.
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError>;
    /// Erases `len` bytes at `offset` (both sector aligned) to `0xFF`.
    fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError>;
    /// Programs `data` at `offset` (within one page): each byte becomes
    /// `old & new`.
    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError>;
    /// The memory-mapped view of `len` bytes at `offset`, for running
    /// images in place (XIP). `None` when the flash is not memory-mapped.
    ///
    /// The returned slice stays valid for the program's life, but its
    /// contents change when the range is erased or programmed: callers
    /// must drop every such slice (and every VM that holds one) before
    /// writing the range.
    fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]>;

    /// Whether the memory-mapped view of `len` bytes at `offset` shows the
    /// bytes just written there, whose CRC-32 is `crc`: the program store
    /// asks before it commits an install. A flash behind a cache the port
    /// invalidates by address (the ESP32s, ADR 0018 D6) computes the CRC
    /// through the mapped view, so a stale cache line is refused instead
    /// of running the old program. The default (a view that cannot be
    /// stale) says yes.
    fn mapped_shows(&self, offset: u32, len: u32, crc: u32) -> bool {
        let _ = (offset, len, crc);
        true
    }
}

#[cfg(any(test, feature = "sim"))]
pub use sim::{Op as SimOp, PowerCut, SimFlash};

#[cfg(any(test, feature = "sim"))]
mod sim {
    use super::{Flash, FlashError};
    use alloc::boxed::Box;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Where the simulator's power fails: operation number `at_op` (counted
    /// from 0 since [`SimFlash::set_power_cut`]) is torn after `keep`
    /// bytes, and every later operation fails until the next reboot.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct PowerCut {
        /// Index of the operation that is torn.
        pub at_op: u32,
        /// Bytes of it that complete; the byte after them is half done
        /// (some of its bits changed), the rest untouched.
        pub keep: u32,
    }

    /// One logged operation (for test diagnostics).
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Op {
        /// An erase of `len` bytes at `offset`.
        Erase {
            /// Offset.
            offset: u32,
            /// Length.
            len: u32,
        },
        /// A program of `len` bytes at `offset`.
        Program {
            /// Offset.
            offset: u32,
            /// Length.
            len: u32,
        },
    }

    /// Simulated NOR flash with power-cut injection.
    ///
    /// The memory is leaked once per simulator (so [`Flash::mapped`] can
    /// hand out `'static` slices like an XIP window); tests reuse one
    /// simulator through [`snapshot`](Self::snapshot) and
    /// [`restore`](Self::restore) instead of creating thousands.
    pub struct SimFlash {
        mem: *mut u8,
        size: u32,
        sector: u32,
        page: u32,
        ops: u32,
        cut: Option<PowerCut>,
        dead: bool,
        log: Vec<Op>,
        /// Programs that tried to set a bit that was 0 (a store bug:
        /// programming without erasing).
        overprograms: u32,
        /// Scattered tears (see [`set_scattered_tears`](Self::set_scattered_tears)):
        /// the random generator's state.
        scatter: Option<u64>,
    }

    // SAFETY: `mem` is a leaked allocation owned by this simulator alone;
    // moving the simulator to another thread moves that ownership.
    unsafe impl Send for SimFlash {}

    impl SimFlash {
        /// `size` bytes, erased (`0xFF`).
        pub fn new(size: u32, sector: u32, page: u32) -> SimFlash {
            let mem: &'static mut [u8] = Box::leak(vec![0xFFu8; size as usize].into_boxed_slice());
            SimFlash {
                mem: mem.as_mut_ptr(),
                size,
                sector,
                page,
                ops: 0,
                cut: None,
                dead: false,
                log: Vec::new(),
                overprograms: 0,
                scatter: None,
            }
        }

        fn bytes(&self) -> &[u8] {
            // SAFETY: `mem` points to `size` initialised bytes leaked for
            // the program's life; writes only happen through `&mut self`.
            unsafe { core::slice::from_raw_parts(self.mem, self.size as usize) }
        }

        fn bytes_mut(&mut self) -> &mut [u8] {
            // SAFETY: as in `bytes`; `&mut self` makes this the only
            // access through the simulator.
            unsafe { core::slice::from_raw_parts_mut(self.mem, self.size as usize) }
        }

        /// The whole flash.
        pub fn contents(&self) -> &[u8] {
            self.bytes()
        }

        /// Copies the whole flash (see [`restore`](Self::restore)).
        pub fn snapshot(&self) -> Vec<u8> {
            self.bytes().to_vec()
        }

        /// Restores a [`snapshot`](Self::snapshot) and powers up again.
        pub fn restore(&mut self, snap: &[u8]) {
            self.bytes_mut().copy_from_slice(snap);
            self.reboot();
        }

        /// Writes bytes directly, as a programmer (probe-rs, a UF2 copy)
        /// would before the firmware runs.
        pub fn load(&mut self, offset: u32, data: &[u8]) {
            let o = offset as usize;
            self.bytes_mut()[o..o + data.len()].copy_from_slice(data);
        }

        /// Arms a power cut (see [`PowerCut`]; operations are counted from
        /// this call); `None` disarms it.
        pub fn set_power_cut(&mut self, cut: Option<PowerCut>) {
            self.ops = 0;
            self.log.clear();
            self.cut = cut;
        }

        /// Chooses how a cut tears an operation. `None` (the default): in
        /// order, as [`PowerCut::keep`] describes. `Some(seed)`: as real
        /// NOR may, with no order at all, pseudo-randomly from `seed` and
        /// ignoring `keep`: a torn erase leaves every byte of the range
        /// with some of its bits set (`old | random`), a torn program
        /// leaves every byte with some of the bits it clears cleared
        /// (`old & (data | random)`). Stays set across reboots.
        pub fn set_scattered_tears(&mut self, seed: Option<u64>) {
            // xorshift needs a non-zero state.
            self.scatter = seed.map(|s| s | 1);
        }

        /// The next pseudo-random byte (xorshift64*) of a scattered tear.
        fn scatter_byte(&mut self) -> u8 {
            let s = self.scatter.as_mut().map_or(0, |s| {
                *s ^= *s >> 12;
                *s ^= *s << 25;
                *s ^= *s >> 27;
                *s
            });
            (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        }

        /// Power returns: operation counting restarts, the cut is disarmed
        /// and the log cleared. The contents stay as they are.
        pub fn reboot(&mut self) {
            self.ops = 0;
            self.cut = None;
            self.dead = false;
            self.log.clear();
        }

        /// True once a power cut has happened (until [`reboot`](Self::reboot)).
        pub fn is_dead(&self) -> bool {
            self.dead
        }

        /// Erase and program operations since the last reboot.
        pub fn ops(&self) -> &[Op] {
            &self.log
        }

        /// Programs that tried to set a cleared bit.
        pub fn overprograms(&self) -> u32 {
            self.overprograms
        }

        fn check(&self, offset: u32, len: u32) -> Result<(), FlashError> {
            if offset > self.size || len > self.size - offset {
                return Err(FlashError::OutOfRange);
            }
            Ok(())
        }

        /// Counts an operation; returns how many bytes of it complete
        /// (`None`: all) or the power-loss error.
        fn begin(&mut self, op: Op) -> Result<Option<u32>, FlashError> {
            if self.dead {
                return Err(FlashError::PowerLoss);
            }
            let n = self.ops;
            self.ops += 1;
            self.log.push(op);
            match self.cut {
                Some(c) if c.at_op == n => {
                    self.dead = true;
                    Ok(Some(c.keep))
                }
                _ => Ok(None),
            }
        }
    }

    impl Flash for SimFlash {
        fn sector_size(&self) -> u32 {
            self.sector
        }

        fn page_size(&self) -> u32 {
            self.page
        }

        fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
            self.check(offset, buf.len() as u32)?;
            if self.dead {
                return Err(FlashError::PowerLoss);
            }
            let o = offset as usize;
            buf.copy_from_slice(&self.bytes()[o..o + buf.len()]);
            Ok(())
        }

        fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
            self.check(offset, len)?;
            if !offset.is_multiple_of(self.sector) || !len.is_multiple_of(self.sector) {
                return Err(FlashError::Misaligned);
            }
            let torn = self.begin(Op::Erase { offset, len })?;
            let o = offset as usize;
            if torn.is_some() && self.scatter.is_some() {
                for i in o..o + len as usize {
                    let r = self.scatter_byte();
                    self.bytes_mut()[i] |= r;
                }
                return Err(FlashError::PowerLoss);
            }
            let range = &mut self.bytes_mut()[o..o + len as usize];
            match torn {
                None => range.fill(0xFF),
                Some(keep) => {
                    let k = (keep as usize).min(range.len());
                    range[..k].fill(0xFF);
                    if let Some(b) = range.get_mut(k) {
                        *b |= 0x5A;
                    }
                    return Err(FlashError::PowerLoss);
                }
            }
            Ok(())
        }

        fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
            let len = data.len() as u32;
            self.check(offset, len)?;
            if len > 0 && offset / self.page != (offset + len - 1) / self.page {
                return Err(FlashError::Misaligned);
            }
            let torn = self.begin(Op::Program { offset, len })?;
            let o = offset as usize;
            if torn.is_some() && self.scatter.is_some() {
                for (i, &d) in data.iter().enumerate() {
                    let r = self.scatter_byte();
                    let old = self.bytes()[o + i];
                    if d & !old != 0 {
                        self.overprograms += 1;
                    }
                    self.bytes_mut()[o + i] = old & (d | r);
                }
                return Err(FlashError::PowerLoss);
            }
            let mut over = 0;
            let range = &mut self.bytes_mut()[o..o + data.len()];
            let k = match torn {
                None => data.len(),
                Some(keep) => (keep as usize).min(data.len()),
            };
            for (b, &d) in range.iter_mut().zip(data).take(k) {
                if d & !*b != 0 {
                    over += 1;
                }
                *b &= d;
            }
            if torn.is_some() {
                if let (Some(b), Some(&d)) = (range.get_mut(k), data.get(k)) {
                    // Half programmed: only the low nibble's bits cleared.
                    *b &= d | 0xF0;
                }
            }
            self.overprograms += over;
            if torn.is_some() {
                return Err(FlashError::PowerLoss);
            }
            Ok(())
        }

        fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
            self.check(offset, len).ok()?;
            // SAFETY: the memory is leaked (lives forever) and initialised.
            // The trait's contract makes callers drop mapped slices before
            // the range is written, as with a real XIP window.
            Some(unsafe {
                core::slice::from_raw_parts(self.mem.add(offset as usize), len as usize)
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nor_semantics_and_power_cuts() {
            let mut f = SimFlash::new(16 * 1024, 4096, 256);
            f.program(0, &[0x0F, 0xF0]).unwrap();
            f.program(0, &[0xFF, 0x0F]).unwrap();
            assert_eq!(&f.contents()[..3], &[0x0F, 0x00, 0xFF]);
            assert_eq!(f.overprograms(), 2);
            assert_eq!(f.program(250, &[0; 10]), Err(FlashError::Misaligned));
            assert_eq!(f.erase(100, 4096), Err(FlashError::Misaligned));
            f.erase(0, 4096).unwrap();
            assert_eq!(f.contents()[1], 0xFF);

            f.set_power_cut(Some(PowerCut { at_op: 1, keep: 3 }));
            f.program(0, &[1]).unwrap();
            assert_eq!(f.program(256, &[0, 0, 0, 0, 0]), Err(FlashError::PowerLoss));
            assert!(f.is_dead());
            assert_eq!(&f.contents()[256..262], &[0, 0, 0, 0xF0, 0xFF, 0xFF]);
            assert_eq!(f.erase(0, 4096), Err(FlashError::PowerLoss));
            f.reboot();
            f.erase(0, 4096).unwrap();
            assert_eq!(f.mapped(256, 2).unwrap(), &[0xFF, 0xFF]);
        }

        #[test]
        fn scattered_tears_change_bits_in_any_order() {
            let mut f = SimFlash::new(16 * 1024, 4096, 256);
            f.set_scattered_tears(Some(7));
            // A torn program only clears bits it was asked to clear,
            // anywhere in the range (not just a prefix).
            let data: Vec<u8> = (0..256u32).map(|i| (i * 37) as u8).collect();
            f.set_power_cut(Some(PowerCut { at_op: 0, keep: 0 }));
            assert_eq!(f.program(0, &data), Err(FlashError::PowerLoss));
            let got = f.contents()[..256].to_vec();
            assert!(got.iter().zip(&data).all(|(g, d)| g & d == *d));
            assert!(got[128..].iter().any(|&g| g != 0xFF), "not a prefix");
            assert!(got.iter().zip(&data).any(|(g, d)| g != d));
            assert_eq!(f.overprograms(), 0);
            // A torn erase only sets bits, all over the range.
            f.reboot();
            f.program(4096, &[0; 256]).unwrap();
            f.set_power_cut(Some(PowerCut { at_op: 0, keep: 0 }));
            assert_eq!(f.erase(4096, 4096), Err(FlashError::PowerLoss));
            let s = &f.contents()[4096..8192];
            assert!(s[2048..].iter().any(|&b| b != 0) && s.iter().any(|&b| b != 0xFF));
        }
    }
}
