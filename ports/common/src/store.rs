//! The program store: power-loss-safe install of one bytecode image into
//! the program partition (`docs/design.md`, "Power-loss-safe install";
//! `docs/adr/0010-tethered-protocol-and-install.md`).
//!
//! # Scheme
//!
//! Two image slots (A, B) and two header copies, one per sector
//! ([`crate::layout::FlashPlan`]). A header ([`Header`], 64 bytes) holds a
//! sequence number, what is installed (nothing, or a program: slot,
//! length, CRC-32 and name) and a CRC-32 of the header itself.
//!
//! * **Boot** ([`ProgramStore::open`]) reads both copies, ignores any that
//!   fail their checksum, and tries them newest (highest sequence) first:
//!   a copy saying "nothing installed" selects nothing; a copy naming a
//!   program selects it only if the slot's bytes match the recorded length
//!   and CRC **and** pass the caller's verifier (the bytecode verifier).
//!   Otherwise the next older copy is tried. So boot finds the newest
//!   intact state and never hands out a partial or corrupted image.
//! * **Install** ([`begin`](ProgramStore::begin), [`write`](ProgramStore::write),
//!   [`commit`](ProgramStore::commit)) writes the slot the selected program
//!   does not use (erasing each sector just before it is first written),
//!   reads the slot back to check the CRC, runs the verifier, and only then
//!   writes a header with a higher sequence number into the copy that does
//!   **not** hold the selected header (erase the sector, program 64 bytes).
//!   That page program is the commit point: until it completes, the
//!   selected header and its slot are untouched, so a power cut at any
//!   moment boots the old program; a torn header fails its checksum.
//! * **Uninstall** writes a "nothing installed" header the same way.
//!
//! `tests` cuts the power at every flash operation of an install and an
//! uninstall (and at every byte of the header write), reboots, and checks
//! that the old or the new state comes back, never anything else.
//!
//! The store never writes the selected slot or the selected header, but it
//! does erase the other slot and header sector: callers must drop every
//! mapped slice of those (in practice: stop the VM) before installing.

use crate::crc32::{crc32, Crc32};
use crate::flash::{Flash, FlashError};
use crate::layout::{FlashPlan, Region};

/// Bytes of a header.
pub const HEADER_LEN: usize = 64;
/// Header magic.
pub const HEADER_MAGIC: [u8; 4] = *b"MRPH";
/// Header format version.
pub const HEADER_FORMAT: u32 = 1;
/// Longest program name kept in a header (UTF-8 bytes).
pub const NAME_LEN: usize = 28;

/// A program name (at most [`NAME_LEN`] bytes of UTF-8).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; NAME_LEN],
    len: u8,
}

impl Name {
    /// `s` cut to [`NAME_LEN`] bytes at a character boundary.
    pub fn new(s: &str) -> Name {
        let mut n = s.len().min(NAME_LEN);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        let mut bytes = [0; NAME_LEN];
        bytes[..n].copy_from_slice(&s.as_bytes()[..n]);
        Name {
            bytes,
            len: n as u8,
        }
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("?")
    }
}

#[cfg(any(test, feature = "sim"))]
impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An installed program as a header records it.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub struct Program {
    /// Slot index (0 = A, 1 = B).
    pub slot: u8,
    /// Image length in bytes.
    pub len: u32,
    /// CRC-32 of the image bytes.
    pub crc: u32,
    /// Name (the source file's name).
    pub name: Name,
}

/// A header copy.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub struct Header {
    /// Sequence number: the valid copy with the highest wins.
    pub seq: u32,
    /// The installed program, or `None` after an uninstall.
    pub program: Option<Program>,
}

