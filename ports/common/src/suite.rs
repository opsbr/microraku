//! The program suite: a flat, position-independent bundle of bytecode images
//! plus the output each program must produce, as a port finds it in its
//! program partition.
//!
//! Tier 1 (`ports/qemu`) loads a suite next to the firmware and runs every
//! program in it, comparing the output on the device with the output the
//! host produced from the *same* images (docs/adr/0006-ports-and-runners.md,
//! "Program suites"). The images are executed in place: [`Entry::image`]
//! borrows straight from the suite bytes, which on a board are XIP flash.
//!
//! The reader ([`Suite::parse`]) needs neither `alloc` nor `core::fmt` and
//! checks every offset, so a corrupt or missing suite is an error, never an
//! out-of-bounds read. The images themselves are verified separately by
//! `bytecode::Image::from_bytes` before they run. The writer
//! ([`SuiteBuilder`]) runs on the host, in the suite crate's build script.
//!
//! # Format (version 2)
//!
//! All integers are little-endian `u32`; every blob starts 16-byte aligned.
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | magic `MRSU` |
//! | 4 | format version ([`VERSION`]) |
//! | 8 | total length in bytes, header included |
//! | 12 | number of entries |
//! | 16 | entries, [`ENTRY_WORDS`] words each |
//!
//! An entry is `kind, flags, exit_status, event_queue`, then an offset and a
//! length for each of `name`, `key`, `image`, `expect`, `stimuli` and
//! `pins`, offsets relative to the start of the suite. `name` (the TAP description, e.g.
//! `t/qemu/hello.raku`) and `key` (the metrics key, e.g. `hello`) are UTF-8.
//! A [`Kind::Prelude`] entry's image is the prelude bundle (concatenated
//! images, loaded in order into every VM before a program runs); a
//! [`Kind::Program`] entry's image is one program image, `expect` its
//! expected standard output and `exit_status` its expected exit status.
//! `stimuli` is the program's event script and `pins` the pin writes the
//! host made, both tables of [`crate::timeline`] records (empty when the
//! program has no script or writes no pin); `event_queue` is the event
//! queue capacity it runs with (`microraku --event-queue N`; 0 = the
//! port's default).
//!
//! Version 2 (2026-12-02) added `event_queue` (a reserved word in version
//! 1), `stimuli` and `pins`.

use alloc::vec::Vec;

use crate::timeline::{PinWrite, Stimulus, Table};

/// `MRSU`: microraku suite.
pub const MAGIC: u32 = u32::from_le_bytes(*b"MRSU");
/// Format version written by [`SuiteBuilder`] and accepted by [`Suite::parse`].
pub const VERSION: u32 = 2;
/// Header size in bytes.
pub const HEADER_BYTES: usize = 16;
/// Words per entry.
pub const ENTRY_WORDS: usize = 16;
/// Entry size in bytes.
pub const ENTRY_BYTES: usize = ENTRY_WORDS * 4;
/// Alignment of every blob (name, key, image, expected output, tables).
pub const BLOB_ALIGN: usize = 16;

/// [`Entry::flags`]: echo the program's output into the TAP stream as
/// comments, even when it matches.
pub const FLAG_ECHO: u32 = 1;
/// [`Entry::flags`]: report the program's instruction count as a
/// `# icount <key> <n>` ratchet metric (`budgets.toml [qemu]`).
pub const FLAG_ICOUNT: u32 = 2;
/// [`Entry::flags`], for the runner's self-test only: the board fires every
/// alarm late, so the program must fail the punctuality check
/// ([`crate::timeline::Punctuality`]). Added 2026-12-02 without a format
/// version change: older readers ignore unknown flag bits.
pub const FLAG_LATE_ALARM: u32 = 4;
/// [`Entry::flags`]: report the GC heap the program left in use above the
/// booted VM's as a `# icount <key>-heap-added <n>` ratchet metric (a
/// table that lives in the image adds 0 B, ADR 0016 D10). Added
/// 2026-12-03, as `FLAG_LATE_ALARM`: older readers ignore it.
pub const FLAG_HEAP: u32 = 8;

