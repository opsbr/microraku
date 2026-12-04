//! The ESP-IDF partition table of the flash plan (ADR 0018 D6), generated
//! from `port_common::layout::FlashPlan`, the single source of truth for
//! flash: the firmware's `build.rs` writes the CSV (for espflash's
//! `--partition-table`) and the binary, `ports/esp/partitions.csv` is
//! the checked-in copy the runners use (a tier-0 test keeps it equal), and
//! at boot the firmware compares the table on flash with [`entries`]
//! (step 5). The S3 boards' 8 MiB plan (`layout::ESP_S3_8MB`, step 6) has
//! its own copy, `ports/esp/partitions-8mb.csv` ([`file_name`]).
//!
//! | Region | Entry |
//! | --- | --- |
//! | bootloader, table, app | `factory, app, factory, 0x10000, <firmware end - 0x10000>` |
//! | slot A, B | `mr_slot_a`/`mr_slot_b`, type `0x40`, subtype `0x00`/`0x01` |
//! | header copies | `mr_hdr`, `0x40`, `0x02` (both sectors) |
//! | prelude | `mr_prelude`, `0x40`, `0x03` |
//! | littlefs | `littlefs, data, littlefs` |
//!
//! MicroRaku's regions use an application-defined type, `0x40`, with our
//! own subtypes: ESP-IDF reserves the unlisted `data` subtypes. No `nvs`
//! or `phy_init` (no radio).
//!
//! The binary format (ESP-IDF `gen_esp32part.py`, esp-bootloader-esp-idf
//! 0.6.0 `partitions.rs`): 32-byte entries (magic `0x50AA` little-endian,
//! type, subtype, offset and size as `u32` LE, a 16-byte NUL-padded label,
//! flags `u32` LE), then an MD5 entry (magic `0xEBEB`, 14 bytes `0xFF`,
//! the MD5 of the entries before it), then `0xFF` up to `0xC00` bytes.

use port_common::layout::{FlashPlan, Region};

use crate::md5;
use crate::mmu;

/// Where the partition table is in flash.
pub const TABLE_OFFSET: u32 = 0x8000;
/// The table's size in flash.
pub const TABLE_LEN: usize = 0xC00;
/// One entry.
pub const ENTRY_LEN: usize = 32;
/// Partition type `app`.
pub const TYPE_APP: u8 = 0x00;
/// Partition type `data`.
pub const TYPE_DATA: u8 = 0x01;
/// MicroRaku's application-defined partition type.
pub const TYPE_MICRORAKU: u8 = 0x40;
/// `app` subtype `factory`.
pub const SUBTYPE_FACTORY: u8 = 0x00;
/// `data` subtype `littlefs`.
pub const SUBTYPE_LITTLEFS: u8 = 0x83;
/// Number of entries in the table.
pub const COUNT: usize = 6;

/// The checked-in copy of a plan's table in `ports/esp` (what the runners
/// give espflash's `--partition-table`): `partitions.csv` for the 4 MiB
/// plan, `partitions-<n>mb.csv` for a larger one.
pub fn file_name(plan: &FlashPlan) -> &'static str {
    match plan.flash_size >> 20 {
        4 => "partitions.csv",
        8 => "partitions-8mb.csv",
        _ => "partitions-unknown.csv",
    }
}

const ENTRY_MAGIC: [u8; 2] = [0xAA, 0x50];
const MD5_MAGIC: [u8; 2] = [0xEB, 0xEB];

/// A partition.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Entry<'a> {
    /// Label, at most 15 bytes (16 with the NUL).
    pub label: &'a str,
    /// Type.
    pub ty: u8,
    /// Subtype.
    pub subtype: u8,
    /// Flash offset.
    pub offset: u32,
    /// Size, bytes.
    pub size: u32,
}