impl Header {
    /// The on-flash bytes.
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..4].copy_from_slice(&HEADER_MAGIC);
        b[4..8].copy_from_slice(&HEADER_FORMAT.to_le_bytes());
        b[8..12].copy_from_slice(&self.seq.to_le_bytes());
        if let Some(p) = &self.program {
            b[12..16].copy_from_slice(&1u32.to_le_bytes());
            b[16..20].copy_from_slice(&u32::from(p.slot).to_le_bytes());
            b[20..24].copy_from_slice(&p.len.to_le_bytes());
            b[24..28].copy_from_slice(&p.crc.to_le_bytes());
            b[28] = p.name.len;
            b[32..32 + NAME_LEN].copy_from_slice(&p.name.bytes);
        }
        let crc = crc32(&b[..HEADER_LEN - 4]);
        b[HEADER_LEN - 4..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// Parses and checks a header copy against the plan's slot size.
    pub fn decode(b: &[u8; HEADER_LEN], slot_size: u32) -> Option<Header> {
        let word = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        if b[0..4] != HEADER_MAGIC || word(4) != HEADER_FORMAT {
            return None;
        }
        if crc32(&b[..HEADER_LEN - 4]) != word(HEADER_LEN - 4) {
            return None;
        }
        let seq = word(8);
        let program = match word(12) {
            0 => None,
            1 => {
                let slot = word(16);
                let len = word(20);
                let nlen = b[28] as usize;
                if slot > 1 || len == 0 || len > slot_size || nlen > NAME_LEN {
                    return None;
                }
                let mut bytes = [0; NAME_LEN];
                bytes.copy_from_slice(&b[32..32 + NAME_LEN]);
                core::str::from_utf8(&bytes[..nlen]).ok()?;
                Some(Program {
                    slot: slot as u8,
                    len,
                    crc: word(24),
                    name: Name {
                        bytes,
                        len: nlen as u8,
                    },
                })
            }
            _ => return None,
        };
        Some(Header { seq, program })
    }
}

/// Why a store operation failed.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub enum StoreError<E = ()> {
    /// A flash operation failed (the install was abandoned).
    Flash(FlashError),
    /// The image is larger than a slot (the slot size is given).
    TooBig(u32),
    /// An empty image.
    Empty,
    /// [`ProgramStore::write`] or [`ProgramStore::commit`] without
    /// [`ProgramStore::begin`].
    NoInstall,
    /// A chunk that does not continue where the previous one ended.
    OutOfOrder,
    /// A chunk offset that is not a multiple of the page size.
    Misaligned,
    /// Commit before every byte was written.
    Incomplete,
    /// The slot read back does not match the announced CRC.
    CrcMismatch,
    /// The flash is not memory-mapped, so the image cannot run in place.
    NotMapped,
    /// The memory-mapped view still shows other bytes than the slot holds
    /// (a flash cache that kept stale lines, `Flash::mapped_shows`).
    StaleCache,
    /// The verifier rejected the image.
    Rejected(E),
    /// The header sequence number is exhausted (2^32 installs).
    SeqExhausted,
}

impl<E> StoreError<E> {
    /// A short message (the verifier's own error is not included).
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreError::Flash(e) => e.as_str(),
            StoreError::TooBig(_) => "the image is larger than a program slot",
            StoreError::Empty => "the image is empty",
            StoreError::NoInstall => "no install in progress",
            StoreError::OutOfOrder => "image chunk out of order",
            StoreError::Misaligned => "image chunk not page aligned",
            StoreError::Incomplete => "the image was not completely transferred",
            StoreError::CrcMismatch => "the image read back from flash does not match its CRC",
            StoreError::NotMapped => "the flash is not memory-mapped",
            StoreError::StaleCache => "the flash cache still shows the old program: reset the board",
            StoreError::Rejected(_) => "the image failed verification",
            StoreError::SeqExhausted => "header sequence numbers exhausted",
        }
    }
}

impl<E> From<FlashError> for StoreError<E> {
    fn from(e: FlashError) -> Self {
        StoreError::Flash(e)
    }
}

/// An install in progress.
#[derive(Clone, Copy)]
struct Install {
    slot: usize,
    len: u32,
    crc: u32,
    name: Name,
    written: u32,
    erased_to: u32,
}

/// The installed program, header copies and any install in progress.
pub struct ProgramStore {
    plan: FlashPlan,
    copies: [Option<Header>; 2],
    /// The copy that decides the boot state (None: no valid copy did).
    selected_copy: Option<usize>,
    /// The selected program (verified at open or at commit).
    program: Option<Program>,
    install: Option<Install>,
}