/// What an entry holds.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Kind {
    /// The prelude bundle, loaded into every VM before each program.
    Prelude,
    /// A program to run and check.
    Program,
}

impl Kind {
    const fn code(self) -> u32 {
        match self {
            Kind::Prelude => 0,
            Kind::Program => 1,
        }
    }

    const fn from_code(code: u32) -> Option<Kind> {
        match code {
            0 => Some(Kind::Prelude),
            1 => Some(Kind::Program),
            _ => None,
        }
    }
}

/// Why a suite was rejected.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum SuiteError {
    /// No suite: the magic number is missing (nothing was loaded).
    Missing,
    /// A suite of another format version.
    Version,
    /// The header or an entry points outside the suite, or the suite is
    /// longer than the region holding it.
    Bounds,
    /// An entry has an unknown kind.
    Kind,
    /// A name or key is not UTF-8.
    Utf8,
    /// A stimulus or pin-write table is not whole, valid records.
    Table,
}

impl SuiteError {
    /// A one-line description for TAP diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            SuiteError::Missing => "no program suite loaded (magic MRSU not found)",
            SuiteError::Version => "program suite has an unsupported format version",
            SuiteError::Bounds => "program suite is truncated or has an entry out of bounds",
            SuiteError::Kind => "program suite has an entry of unknown kind",
            SuiteError::Utf8 => "program suite has a name that is not UTF-8",
            SuiteError::Table => "program suite has a malformed stimulus or pin-write table",
        }
    }
}

/// One entry of a parsed suite. Every slice borrows from the suite bytes.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    /// Prelude bundle or program.
    pub kind: Kind,
    /// `FLAG_*` bits.
    pub flags: u32,
    /// Expected exit status (0 = success, 1 = uncaught exception, or the
    /// value passed to `exit`).
    pub exit_status: i32,
    /// TAP description, e.g. `t/qemu/hello.raku`.
    pub name: &'a str,
    /// Metrics key, e.g. `hello`.
    pub key: &'a str,
    /// The bytecode image(s), in place.
    pub image: &'a [u8],
    /// Expected standard output.
    pub expect: &'a [u8],
    /// Event queue capacity to run with (0: the port's default).
    pub event_queue: u32,
    /// The event script, as [`Stimulus`] records in time order.
    pub stimuli: Table<'a>,
    /// The host's pin writes, as [`PinWrite`] records.
    pub pins: Table<'a>,
}

impl Entry<'_> {
    /// True when `flag` (a `FLAG_*` bit) is set.
    pub const fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

/// A validated suite.
#[derive(Clone, Copy)]
pub struct Suite<'a> {
    bytes: &'a [u8],
    count: usize,
}