const fn entry(label: &'static str, ty: u8, subtype: u8, r: Region) -> Entry<'static> {
    Entry {
        label,
        ty,
        subtype,
        offset: r.offset,
        size: r.size,
    }
}

/// The table of `plan`: the app, MicroRaku's four regions, littlefs.
pub const fn entries(plan: &FlashPlan) -> [Entry<'static>; COUNT] {
    [
        entry("factory", TYPE_APP, SUBTYPE_FACTORY, mmu::app(plan)),
        entry("mr_slot_a", TYPE_MICRORAKU, 0x00, plan.slots[0]),
        entry("mr_slot_b", TYPE_MICRORAKU, 0x01, plan.slots[1]),
        entry(
            "mr_hdr",
            TYPE_MICRORAKU,
            0x02,
            Region {
                offset: plan.headers[0].offset,
                size: plan.headers[1].end() - plan.headers[0].offset,
            },
        ),
        entry("mr_prelude", TYPE_MICRORAKU, 0x03, plan.prelude),
        entry("littlefs", TYPE_DATA, SUBTYPE_LITTLEFS, plan.littlefs),
    ]
}

/// One entry's 32 bytes.
pub fn encode(e: &Entry<'_>) -> [u8; ENTRY_LEN] {
    let mut b = [0u8; ENTRY_LEN];
    b[0..2].copy_from_slice(&ENTRY_MAGIC);
    b[2] = e.ty;
    b[3] = e.subtype;
    b[4..8].copy_from_slice(&e.offset.to_le_bytes());
    b[8..12].copy_from_slice(&e.size.to_le_bytes());
    let label = e.label.as_bytes();
    assert!(label.len() < 16, "a partition label has at most 15 bytes");
    b[12..12 + label.len()].copy_from_slice(label);
    // Flags (encrypted, read-only): none.
    b
}

/// The table as flashed at [`TABLE_OFFSET`]: the entries, the MD5 entry,
/// `0xFF` padding.
pub fn binary(entries: &[Entry<'_>]) -> [u8; TABLE_LEN] {
    let mut t = [0xFFu8; TABLE_LEN];
    let n = entries.len() * ENTRY_LEN;
    assert!(n + ENTRY_LEN <= TABLE_LEN, "too many partitions");
    for (i, e) in entries.iter().enumerate() {
        t[i * ENTRY_LEN..(i + 1) * ENTRY_LEN].copy_from_slice(&encode(e));
    }
    let sum = md5::digest(&t[..n]);
    t[n..n + 2].copy_from_slice(&MD5_MAGIC);
    t[n + 16..n + 32].copy_from_slice(&sum);
    t
}

/// Why a binary table does not parse.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum TableError {
    /// An entry is neither a partition, the MD5 entry nor the end (`0xFF`).
    BadMagic,
    /// No MD5 entry, or its digest does not match.
    BadChecksum,
    /// More entries than the caller has room for.
    TooMany,
    /// A label is not UTF-8.
    BadLabel,
}

/// Parses a binary table into `out` (its partitions in flash order),
/// checking the MD5 entry; returns how many there are.
pub fn parse<'a>(table: &'a [u8], out: &mut [Entry<'a>]) -> Result<usize, TableError> {
    let mut n = 0;
    for (i, raw) in table.chunks_exact(ENTRY_LEN).enumerate() {
        match [raw[0], raw[1]] {
            ENTRY_MAGIC => {
                let slot = out.get_mut(n).ok_or(TableError::TooMany)?;
                let label = &raw[12..28];
                let len = label
                    .iter()
                    .position(|&b| b == 0 || b == 0xFF)
                    .unwrap_or(16);
                *slot = Entry {
                    label: core::str::from_utf8(&label[..len]).map_err(|_| TableError::BadLabel)?,
                    ty: raw[2],
                    subtype: raw[3],
                    offset: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                    size: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                };
                n += 1;
            }
            MD5_MAGIC => {
                let sum = md5::digest(&table[..i * ENTRY_LEN]);
                if raw[16..32] != sum {
                    return Err(TableError::BadChecksum);
                }
                return Ok(n);
            }
            [0xFF, 0xFF] => break,
            _ => return Err(TableError::BadMagic),
        }
    }
    Err(TableError::BadChecksum)
}

/// Whether the binary `table` on flash (at [`TABLE_OFFSET`]) is `plan`'s:
/// its MD5 entry checks and its partitions are exactly [`entries`] (ADR
/// 0018 D6: the firmware refuses to start otherwise, "the partition table
/// is not MicroRaku's: flash the release image"). Flags are not compared
/// (espflash writes none for this table).
pub fn matches(table: &[u8], plan: &FlashPlan) -> bool {
    let want = entries(plan);
    let mut got = [Entry {
        label: "",
        ty: 0,
        subtype: 0,
        offset: 0,
        size: 0,
    }; COUNT + 1];
    matches!(parse(table, &mut got), Ok(n) if n == COUNT && got[..COUNT] == want)
}

fn type_name(ty: u8) -> Option<&'static str> {
    match ty {
        TYPE_APP => Some("app"),
        TYPE_DATA => Some("data"),
        _ => None,
    }
}