impl ProgramStore {
    /// Reads the header copies and selects what to boot (see the module
    /// docs). `verify` is the bytecode verifier; it sees the slot's
    /// memory-mapped bytes. A flash read error counts as an invalid copy.
    pub fn open<F: Flash>(
        flash: &mut F,
        plan: FlashPlan,
        verify: &mut dyn FnMut(&'static [u8]) -> bool,
    ) -> ProgramStore {
        let mut copies = [None, None];
        for (i, c) in copies.iter_mut().enumerate() {
            let mut b = [0u8; HEADER_LEN];
            if flash.read(plan.headers[i].offset, &mut b).is_ok() {
                *c = Header::decode(&b, plan.slots[0].size);
            }
        }
        let mut store = ProgramStore {
            plan,
            copies,
            selected_copy: None,
            program: None,
            install: None,
        };
        let mut order = [0usize, 1];
        if let (Some(a), Some(b)) = (&copies[0], &copies[1]) {
            if b.seq > a.seq {
                order = [1, 0];
            }
        } else if copies[0].is_none() {
            order = [1, 0];
        }
        for i in order {
            let Some(h) = copies[i] else { continue };
            match h.program {
                None => {
                    store.selected_copy = Some(i);
                    break;
                }
                Some(p) => {
                    if slot_matches(flash, &plan, &p) {
                        if let Some(bytes) = flash.mapped(plan.slots[p.slot as usize].offset, p.len)
                        {
                            if verify(bytes) {
                                store.selected_copy = Some(i);
                                store.program = Some(p);
                                break;
                            }
                        }
                    }
                }
            }
        }
        store
    }

    /// The flash plan.
    pub fn plan(&self) -> &FlashPlan {
        &self.plan
    }

    /// The installed (selected, verified) program.
    pub fn installed(&self) -> Option<&Program> {
        self.program.as_ref()
    }

    /// The installed program's bytes, memory-mapped (run them in place).
    pub fn image<F: Flash>(&self, flash: &F) -> Option<&'static [u8]> {
        let p = self.program.as_ref()?;
        flash.mapped(self.plan.slots[p.slot as usize].offset, p.len)
    }

    /// The valid header copies (for diagnostics).
    pub fn copies(&self) -> [Option<Header>; 2] {
        self.copies
    }

    /// The sequence number of the selected header (0 when none).
    pub fn seq(&self) -> u32 {
        self.selected_copy
            .and_then(|i| self.copies[i])
            .map_or(0, |h| h.seq)
    }

    /// Largest image a slot holds.
    pub fn slot_size(&self) -> u32 {
        self.plan.slots[0].size
    }

    /// True while an install is in progress.
    pub fn installing(&self) -> bool {
        self.install.is_some()
    }

    /// The slot an install writes: the one the selected program does not
    /// use.
    fn spare_slot(&self) -> usize {
        match &self.program {
            Some(p) => 1 - p.slot as usize,
            None => 0,
        }
    }

    /// The header copy the next header goes to: the one that does not
    /// decide the boot state.
    fn target_copy(&self) -> usize {
        match self.selected_copy {
            Some(i) => 1 - i,
            None => 0,
        }
    }

    fn next_seq<E>(&self) -> Result<u32, StoreError<E>> {
        let max = self
            .copies
            .iter()
            .flatten()
            .map(|h| h.seq)
            .max()
            .unwrap_or(0);
        max.checked_add(1).ok_or(StoreError::SeqExhausted)
    }

    /// Starts installing an image of `len` bytes with CRC-32 `crc`. Writes
    /// nothing yet; an install already in progress is abandoned.
    pub fn begin<E>(&mut self, len: u32, crc: u32, name: &str) -> Result<(), StoreError<E>> {
        self.install = None;
        if len == 0 {
            return Err(StoreError::Empty);
        }
        if len > self.slot_size() {
            return Err(StoreError::TooBig(self.slot_size()));
        }
        self.next_seq::<E>()?;
        self.install = Some(Install {
            slot: self.spare_slot(),
            len,
            crc,
            name: Name::new(name),
            written: 0,
            erased_to: 0,
        });
        Ok(())
    }

    /// Writes the next chunk at `offset` (page aligned, continuing where
    /// the last chunk ended; a repeat of bytes already written is
    /// accepted and ignored). Erases each sector just before its first
    /// byte is written. Any error abandons the install.
    pub fn write<F: Flash, E>(
        &mut self,
        flash: &mut F,
        offset: u32,
        data: &[u8],
    ) -> Result<(), StoreError<E>> {
        let r = self.write_inner(flash, offset, data);
        if r.is_err() {
            self.install = None;
        }
        r
    }

    fn write_inner<F: Flash, E>(
        &mut self,
        flash: &mut F,
        offset: u32,
        data: &[u8],
    ) -> Result<(), StoreError<E>> {
        let plan = self.plan;
        let st = self.install.as_mut().ok_or(StoreError::NoInstall)?;
        let len = data.len() as u32;
        if offset < st.written && offset.saturating_add(len) <= st.written {
            return Ok(());
        }
        if offset != st.written {
            return Err(StoreError::OutOfOrder);
        }
        if !offset.is_multiple_of(plan.page) {
            return Err(StoreError::Misaligned);
        }
        if len > st.len - st.written {
            return Err(StoreError::TooBig(st.len));
        }
        let slot = plan.slots[st.slot];
        let mut done = 0u32;
        while done < len {
            let at = offset + done;
            let n = (plan.page - at % plan.page).min(len - done);
            while st.erased_to < at + n {
                flash.erase(slot.offset + st.erased_to, plan.sector)?;
                st.erased_to += plan.sector;
            }
            flash.program(slot.offset + at, &data[done as usize..(done + n) as usize])?;
            done += n;
        }
        st.written += len;
        Ok(())
    }