fn word(bytes: &[u8], off: usize) -> Option<u32> {
    let b = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn blob(bytes: &[u8], off: u32, len: u32) -> Result<&[u8], SuiteError> {
    let off = off as usize;
    let end = off.checked_add(len as usize).ok_or(SuiteError::Bounds)?;
    bytes.get(off..end).ok_or(SuiteError::Bounds)
}

impl<'a> Suite<'a> {
    /// Parses the suite at the start of `region` (which may be longer than
    /// the suite, e.g. a whole flash partition) and validates every entry.
    pub fn parse(region: &'a [u8]) -> Result<Suite<'a>, SuiteError> {
        if word(region, 0) != Some(MAGIC) {
            return Err(SuiteError::Missing);
        }
        if word(region, 4) != Some(VERSION) {
            return Err(SuiteError::Version);
        }
        let total = word(region, 8).ok_or(SuiteError::Bounds)? as usize;
        let count = word(region, 12).ok_or(SuiteError::Bounds)? as usize;
        if total < HEADER_BYTES || total > region.len() {
            return Err(SuiteError::Bounds);
        }
        let bytes = &region[..total];
        let table = count
            .checked_mul(ENTRY_BYTES)
            .and_then(|t| t.checked_add(HEADER_BYTES))
            .ok_or(SuiteError::Bounds)?;
        if table > total {
            return Err(SuiteError::Bounds);
        }
        let suite = Suite { bytes, count };
        for i in 0..count {
            suite.try_entry(i)?;
        }
        Ok(suite)
    }

    fn try_entry(&self, i: usize) -> Result<Entry<'a>, SuiteError> {
        let base = HEADER_BYTES + i * ENTRY_BYTES;
        let w = |k: usize| word(self.bytes, base + 4 * k).ok_or(SuiteError::Bounds);
        let kind = Kind::from_code(w(0)?).ok_or(SuiteError::Kind)?;
        let text = |off, len| {
            core::str::from_utf8(blob(self.bytes, off, len)?).map_err(|_| SuiteError::Utf8)
        };
        Ok(Entry {
            kind,
            flags: w(1)?,
            // A bit-for-bit reinterpretation: the writer stores an i32.
            exit_status: w(2)? as i32,
            name: text(w(4)?, w(5)?)?,
            key: text(w(6)?, w(7)?)?,
            image: blob(self.bytes, w(8)?, w(9)?)?,
            expect: blob(self.bytes, w(10)?, w(11)?)?,
            event_queue: w(3)?,
            stimuli: Table::new(blob(self.bytes, w(12)?, w(13)?)?, Stimulus::decode)
                .ok_or(SuiteError::Table)?,
            pins: Table::new(blob(self.bytes, w(14)?, w(15)?)?, PinWrite::decode)
                .ok_or(SuiteError::Table)?,
        })
    }

    /// Number of entries.
    pub const fn len(&self) -> usize {
        self.count
    }

    /// True when the suite has no entries.
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Total size in bytes.
    pub const fn size(&self) -> usize {
        self.bytes.len()
    }

    /// Entry `i`. [`Suite::parse`] validated every entry, so this cannot
    /// fail for `i < len()`.
    pub fn entry(&self, i: usize) -> Option<Entry<'a>> {
        if i >= self.count {
            return None;
        }
        self.try_entry(i).ok()
    }

    /// Every entry, in order.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'a>> + '_ {
        (0..self.count).filter_map(|i| self.entry(i))
    }

    /// The entries of one kind, in order.
    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = Entry<'a>> + '_ {
        self.entries().filter(move |e| e.kind == kind)
    }
}

/// A program to add with [`SuiteBuilder::program`].
pub struct Program<'a> {
    /// TAP description.
    pub name: &'a str,
    /// Metrics key.
    pub key: &'a str,
    /// `FLAG_*` bits.
    pub flags: u32,
    /// The compiled program image.
    pub image: &'a [u8],
    /// Expected standard output.
    pub expect: &'a [u8],
    /// Expected exit status.
    pub exit_status: i32,
    /// Event queue capacity (0: the port's default).
    pub event_queue: u32,
    /// The event script: [`Stimulus`] records (`Stimulus::encode`).
    pub stimuli: &'a [u8],
    /// The host's pin writes: [`PinWrite`] records (`PinWrite::encode`).
    pub pins: &'a [u8],
}

struct Pending {
    kind: Kind,
    flags: u32,
    exit_status: i32,
    event_queue: u32,
    blobs: [Vec<u8>; 6],
}

/// Assembles a suite (host side).
///
/// ```
/// use port_common::suite::{Kind, Program, Suite, SuiteBuilder};
///
/// let mut b = SuiteBuilder::new();
/// b.prelude("prelude.mrbc", b"PRELUDE!");
/// b.program(&Program {
///     name: "t/qemu/hello.raku",
///     key: "hello",
///     flags: 0,
///     image: b"IMAGE...",
///     expect: b"hello\n",
///     exit_status: 0,
///     event_queue: 0,
///     stimuli: &[],
///     pins: &[],
/// });
/// let bytes = b.finish();
/// let Ok(suite) = Suite::parse(&bytes) else { panic!("bad suite") };
/// let prog = suite.of_kind(Kind::Program).next().unwrap();
/// assert_eq!((prog.key, prog.expect), ("hello", &b"hello\n"[..]));
/// ```
#[derive(Default)]
pub struct SuiteBuilder {
    entries: Vec<Pending>,
}