fn subtype_name(ty: u8, subtype: u8) -> Option<&'static str> {
    match (ty, subtype) {
        (TYPE_APP, SUBTYPE_FACTORY) => Some("factory"),
        (TYPE_DATA, SUBTYPE_LITTLEFS) => Some("littlefs"),
        _ => None,
    }
}

/// Writes `n` as `0x` and upper-case hex digits (at least `digits`).
fn hex(n: u32, digits: usize, out: &mut dyn FnMut(&str)) {
    out("0x");
    let mut started = false;
    for i in (0..8).rev() {
        let d = ((n >> (4 * i)) & 0xF) as usize;
        if d != 0 || started || i < digits {
            started = true;
            out(&"0123456789ABCDEF"[d..d + 1]);
        }
    }
}

/// The CSV header lines.
pub const CSV_HEADER: &str = "# MicroRaku's ESP flash plan (ADR 0018 D6), generated from \
port_common::layout by esp_logic::partitions: do not edit.\n\
# Name, Type, SubType, Offset, Size, Flags\n";

/// The table as an ESP-IDF partition CSV (what espflash's
/// `--partition-table` and `gen_esp32part.py` read), through `out`.
pub fn csv(entries: &[Entry<'_>], out: &mut dyn FnMut(&str)) {
    out(CSV_HEADER);
    for e in entries {
        out(e.label);
        out(", ");
        match type_name(e.ty) {
            Some(t) => out(t),
            None => hex(u32::from(e.ty), 2, out),
        }
        out(", ");
        match subtype_name(e.ty, e.subtype) {
            Some(t) => out(t),
            None => hex(u32::from(e.subtype), 2, out),
        }
        out(", ");
        hex(e.offset, 1, out);
        out(", ");
        hex(e.size, 1, out);
        out(",\n");
    }
}

/// Why a CSV line does not parse.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum CsvError {
    /// Not five or six fields.
    Fields,
    /// A type, subtype or number this parser does not know.
    Value,
    /// More entries than the caller has room for.
    TooMany,
}

fn number(s: &str) -> Option<u32> {
    let (digits, scale) = match s.as_bytes().last()? {
        b'K' | b'k' => (&s[..s.len() - 1], 1024),
        b'M' | b'm' => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s, 1),
    };
    let n = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(h) => u32::from_str_radix(h, 16).ok()?,
        None => digits.parse().ok()?,
    };
    n.checked_mul(scale)
}