    /// Finishes the install: checks length and CRC of the slot as read back,
    /// runs `verify` on its mapped bytes, then writes the new header (the
    /// commit point). On success the new program is the installed one.
    pub fn commit<F: Flash, E>(
        &mut self,
        flash: &mut F,
        verify: impl FnOnce(&'static [u8]) -> Result<(), E>,
    ) -> Result<Program, StoreError<E>> {
        let st = self.install.take().ok_or(StoreError::NoInstall)?;
        if st.written != st.len {
            return Err(StoreError::Incomplete);
        }
        let p = Program {
            slot: st.slot as u8,
            len: st.len,
            crc: st.crc,
            name: st.name,
        };
        if !slot_matches(flash, &self.plan, &p) {
            return Err(StoreError::CrcMismatch);
        }
        let bytes = flash
            .mapped(self.plan.slots[st.slot].offset, st.len)
            .ok_or(StoreError::NotMapped)?;
        if !flash.mapped_shows(self.plan.slots[st.slot].offset, st.len, st.crc) {
            return Err(StoreError::StaleCache);
        }
        verify(bytes).map_err(StoreError::Rejected)?;
        self.write_header(
            flash,
            Header {
                seq: self.next_seq::<E>()?,
                program: Some(p),
            },
        )?;
        self.program = Some(p);
        Ok(p)
    }

    /// Abandons an install in progress (nothing on flash changes state).
    pub fn abort(&mut self) {
        self.install = None;
    }

    /// Removes the installed program (writes a "nothing installed"
    /// header). Does nothing when nothing is installed.
    pub fn uninstall<F: Flash>(&mut self, flash: &mut F) -> Result<(), StoreError> {
        self.install = None;
        if self.program.is_none() {
            return Ok(());
        }
        let seq = self.next_seq()?;
        self.write_header(flash, Header { seq, program: None })?;
        self.program = None;
        Ok(())
    }

    fn write_header<F: Flash, E>(&mut self, flash: &mut F, h: Header) -> Result<(), StoreError<E>> {
        let target = self.target_copy();
        let region: Region = self.plan.headers[target];
        // The copy is gone the moment its sector is erased.
        self.copies[target] = None;
        flash.erase(region.offset, region.size)?;
        let bytes = h.encode();
        flash.program(region.offset, &bytes)?;
        let mut back = [0u8; HEADER_LEN];
        flash.read(region.offset, &mut back)?;
        if back != bytes {
            return Err(StoreError::Flash(FlashError::Device));
        }
        self.copies[target] = Some(h);
        self.selected_copy = Some(target);
        Ok(())
    }
}

/// True when the slot's first `p.len` bytes have CRC `p.crc` (read through
/// the flash, in small chunks).
fn slot_matches<F: Flash>(flash: &mut F, plan: &FlashPlan, p: &Program) -> bool {
    let slot = plan.slots[p.slot as usize];
    if p.len > slot.size {
        return false;
    }
    let mut c = Crc32::new();
    let mut buf = [0u8; 128];
    let mut off = 0u32;
    while off < p.len {
        let n = (p.len - off).min(buf.len() as u32);
        if flash
            .read(slot.offset + off, &mut buf[..n as usize])
            .is_err()
        {
            return false;
        }
        c.update(&buf[..n as usize]);
        off += n;
    }
    c.finish() == p.crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::{PowerCut, SimFlash, SimOp};
    use std::string::String;
    use std::vec::Vec;

    /// A small plan so thousands of reboots stay cheap: 4 KiB sectors and
    /// blocks, 32 KiB slots.
    const PLAN: FlashPlan = FlashPlan::new(96 * 1024, 4096, 32 * 1024, 4096, 4096, 4096, 256);
    const _: () = PLAN.validate();

    /// A real bytecode image of a program printing `lines` lines.
    fn image(tag: &str, lines: usize) -> Vec<u8> {
        let mut src = String::new();
        for i in 0..lines {
            src.push_str(&std::format!("say \"{tag} line {i} of a test program\";\n"));
        }
        let mut env = compiler::Env::new();
        env.add("&say");
        let opts = compiler::CompileOptions {
            source_name: String::from(tag),
            kind: compiler::UnitKind::Program,
            ..Default::default()
        };
        compiler::compile_str(&src, &env, &opts, None).unwrap_or_else(|e| panic!("{}", e.render()))
    }

    fn verifier(b: &'static [u8]) -> bool {
        bytecode::Image::from_bytes(b).is_ok()
    }

    fn open(f: &mut SimFlash) -> ProgramStore {
        ProgramStore::open(f, PLAN, &mut verifier)
    }

    fn install(
        f: &mut SimFlash,
        store: &mut ProgramStore,
        img: &[u8],
        name: &str,
    ) -> Result<Program, StoreError<()>> {
        store.begin(img.len() as u32, crc32(img), name)?;
        for (i, chunk) in img.chunks(256).enumerate() {
            store.write(f, (i * 256) as u32, chunk)?;
        }
        store.commit(f, |b| if verifier(b) { Ok(()) } else { Err(()) })
    }

    /// What booted, as (name, bytes).
    fn booted(f: &mut SimFlash) -> Option<(String, Vec<u8>)> {
        let s = open(f);
        let p = s.installed()?;
        Some((String::from(p.name.as_str()), s.image(f).unwrap().to_vec()))
    }

    #[test]
    fn header_round_trip_and_rejection() {
        let h = Header {
            seq: 7,
            program: Some(Program {
                slot: 1,
                len: 100,
                crc: 5,
                name: Name::new("blink.raku"),
            }),
        };
        let b = h.encode();
        assert_eq!(Header::decode(&b, 4096), Some(h));
        assert_eq!(Header::decode(&b, 99), None, "longer than a slot");
        for i in 0..HEADER_LEN {
            let mut c = b;
            c[i] ^= 0x10;
            assert_eq!(Header::decode(&c, 4096), None, "byte {i}");
        }
        let empty = Header {
            seq: 1,
            program: None,
        };
        assert_eq!(Header::decode(&empty.encode(), 4096), Some(empty));
        assert_eq!(Header::decode(&[0xFF; HEADER_LEN], 4096), None);
        assert_eq!(Name::new("ééééééééééééééééé").as_str().len(), 28);
    }

    #[test]
    fn install_switch_uninstall() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        assert!(booted(&mut f).is_none());
        let a = image("a", 3);
        let b = image("b", 300);
        assert!(b.len() > 3 * 4096, "b spans several sectors");
        let mut s = open(&mut f);
        let p = install(&mut f, &mut s, &a, "a.raku").unwrap();
        assert_eq!(p.slot, 0);
        assert_eq!(booted(&mut f), Some((String::from("a.raku"), a.clone())));
        let mut s = open(&mut f);
        assert_eq!(s.seq(), 1);
        let p = install(&mut f, &mut s, &b, "b.raku").unwrap();
        assert_eq!(p.slot, 1);
        assert_eq!(booted(&mut f), Some((String::from("b.raku"), b.clone())));
        // Back to slot A, overwriting a.
        let mut s = open(&mut f);
        install(&mut f, &mut s, &a, "a2.raku").unwrap();
        assert_eq!(booted(&mut f).unwrap().0, "a2.raku");
        let mut s = open(&mut f);
        s.uninstall(&mut f).unwrap();
        assert!(s.installed().is_none());
        assert!(booted(&mut f).is_none());
        let mut s = open(&mut f);
        s.uninstall(&mut f).unwrap();
        install(&mut f, &mut s, &b, "b.raku").unwrap();
        assert_eq!(booted(&mut f).unwrap().0, "b.raku");
        assert_eq!(f.overprograms(), 0, "never programs unerased bytes");
    }