impl SuiteBuilder {
    /// An empty suite.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the prelude bundle (concatenated images, loaded in order).
    pub fn prelude(&mut self, name: &str, bundle: &[u8]) -> &mut Self {
        self.entries.push(Pending {
            kind: Kind::Prelude,
            flags: 0,
            exit_status: 0,
            event_queue: 0,
            blobs: [
                name.into(),
                name.into(),
                bundle.into(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
        });
        self
    }

    /// Adds a program.
    pub fn program(&mut self, p: &Program<'_>) -> &mut Self {
        self.entries.push(Pending {
            kind: Kind::Program,
            flags: p.flags,
            exit_status: p.exit_status,
            event_queue: p.event_queue,
            blobs: [
                p.name.into(),
                p.key.into(),
                p.image.into(),
                p.expect.into(),
                p.stimuli.into(),
                p.pins.into(),
            ],
        });
        self
    }

    /// The suite bytes.
    ///
    /// # Panics
    ///
    /// If the suite would exceed 4 GiB (offsets are `u32`).
    pub fn finish(&self) -> Vec<u8> {
        fn align(v: &mut Vec<u8>) {
            while !v.len().is_multiple_of(BLOB_ALIGN) {
                v.push(0);
            }
        }
        fn put(v: &mut [u8], at: usize, value: u32) {
            v[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        fn u32_of(n: usize) -> u32 {
            u32::try_from(n).expect("suite larger than 4 GiB")
        }
        let mut out = alloc::vec![0u8; HEADER_BYTES + self.entries.len() * ENTRY_BYTES];
        put(&mut out, 0, MAGIC);
        put(&mut out, 4, VERSION);
        put(&mut out, 12, u32_of(self.entries.len()));
        for (i, e) in self.entries.iter().enumerate() {
            let base = HEADER_BYTES + i * ENTRY_BYTES;
            put(&mut out, base, e.kind.code());
            put(&mut out, base + 4, e.flags);
            // Bit-for-bit: the reader turns it back into an i32.
            put(&mut out, base + 8, e.exit_status as u32);
            put(&mut out, base + 12, e.event_queue);
            for (k, b) in e.blobs.iter().enumerate() {
                align(&mut out);
                let off = u32_of(out.len());
                out.extend_from_slice(b);
                put(&mut out, base + 16 + 8 * k, off);
                put(&mut out, base + 20 + 8 * k, u32_of(b.len()));
            }
        }
        align(&mut out);
        let total = u32_of(out.len());
        put(&mut out, 8, total);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::{Action, RECORD_BYTES};

    const STIM: [u8; RECORD_BYTES] = [
        0x40, 0x42, 0x0F, 0, 0, 0, 0, 0, // at 1 s
        2, 0, 15, 0, 0, 0, 0, 0, // pin 15 falling
    ];
    const PINS: [u8; RECORD_BYTES] = [0x20, 0xA1, 0x07, 0, 0, 0, 0, 0, 25, 0, 1, 0, 0, 0, 0, 0];

    fn sample() -> Vec<u8> {
        let mut b = SuiteBuilder::new();
        b.prelude("prelude", &[1, 2, 3, 4, 5]);
        b.program(&Program {
            name: "t/qemu/a.raku",
            key: "a",
            flags: FLAG_ECHO | FLAG_ICOUNT,
            image: &[9; 33],
            expect: b"ok\n",
            exit_status: 0,
            event_queue: 8,
            stimuli: &STIM,
            pins: &[],
        });
        b.program(&Program {
            name: "t/qemu/dies.raku",
            key: "dies",
            flags: 0,
            image: &[7; 4],
            expect: b"",
            exit_status: -3,
            event_queue: 0,
            stimuli: &[],
            pins: &PINS,
        });
        b.finish()
    }

    #[test]
    fn round_trips() {
        let bytes = sample();
        assert_eq!(bytes.len() % BLOB_ALIGN, 0);
        let s = Suite::parse(&bytes).unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!(s.size(), bytes.len());
        let e: Vec<Entry> = s.entries().collect();
        assert_eq!(e[0].kind, Kind::Prelude);
        assert_eq!(e[0].image, &[1, 2, 3, 4, 5]);
        assert_eq!((e[1].name, e[1].key), ("t/qemu/a.raku", "a"));
        assert!(e[1].has(FLAG_ECHO) && e[1].has(FLAG_ICOUNT));
        assert_eq!(e[1].image, &[9; 33][..]);
        assert_eq!(e[1].expect, b"ok\n");
        assert_eq!(e[2].exit_status, -3);
        assert_eq!((e[1].event_queue, e[2].event_queue), (8, 0));
        let s1 = e[1].stimuli.stimulus(0).unwrap();
        assert_eq!(s1.at_us, 1_000_000);
        assert_eq!(
            s1.action,
            Action::PinEdge {
                pin: 15,
                rising: false
            }
        );
        assert!(e[1].pins.is_empty() && e[2].stimuli.is_empty());
        let p = e[2].pins.pin_write(0).unwrap();
        assert_eq!((p.t_us, p.pin, p.high), (500_000, 25, true));
        assert!(!e[2].has(FLAG_ECHO));
        assert_eq!(s.of_kind(Kind::Program).count(), 2);
        assert!(s.entry(3).is_none());
    }

    #[test]
    fn blobs_are_aligned_in_place() {
        let bytes = sample();
        let s = Suite::parse(&bytes).unwrap();
        for e in s.entries() {
            let tables = [e.stimuli, e.pins].map(|t| t.as_bytes());
            for b in [
                e.name.as_bytes(),
                e.key.as_bytes(),
                e.image,
                e.expect,
                tables[0],
                tables[1],
            ] {
                let off = b.as_ptr() as usize - bytes.as_ptr() as usize;
                assert_eq!(off % BLOB_ALIGN, 0);
            }
        }
    }

    #[test]
    fn parses_from_a_larger_region() {
        let mut region = sample();
        region.extend_from_slice(&[0xFF; 100]);
        let s = Suite::parse(&region).unwrap();
        assert_eq!(s.size(), region.len() - 100);
    }

    #[test]
    fn empty_suite() {
        let bytes = SuiteBuilder::new().finish();
        let s = Suite::parse(&bytes).unwrap();
        assert!(s.is_empty());
        assert_eq!(s.entries().count(), 0);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(Suite::parse(&[]).err(), Some(SuiteError::Missing));
        assert_eq!(Suite::parse(&[0; 64]).err(), Some(SuiteError::Missing));
        let good = sample();

        let mut v = good.clone();
        v[4] = 1; // version 1: no tables
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Version));

        // Truncated region.
        assert_eq!(
            Suite::parse(&good[..good.len() - 16]).err(),
            Some(SuiteError::Bounds)
        );
        // Entry count beyond the length.
        let mut v = good.clone();
        v[12..16].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Bounds));
        // A blob pointing past the end.
        let mut v = good.clone();
        let at = HEADER_BYTES + ENTRY_BYTES + 4 * 9;
        v[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Bounds));
        // A stimulus table that is not whole records.
        let mut v = good.clone();
        let at = HEADER_BYTES + ENTRY_BYTES + 4 * 13;
        v[at..at + 4].copy_from_slice(&15u32.to_le_bytes());
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Table));
        // Unknown kind.
        let mut v = good.clone();
        v[HEADER_BYTES] = 9;
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Kind));
        // A name that is not UTF-8.
        let mut v = good.clone();
        let name_off = u32::from_le_bytes(
            v[HEADER_BYTES + ENTRY_BYTES + 16..HEADER_BYTES + ENTRY_BYTES + 20]
                .try_into()
                .unwrap(),
        ) as usize;
        v[name_off] = 0xFF;
        assert_eq!(Suite::parse(&v).err(), Some(SuiteError::Utf8));
    }

    #[test]
    fn every_truncation_is_an_error_not_a_panic() {
        let good = sample();
        for n in 0..good.len() {
            assert!(Suite::parse(&good[..n]).is_err(), "prefix of {n} bytes");
        }
        // Flipping any single byte never panics.
        for i in 0..good.len() {
            let mut v = good.clone();
            v[i] ^= 0x5A;
            let _ = Suite::parse(&v).map(|s| s.entries().count());
        }
    }
}