/// Parses an ESP-IDF partition CSV (comments, the `app`/`data` types, the
/// `factory`/`littlefs` subtypes and numbers in hex, decimal, `K` or `M`;
/// every line with an explicit offset) into `out`; returns how many.
pub fn parse_csv<'a>(text: &'a str, out: &mut [Entry<'a>]) -> Result<usize, CsvError> {
    let mut n = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut f = line.split(',').map(str::trim);
        let (Some(label), Some(ty), Some(sub), Some(off), Some(size)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            return Err(CsvError::Fields);
        };
        let _flags = f.next();
        if f.next().is_some() {
            return Err(CsvError::Fields);
        }
        let ty = match ty {
            "app" => TYPE_APP,
            "data" => TYPE_DATA,
            t => number(t)
                .and_then(|v| u8::try_from(v).ok())
                .ok_or(CsvError::Value)?,
        };
        let subtype = match (ty, sub) {
            (TYPE_APP, "factory") => SUBTYPE_FACTORY,
            (TYPE_DATA, "littlefs") => SUBTYPE_LITTLEFS,
            (_, s) => number(s)
                .and_then(|v| u8::try_from(v).ok())
                .ok_or(CsvError::Value)?,
        };
        let slot = out.get_mut(n).ok_or(CsvError::TooMany)?;
        *slot = Entry {
            label,
            ty,
            subtype,
            offset: number(off).ok_or(CsvError::Value)?,
            size: number(size).ok_or(CsvError::Value)?,
        };
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use port_common::layout;
    use std::string::String;

    const EMPTY: Entry<'static> = Entry {
        label: "",
        ty: 0,
        subtype: 0,
        offset: 0,
        size: 0,
    };

    fn csv_text(entries: &[Entry<'_>]) -> String {
        let mut s = String::new();
        csv(entries, &mut |t| s.push_str(t));
        s
    }

    /// ADR 0018 D6's table.
    #[test]
    fn the_adr_table() {
        let e = entries(&layout::ESP_4MB);
        let row = |i: usize| (e[i].label, e[i].ty, e[i].subtype, e[i].offset, e[i].size);
        assert_eq!(row(0), ("factory", 0x00, 0x00, 0x10000, 0xF0000));
        assert_eq!(row(1), ("mr_slot_a", 0x40, 0x00, 0x100000, 0x80000));
        assert_eq!(row(2), ("mr_slot_b", 0x40, 0x01, 0x180000, 0x80000));
        assert_eq!(row(3), ("mr_hdr", 0x40, 0x02, 0x200000, 0x2000));
        assert_eq!(row(4), ("mr_prelude", 0x40, 0x03, 0x202000, 0x20000));
        assert_eq!(row(5), ("littlefs", 0x01, 0x83, 0x222000, 0x1DE000));
        for x in &e {
            assert!(x.label.len() <= 15);
            assert_eq!(x.offset % 4096, 0);
        }
        // The app partition is 64 KiB aligned with a 4 KiB size, after the
        // table.
        assert_eq!(e[0].offset % 0x10000, 0);
        assert!(e[0].offset >= TABLE_OFFSET + TABLE_LEN as u32);
        // Contiguous to the end of the 4 MiB plan.
        for w in e.windows(2) {
            assert_eq!(w[0].offset + w[0].size, w[1].offset);
        }
        assert_eq!(e[5].offset + e[5].size, 4 << 20);
    }

    #[test]
    fn the_csv() {
        let text = csv_text(&entries(&layout::ESP_4MB));
        let body: String = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| [l, "\n"].concat())
            .collect();
        assert_eq!(
            body,
            "factory, app, factory, 0x10000, 0xF0000,\n\
             mr_slot_a, 0x40, 0x00, 0x100000, 0x80000,\n\
             mr_slot_b, 0x40, 0x01, 0x180000, 0x80000,\n\
             mr_hdr, 0x40, 0x02, 0x200000, 0x2000,\n\
             mr_prelude, 0x40, 0x03, 0x202000, 0x20000,\n\
             littlefs, data, littlefs, 0x222000, 0x1DE000,\n"
        );
    }

    /// The checked-in copy the runners pass to espflash is the generated
    /// table.
    #[test]
    fn the_checked_in_csv_is_generated() {
        let file = include_str!("../../partitions.csv");
        assert_eq!(file, csv_text(&entries(&layout::ESP_4MB)));
        let file = include_str!("../../partitions-8mb.csv");
        assert_eq!(file, csv_text(&entries(&layout::ESP_S3_8MB)));
        assert_eq!(file_name(&layout::ESP_4MB), "partitions.csv");
        assert_eq!(file_name(&layout::ESP_S3_8MB), "partitions-8mb.csv");
        // The S3 plan's app partition: 1,984 KiB from 0x10000.
        assert!(file.contains("factory, app, factory, 0x10000, 0x1F0000,\n"));
    }

    #[test]
    fn round_trips() {
        let e = entries(&layout::ESP_4MB);
        let bin = binary(&e);
        assert_eq!(bin.len(), 0xC00);
        let mut back = [EMPTY; 8];
        assert_eq!(parse(&bin, &mut back), Ok(COUNT));
        assert_eq!(&back[..COUNT], &e[..]);
        assert!(bin[(COUNT + 1) * ENTRY_LEN..].iter().all(|&b| b == 0xFF));
        let text = csv_text(&e);
        let mut back = [EMPTY; 8];
        assert_eq!(parse_csv(&text, &mut back), Ok(COUNT));
        assert_eq!(&back[..COUNT], &e[..]);
        // Errors.
        let mut few = [EMPTY; 2];
        assert_eq!(parse(&bin, &mut few), Err(TableError::TooMany));
        assert_eq!(parse_csv(&text, &mut few), Err(CsvError::TooMany));
        let mut bad = bin;
        bad[40] ^= 1;
        assert_eq!(parse(&bad, &mut back), Err(TableError::BadChecksum));
        let mut bad = bin;
        bad[32] = 0x12;
        assert_eq!(parse(&bad, &mut back), Err(TableError::BadMagic));
        assert_eq!(parse(&[0xFF; 64], &mut back), Err(TableError::BadChecksum));
        assert_eq!(parse_csv("a, app\n", &mut back), Err(CsvError::Fields));
        assert_eq!(
            parse_csv("a, app, nvs, 0x9000, 4K\n", &mut back),
            Err(CsvError::Value)
        );
    }

    /// esp-bootloader-esp-idf 0.6.0's test table `single_factory_no_ota`
    /// (nvs, phy_init, factory) and its MD5 entry, from its `.bin`.
    #[test]
    fn matches_esp_idf_bytes() {
        let csv = "nvs,      data, 0x02,     0x9000,  0x6000,\n\
                   phy_init, data, 0x01,     0xf000,  0x1000,\n\
                   factory,  app,  factory, 0x10000, 1M,\n";
        let mut e = [EMPTY; 3];
        assert_eq!(parse_csv(csv, &mut e), Ok(3));
        let bin = binary(&e);
        assert_eq!(
            bin[..16],
            [
                0xaa, 0x50, 0x01, 0x02, 0x00, 0x90, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, b'n', b'v',
                b's', 0
            ]
        );
        assert_eq!(bin[0x60..0x62], [0xeb, 0xeb]);
        assert!(bin[0x62..0x70].iter().all(|&b| b == 0xFF));
        assert_eq!(
            bin[0x70..0x80],
            [
                0xf4, 0xad, 0x4f, 0x45, 0x38, 0x56, 0x4b, 0x5d, 0x74, 0x35, 0xb6, 0x2c, 0x75, 0xb6,
                0x95, 0x24
            ]
        );
    }

    /// The firmware's boot check: the generated table matches, a table
    /// with one entry changed, a bad checksum or another plan does not.
    #[test]
    fn the_boot_check() {
        let plan = port_common::layout::ESP_4MB;
        let good = binary(&entries(&plan));
        assert!(matches(&good, &plan));
        let mut moved = entries(&plan);
        moved[1].size -= 4096;
        assert!(!matches(&binary(&moved), &plan));
        let mut corrupt = good;
        corrupt[40] ^= 1;
        assert!(!matches(&corrupt, &plan));
        assert!(!matches(&[0xFF; TABLE_LEN], &plan));
        assert!(!matches(&good[..64], &plan));
    }
}