    /// A flash whose mapped view never shows what was written (a cache
    /// that kept stale lines, ADR 0018 D6).
    struct StaleView(SimFlash);

    impl Flash for StaleView {
        fn sector_size(&self) -> u32 {
            self.0.sector_size()
        }
        fn page_size(&self) -> u32 {
            self.0.page_size()
        }
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
            self.0.read(offset, buf)
        }
        fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
            self.0.erase(offset, len)
        }
        fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
            self.0.program(offset, data)
        }
        fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
            self.0.mapped(offset, len)
        }
        fn mapped_shows(&self, _offset: u32, _len: u32, _crc: u32) -> bool {
            false
        }
    }

    /// A stale cache refuses the install before its header is written:
    /// the old program stays installed.
    #[test]
    fn a_stale_mapped_view_refuses_the_commit() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let a = image("a", 3);
        let mut s = open(&mut f);
        install(&mut f, &mut s, &a, "a").unwrap();
        let mut stale = StaleView(f);
        let mut s = ProgramStore::open(&mut stale, PLAN, &mut verifier);
        let b = image("b", 4);
        s.begin::<()>(b.len() as u32, crc32(&b), "b").unwrap();
        for (i, c) in b.chunks(256).enumerate() {
            s.write::<_, ()>(&mut stale, (i * 256) as u32, c).unwrap();
        }
        let r = s.commit(&mut stale, |_| Ok::<(), ()>(()));
        assert_eq!(r, Err(StoreError::StaleCache));
        assert_eq!(
            StoreError::<()>::StaleCache.as_str(),
            "the flash cache still shows the old program: reset the board"
        );
        let mut f = stale.0;
        assert_eq!(booted(&mut f), Some((String::from("a"), a)));
    }

    #[test]
    fn rejects_bad_installs_without_changing_state() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let a = image("a", 3);
        let mut s = open(&mut f);
        install(&mut f, &mut s, &a, "a").unwrap();
        let before = f.snapshot();
        // Wrong CRC.
        let mut s = open(&mut f);
        s.begin::<()>(a.len() as u32, crc32(&a) ^ 1, "x").unwrap();
        for (i, c) in a.chunks(256).enumerate() {
            s.write::<_, ()>(&mut f, (i * 256) as u32, c).unwrap();
        }
        assert_eq!(
            s.commit(&mut f, |_| Ok::<(), ()>(())),
            Err(StoreError::CrcMismatch)
        );
        // A corrupted image with a matching transport CRC: the verifier
        // (the image's own checksum) rejects it.
        let mut bad = a.clone();
        let n = bad.len();
        bad[n - 5] ^= 0x40;
        assert_eq!(
            install(&mut f, &mut s, &bad, "bad"),
            Err(StoreError::Rejected(()))
        );
        // Out of order, misaligned, too big, incomplete.
        s.begin::<()>(a.len() as u32, crc32(&a), "x").unwrap();
        assert_eq!(
            s.write::<_, ()>(&mut f, 256, &a[..10]),
            Err(StoreError::OutOfOrder)
        );
        s.begin::<()>(a.len() as u32, crc32(&a), "x").unwrap();
        s.write::<_, ()>(&mut f, 0, &a[..10]).unwrap();
        assert_eq!(
            s.write::<_, ()>(&mut f, 10, &a[10..20]),
            Err(StoreError::Misaligned)
        );
        assert_eq!(
            s.begin::<()>(PLAN.slots[0].size + 1, 0, "x"),
            Err(StoreError::TooBig(PLAN.slots[0].size))
        );
        s.begin::<()>(a.len() as u32, crc32(&a), "x").unwrap();
        assert_eq!(
            s.commit(&mut f, |_| Ok::<(), ()>(())),
            Err(StoreError::Incomplete)
        );
        assert_eq!(
            s.commit(&mut f, |_| Ok::<(), ()>(())),
            Err(StoreError::NoInstall)
        );
        // The installed program is untouched (only the spare slot changed).
        assert_eq!(booted(&mut f), Some((String::from("a"), a.clone())));
        let after = f.snapshot();
        let slot_a = PLAN.slots[0];
        let r = slot_a.offset as usize..slot_a.end() as usize;
        assert_eq!(before[r.clone()], after[r]);
    }

    /// Cuts the power at every flash operation of `action` (at several
    /// points inside erases and page programs, and at every byte of a
    /// header program), reboots, and checks the booted state is `old` or
    /// `new` (exactly `old` while the header write has not started).
    fn power_cut_everywhere(
        f: &mut SimFlash,
        old: Option<(String, Vec<u8>)>,
        new: Option<(String, Vec<u8>)>,
        action: &dyn Fn(&mut SimFlash) -> Result<(), ()>,
    ) -> usize {
        let snap = f.snapshot();
        // Dry run: count and classify the operations.
        f.reboot();
        action(f).expect("the action succeeds without a power cut");
        let ops: Vec<_> = f.ops().to_vec();
        let header_ops: Vec<usize> = ops
            .iter()
            .enumerate()
            .filter(|(_, op)| {
                let off = match **op {
                    SimOp::Erase { offset, .. } | SimOp::Program { offset, .. } => offset,
                };
                PLAN.headers.iter().any(|h| h.contains(off, 1))
            })
            .map(|(i, _)| i)
            .collect();
        let first_header_op = header_ops[0];
        assert_eq!(booted(f), new, "the action itself works");
        let mut runs = 0;
        for (i, op) in ops.iter().enumerate() {
            let keeps: Vec<u32> = match *op {
                SimOp::Erase { len, .. } => std::vec![0, 1, 63, 64, 100, len / 2, len - 1],
                SimOp::Program { len, .. } if header_ops.contains(&i) => (0..=len).collect(),
                SimOp::Program { len, .. } => std::vec![0, 1, len / 2, len - 1],
            };
            for keep in keeps {
                f.restore(&snap);
                f.set_power_cut(Some(PowerCut {
                    at_op: i as u32,
                    keep,
                }));
                assert!(
                    action(f).is_err(),
                    "op {i} keep {keep}: the cut must surface as an error"
                );
                assert!(f.is_dead());
                f.reboot();
                let got = booted(f);
                if i < first_header_op {
                    assert_eq!(
                        got, old,
                        "op {i} keep {keep}: before the header write the old state boots"
                    );
                } else {
                    assert!(
                        got == old || got == new,
                        "op {i} keep {keep}: booted {got:?}"
                    );
                }
                // The store recovers: a full install now succeeds.
                if let Some((name, img)) = &new {
                    let mut s = open(f);
                    install(f, &mut s, img, name).unwrap();
                    assert_eq!(booted(f).as_ref(), Some(&(name.clone(), img.clone())));
                }
                assert_eq!(f.overprograms(), 0);
                runs += 1;
            }
        }
        f.restore(&snap);
        runs
    }

    /// Like [`power_cut_everywhere`], with tears in no particular order
    /// ([`SimFlash::set_scattered_tears`], several seeds per operation), and
    /// a second cut at every operation of the recovery install that
    /// follows the first (the board loses power again while the host
    /// retries). After every reboot the board boots the state it booted
    /// before the cut or the new one, never anything else, and a final
    /// install always succeeds.
    fn scattered_cuts_with_double_faults(
        f: &mut SimFlash,
        old: Option<(String, Vec<u8>)>,
        new: (String, Vec<u8>),
        action: &dyn Fn(&mut SimFlash) -> Result<(), ()>,
        seeds: u64,
    ) -> usize {
        let snap = f.snapshot();
        f.reboot();
        action(f).expect("the action succeeds without a power cut");
        let nops = f.ops().len();
        let want_new = Some(new.clone());
        let mut runs = 0;
        for i in 0..nops {
            for seed in 0..seeds {
                f.restore(&snap);
                f.set_scattered_tears(Some(seed * 7919 + i as u64));
                f.set_power_cut(Some(PowerCut {
                    at_op: i as u32,
                    keep: 0,
                }));
                assert!(action(f).is_err(), "op {i} seed {seed}");
                f.reboot();
                let first = booted(f);
                assert!(
                    first == old || first == want_new,
                    "op {i} seed {seed}: booted {first:?}"
                );
                // The second cut, at every operation of the recovery.
                let after_first = f.snapshot();
                for j in 0.. {
                    f.restore(&after_first);
                    f.set_power_cut(Some(PowerCut { at_op: j, keep: 0 }));
                    let mut s = open(f);
                    let done = install(f, &mut s, &new.1, &new.0).is_ok();
                    f.reboot();
                    let second = booted(f);
                    assert!(
                        second == first || second == want_new,
                        "op {i} seed {seed}, recovery op {j}: booted {second:?}"
                    );
                    runs += 1;
                    if done {
                        assert_eq!(second, want_new);
                        break;
                    }
                }
                // And a clean install after the double fault works.
                let mut s = open(f);
                install(f, &mut s, &new.1, &new.0).unwrap();
                assert_eq!(booted(f), want_new);
                assert_eq!(f.overprograms(), 0, "op {i} seed {seed}");
            }
        }
        f.set_scattered_tears(None);
        f.restore(&snap);
        runs
    }

    #[test]
    fn scattered_tears_and_double_faults_during_installs() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let first = image("first", 40);
        let runs = scattered_cuts_with_double_faults(
            &mut f,
            None,
            (String::from("first"), first.clone()),
            &install_action(first.clone(), "first"),
            3,
        );
        assert!(runs > 100, "{runs}");
        // Over a 2-program history (both header copies valid, the spare
        // slot holding an older program).
        let old = image("old", 5);
        let mut s = open(&mut f);
        install(&mut f, &mut s, &image("older", 7), "older").unwrap();
        let mut s = open(&mut f);
        install(&mut f, &mut s, &old, "old").unwrap();
        let new = image("new", 120);
        scattered_cuts_with_double_faults(
            &mut f,
            Some((String::from("old"), old)),
            (String::from("new"), new.clone()),
            &install_action(new, "new"),
            3,
        );
    }

    #[test]
    fn scattered_tears_during_uninstall() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let old = image("old", 5);
        for _ in 0..2 {
            let mut s = open(&mut f);
            install(&mut f, &mut s, &old, "old").unwrap();
        }
        let snap = f.snapshot();
        let uninstall = |f: &mut SimFlash| {
            let mut s = open(f);
            s.uninstall(f).map_err(|_| ())
        };
        f.reboot();
        uninstall(&mut f).unwrap();
        let n = f.ops().len();
        for i in 0..n {
            for seed in 0..16 {
                f.restore(&snap);
                f.set_scattered_tears(Some(seed));
                f.set_power_cut(Some(PowerCut {
                    at_op: i as u32,
                    keep: 0,
                }));
                assert!(uninstall(&mut f).is_err());
                f.reboot();
                let got = booted(&mut f);
                assert!(got.is_none() || got == Some((String::from("old"), old.clone())));
            }
        }
    }

    fn install_action(
        img: Vec<u8>,
        name: &'static str,
    ) -> impl Fn(&mut SimFlash) -> Result<(), ()> {
        move |f: &mut SimFlash| {
            let mut s = open(f);
            install(f, &mut s, &img, name).map(|_| ()).map_err(|_| ())
        }
    }

    #[test]
    fn power_loss_during_first_install() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let new = image("new", 40);
        let runs = power_cut_everywhere(
            &mut f,
            None,
            Some((String::from("new"), new.clone())),
            &install_action(new, "new"),
        );
        assert!(runs > 100);
    }

    #[test]
    fn power_loss_during_install_over_a_program() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let old = image("old", 5);
        let new = image("new", 200);
        // History: both header copies valid, the spare slot holds an
        // older program, the selected copy is copy 1.
        let mut s = open(&mut f);
        install(&mut f, &mut s, &image("older", 7), "older").unwrap();
        let mut s = open(&mut f);
        install(&mut f, &mut s, &old, "old").unwrap();
        let s = open(&mut f);
        assert!(s.copies()[0].is_some() && s.copies()[1].is_some());
        power_cut_everywhere(
            &mut f,
            Some((String::from("old"), old)),
            Some((String::from("new"), new.clone())),
            &install_action(new, "new"),
        );
    }

    #[test]
    fn power_loss_during_uninstall() {
        let mut f = SimFlash::new(PLAN.flash_size, 4096, 256);
        let old = image("old", 5);
        let mut s = open(&mut f);
        install(&mut f, &mut s, &old, "old").unwrap();
        let mut s = open(&mut f);
        install(&mut f, &mut s, &old, "old").unwrap();
        let snap = f.snapshot();
        f.reboot();
        let uninstall = |f: &mut SimFlash| {
            let mut s = open(f);
            s.uninstall(f).map_err(|_| ())
        };
        uninstall(&mut f).unwrap();
        assert!(booted(&mut f).is_none());
        let n = f.ops().len();
        for i in 0..n {
            for keep in 0..=HEADER_LEN as u32 {
                f.restore(&snap);
                f.set_power_cut(Some(PowerCut {
                    at_op: i as u32,
                    keep,
                }));
                assert!(uninstall(&mut f).is_err());
                f.reboot();
                let got = booted(&mut f);
                assert!(got.is_none() || got == Some((String::from("old"), old.clone())));
            }
        }
    }

    #[test]
    fn a_partially_written_slot_never_verifies() {
        // Every prefix of an image, and an image with any one page still
        // erased, fails the bytecode verifier (its checksum).
        let img = image("p", 60);
        for n in (0..img.len()).step_by(7) {
            let mut v = img[..n].to_vec();
            v.resize(img.len(), 0xFF);
            assert!(bytecode::Image::from_bytes(&v).is_err(), "prefix {n}");
            assert!(
                bytecode::Image::from_bytes(&img[..n]).is_err(),
                "truncated {n}"
            );
        }
        for page in 0..img.len().div_ceil(256) {
            let mut v = img.clone();
            for b in v.iter_mut().skip(page * 256).take(256) {
                *b = 0xFF;
            }
            assert!(
                bytecode::Image::from_bytes(&v).is_err(),
                "page {page} erased"
            );
        }
    }
}
