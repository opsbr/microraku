//! ELF to UF2, for drag-and-drop flashing of the Pico 2 and the Pico (BOOTSEL mode).
//!
//! UF2 (<https://github.com/microsoft/uf2>) is a file of independent
//! 512-byte blocks, each carrying up to 476 bytes for one flash address:
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | magic `0x0A324655` ("UF2\n") |
//! | 4 | magic `0x9E5D5157` |
//! | 8 | flags (`0x2000`: the family ID field is present) |
//! | 12 | target address |
//! | 16 | payload size (256 here) |
//! | 20 | block number |
//! | 24 | number of blocks in the file |
//! | 28 | family ID (in the file-size field when flag `0x2000` is set) |
//! | 32 | data (476 bytes; the first `payload size` are used, rest zero) |
//! | 508 | magic `0x0AB16F30` |
//!
//! The RP2350 boot ROM accepts 256-byte payloads at 256-byte-aligned flash
//! addresses, and only blocks whose family ID it can boot (`RP2350_ARM_S`
//! for a Secure Arm image like ours). Like picotool's `elf2uf2`, this
//! converter takes every `PT_LOAD` segment with file contents at its
//! **physical** (load) address, so `.data`'s initial image lands where
//! cortex-m-rt copies it from, and the prelude segment at `0x1020_2000`
//! lands in the prelude region: one UF2 carries firmware and prelude. Bytes
//! of a touched page that no segment covers are zero. Segments outside the
//! XIP flash window, or two segments claiming the same byte, are errors.

use std::collections::BTreeMap;

/// First magic word.
pub const MAGIC_START0: u32 = 0x0A32_4655;
/// Second magic word.
pub const MAGIC_START1: u32 = 0x9E5D_5157;
/// Final magic word.
pub const MAGIC_END: u32 = 0x0AB1_6F30;
/// Flag: the file-size field holds a family ID.
pub const FLAG_FAMILY_ID: u32 = 0x0000_2000;
/// Block size in the file.
pub const BLOCK_SIZE: usize = 512;
/// Payload per block (one flash page).
pub const PAGE: u32 = 256;
/// Data area of a block.
const DATA_AREA: usize = 476;

/// Start of the RP2350's XIP flash window.
pub const FLASH_BASE: u32 = 0x1000_0000;
/// Size of the XIP window (the largest flash the RP2350 maps at CS0).
pub const FLASH_WINDOW: u32 = 16 * 1024 * 1024;

/// Family IDs the RP2350 boot ROM knows (pico-sdk `boot/uf2.h`).
pub const FAMILIES: &[(&str, u32)] = &[
    ("rp2040", 0xE48B_FF56),
    ("absolute", 0xE48B_FF57),
    ("data", 0xE48B_FF58),
    ("rp2350-arm-s", 0xE48B_FF59),
    ("rp2350-riscv", 0xE48B_FF5A),
    ("rp2350-arm-ns", 0xE48B_FF5B),
];

/// The family of a Secure Arm image for the RP2350 (this firmware).
pub const RP2350_ARM_S: u32 = 0xE48B_FF59;

/// The family of an RP2040 image (the Pico's firmware).
pub const RP2040: u32 = 0xE48B_FF56;

/// A flash sector, the unit the RP2040 boot ROM erases.
pub const SECTOR: u32 = 4096;

/// Erratum RP2040-E14 (RP2040 datasheet, appendix B, every stepping): the
/// RP2040 boot ROM can write a UF2 wrongly by drag-and-drop when a
/// partly-filled 4 KiB sector is not the last one the file touches. The
/// workaround, as picotool's: every touched sector but the highest is sent
/// whole, its missing pages filled with `0xFF` (erased flash). picotool and
/// probe-rs loads do not go through this path; the RP2350 is not affected.
pub fn fill_sectors_for_rp2040_e14(pages: &mut BTreeMap<u32, [u8; PAGE as usize]>) {
    let sectors: std::collections::BTreeSet<u32> =
        pages.keys().map(|a| a & !(SECTOR - 1)).collect();
    let Some(&last) = sectors.iter().next_back() else {
        return;
    };
    for &sector in sectors.iter().filter(|&&s| s != last) {
        for page in (sector..sector + SECTOR).step_by(PAGE as usize) {
            pages.entry(page).or_insert([0xFF; PAGE as usize]);
        }
    }
}

/// A family by name or as a number (`0x...` or decimal).
pub fn family(name: &str) -> Result<u32, String> {
    if let Some((_, id)) = FAMILIES.iter().find(|(n, _)| *n == name) {
        return Ok(*id);
    }
    let parsed = match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => name.parse(),
    };
    parsed.map_err(|_| {
        let names: Vec<&str> = FAMILIES.iter().map(|(n, _)| *n).collect();
        format!(
            "unknown UF2 family `{name}` (known: {}, or a number)",
            names.join(", ")
        )
    })
}

/// A loadable piece of an ELF image: bytes at a physical address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Physical (load) address.
    pub addr: u32,
    /// The file contents (`p_filesz` bytes).
    pub data: Vec<u8>,
}

const PT_LOAD: u32 = 1;

/// The `PT_LOAD` segments with file contents of a little-endian ELF32
/// image, at their physical addresses.
pub fn load_segments(elf: &[u8]) -> Result<Vec<Segment>, String> {
    if !super::elf::is_elf(elf) || elf.len() < 0x34 {
        return Err("not an ELF file".into());
    }
    if elf[4] != 1 {
        return Err("not a 32-bit ELF file".into());
    }
    if elf[5] != 1 {
        return Err("only little-endian ELF is supported".into());
    }
    let u16_at = |o: usize| -> Result<usize, String> {
        elf.get(o..o + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(|| "truncated ELF header".to_string())
    };
    let u32_at = |o: usize| -> Result<u32, String> {
        elf.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "truncated program header".to_string())
    };
    let phoff = u32_at(0x1C)? as usize;
    let phentsize = u16_at(0x2A)?;
    let phnum = u16_at(0x2C)?;
    if phnum > 0 && phentsize < 32 {
        return Err("bad program header size".into());
    }
    let mut out = Vec::new();
    for i in 0..phnum {
        let h = phoff + i * phentsize;
        if u32_at(h)? != PT_LOAD {
            continue;
        }
        let offset = u32_at(h + 4)? as usize;
        let paddr = u32_at(h + 12)?;
        let filesz = u32_at(h + 16)? as usize;
        if filesz == 0 {
            continue;
        }
        let data = elf
            .get(offset..offset + filesz)
            .ok_or_else(|| format!("segment at {paddr:#010x} lies outside the file"))?;
        out.push(Segment {
            addr: paddr,
            data: data.to_vec(),
        });
    }
    Ok(out)
}

/// Splits segments into 256-byte flash pages (page address -> contents).
pub fn pages(segments: &[Segment]) -> Result<BTreeMap<u32, [u8; PAGE as usize]>, String> {
    let mut pages: BTreeMap<u32, ([u8; PAGE as usize], [bool; PAGE as usize])> = BTreeMap::new();
    for s in segments {
        let len = u32::try_from(s.data.len()).map_err(|_| "segment too large".to_string())?;
        let end = u64::from(s.addr) + u64::from(len);
        if s.addr < FLASH_BASE || end > u64::from(FLASH_BASE) + u64::from(FLASH_WINDOW) {
            return Err(format!(
                "segment {:#010x}..{end:#010x} is not in flash ({FLASH_BASE:#010x}..{:#010x}); \
                 is this a RAM-only (no_flash) image?",
                s.addr,
                u64::from(FLASH_BASE) + u64::from(FLASH_WINDOW)
            ));
        }
        for (i, &b) in s.data.iter().enumerate() {
            let addr = s.addr + i as u32;
            let page = addr & !(PAGE - 1);
            let (bytes, used) = pages
                .entry(page)
                .or_insert(([0; PAGE as usize], [false; PAGE as usize]));
            let at = (addr - page) as usize;
            if used[at] {
                return Err(format!("two segments contain address {addr:#010x}"));
            }
            used[at] = true;
            bytes[at] = b;
        }
    }
    Ok(pages.into_iter().map(|(a, (b, _))| (a, b)).collect())
}

/// One UF2 block.
pub fn block(
    addr: u32,
    payload: &[u8],
    block_no: u32,
    num_blocks: u32,
    family: u32,
) -> [u8; BLOCK_SIZE] {
    assert!(payload.len() <= DATA_AREA);
    let mut b = [0u8; BLOCK_SIZE];
    let words = [
        MAGIC_START0,
        MAGIC_START1,
        FLAG_FAMILY_ID,
        addr,
        payload.len() as u32,
        block_no,
        num_blocks,
        family,
    ];
    for (i, w) in words.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    b[32..32 + payload.len()].copy_from_slice(payload);
    b[508..512].copy_from_slice(&MAGIC_END.to_le_bytes());
    b
}

/// The UF2 file for an ELF image.
pub fn from_elf(elf: &[u8], family: u32) -> Result<Vec<u8>, String> {
    let segments = load_segments(elf)?;
    if segments.is_empty() {
        return Err("the ELF file has no loadable contents".into());
    }
    let mut pages = pages(&segments)?;
    if family == RP2040 {
        fill_sectors_for_rp2040_e14(&mut pages);
    }
    let n = pages.len() as u32;
    let mut out = Vec::with_capacity(pages.len() * BLOCK_SIZE);
    for (i, (addr, data)) in pages.iter().enumerate() {
        out.extend_from_slice(&block(*addr, data, i as u32, n, family));
    }
    Ok(out)
}

/// A decoded block (for checks and `xtask uf2 --info`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Flags word.
    pub flags: u32,
    /// Target address.
    pub addr: u32,
    /// Used payload bytes.
    pub payload: Vec<u8>,
    /// Block number.
    pub block_no: u32,
    /// Blocks in the file.
    pub num_blocks: u32,
    /// Family ID (or file size without the flag).
    pub family: u32,
}

/// Decodes and checks a UF2 file: magics, payload sizes, block numbering.
pub fn parse(bytes: &[u8]) -> Result<Vec<Block>, String> {
    if !bytes.len().is_multiple_of(BLOCK_SIZE) {
        return Err(format!(
            "{} bytes is not a whole number of blocks",
            bytes.len()
        ));
    }
    let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut out = Vec::new();
    for (n, b) in bytes.chunks_exact(BLOCK_SIZE).enumerate() {
        if word(b, 0) != MAGIC_START0 || word(b, 4) != MAGIC_START1 || word(b, 508) != MAGIC_END {
            return Err(format!("block {n}: bad magic"));
        }
        let len = word(b, 16) as usize;
        if len > DATA_AREA {
            return Err(format!("block {n}: payload of {len} bytes"));
        }
        out.push(Block {
            flags: word(b, 8),
            addr: word(b, 12),
            payload: b[32..32 + len].to_vec(),
            block_no: word(b, 20),
            num_blocks: word(b, 24),
            family: word(b, 28),
        });
    }
    let total = out.len() as u32;
    for (n, b) in out.iter().enumerate() {
        if b.block_no != n as u32 || b.num_blocks != total {
            return Err(format!(
                "block {n}: numbered {} of {}, expected {n} of {total}",
                b.block_no, b.num_blocks
            ));
        }
    }
    Ok(out)
}

/// Address ranges covered by `blocks` (contiguous pages merged).
pub fn ranges(blocks: &[Block]) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = Vec::new();
    for b in blocks {
        let end = b.addr + b.payload.len() as u32;
        match v.last_mut() {
            Some(last) if last.1 == b.addr => last.1 = end,
            _ => v.push((b.addr, end)),
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ELF32 LE executable with the given program headers
    /// `(type, vaddr, paddr, data, memsz)`.
    fn elf32(phdrs: &[(u32, u32, u32, &[u8], u32)]) -> Vec<u8> {
        let phoff = 0x34usize;
        let data_start = phoff + 32 * phdrs.len();
        let mut b = vec![0u8; data_start];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 1; // ELFCLASS32
        b[5] = 1; // little-endian
        b[6] = 1;
        b[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        b[0x12..0x14].copy_from_slice(&40u16.to_le_bytes()); // EM_ARM
        b[0x1C..0x20].copy_from_slice(&(phoff as u32).to_le_bytes());
        b[0x2A..0x2C].copy_from_slice(&32u16.to_le_bytes());
        b[0x2C..0x2E].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for (i, (ty, vaddr, paddr, data, memsz)) in phdrs.iter().enumerate() {
            let off = b.len() as u32;
            b.extend_from_slice(data);
            let h = phoff + i * 32;
            let fields = [*ty, off, *vaddr, *paddr, data.len() as u32, *memsz, 5, 4];
            for (j, f) in fields.iter().enumerate() {
                b[h + j * 4..h + j * 4 + 4].copy_from_slice(&f.to_le_bytes());
            }
        }
        b
    }

    fn bytes(n: usize, seed: u8) -> Vec<u8> {
        (0..n)
            .map(|i| (i as u8).wrapping_mul(7).wrapping_add(seed))
            .collect()
    }

    #[test]
    fn firmware_data_and_prelude_land_at_their_load_addresses() {
        let text = bytes(300, 1);
        let data = bytes(20, 2); // .data: runs in RAM, loaded from flash
        let prelude = bytes(40, 3);
        let elf = elf32(&[
            (PT_LOAD, 0x1000_0000, 0x1000_0000, &text, 300),
            (PT_LOAD, 0x2000_0000, 0x1000_012C, &data, 20),
            (PT_LOAD, 0x2000_0100, 0x2000_0100, &[], 4096), // .bss
            (6, 0, 0, &[1, 2, 3], 3),                       // PT_PHDR: ignored
            (PT_LOAD, 0x1020_2000, 0x1020_2000, &prelude, 40),
        ]);
        let uf2 = from_elf(&elf, RP2350_ARM_S).unwrap();
        assert_eq!(uf2.len(), 3 * BLOCK_SIZE);
        let blocks = parse(&uf2).unwrap();
        let addrs: Vec<u32> = blocks.iter().map(|b| b.addr).collect();
        assert_eq!(addrs, [0x1000_0000, 0x1000_0100, 0x1020_2000]);
        for (i, b) in blocks.iter().enumerate() {
            assert_eq!(b.flags, FLAG_FAMILY_ID);
            assert_eq!(b.family, RP2350_ARM_S);
            assert_eq!(b.payload.len(), 256);
            assert_eq!((b.block_no, b.num_blocks), (i as u32, 3));
        }
        // Page 0: the first 256 bytes of .text.
        assert_eq!(&blocks[0].payload[..], &text[..256]);
        // Page 1: the rest of .text, then .data's load image right after it,
        // zero beyond.
        assert_eq!(&blocks[1].payload[..44], &text[256..]);
        assert_eq!(&blocks[1].payload[44..64], &data[..]);
        assert!(blocks[1].payload[64..].iter().all(|&b| b == 0));
        // The prelude, at the start of its region.
        assert_eq!(&blocks[2].payload[..40], &prelude[..]);
        assert!(blocks[2].payload[40..].iter().all(|&b| b == 0));
        assert_eq!(
            ranges(&blocks),
            [(0x1000_0000, 0x1000_0200), (0x1020_2000, 0x1020_2100)]
        );
    }

    #[test]
    fn rp2040_images_send_every_sector_but_the_last_whole() {
        // Erratum RP2040-E14: firmware ending part-way into a sector, then
        // a prelude further up that ends part-way into its last sector.
        let text = bytes(0x1100, 1); // one whole sector and 1 page of the next
        let prelude = bytes(0x300, 3);
        let elf = elf32(&[
            (PT_LOAD, 0x1000_0000, 0x1000_0000, &text, 0x1100),
            (PT_LOAD, 0x1014_2000, 0x1014_2000, &prelude, 0x300),
        ]);
        let blocks = parse(&from_elf(&elf, RP2040).unwrap()).unwrap();
        let mut per_sector: BTreeMap<u32, usize> = BTreeMap::new();
        for b in &blocks {
            *per_sector.entry(b.addr & !(SECTOR - 1)).or_default() += 1;
            assert_eq!(b.family, RP2040);
        }
        let (&last, &in_last) = per_sector.iter().next_back().unwrap();
        assert_eq!((last, in_last), (0x1014_2000, 3), "the last sector stays partial");
        for (&sector, &n) in &per_sector {
            if sector != last {
                assert_eq!(n, 16, "sector {sector:#010x} is partial");
            }
        }
        // The filler is erased flash; the data is unchanged.
        let filler = blocks.iter().find(|b| b.addr == 0x1000_1100).unwrap();
        assert!(filler.payload.iter().all(|&b| b == 0xFF));
        let data = blocks.iter().find(|b| b.addr == 0x1000_1000).unwrap();
        assert_eq!(&data.payload[..], &text[0x1000..]);
        for (i, b) in blocks.iter().enumerate() {
            assert_eq!((b.block_no, b.num_blocks), (i as u32, blocks.len() as u32));
        }
        // The RP2350's files are left sparse.
        let rp2350 = parse(&from_elf(&elf, RP2350_ARM_S).unwrap()).unwrap();
        assert_eq!(rp2350.len(), 17 + 3);
    }

    #[test]
    fn block_layout_matches_the_specification() {
        // Every header field at its documented offset, little-endian.
        let b = block(0x1000_0100, &[0xAA; 256], 1, 2, RP2350_ARM_S);
        let expect_header: [u8; 32] = [
            0x55, 0x46, 0x32, 0x0A, // "UF2\n"
            0x57, 0x51, 0x5D, 0x9E, // magic 1
            0x00, 0x20, 0x00, 0x00, // family ID present
            0x00, 0x01, 0x00, 0x10, // 0x10000100
            0x00, 0x01, 0x00, 0x00, // 256 bytes
            0x01, 0x00, 0x00, 0x00, // block 1
            0x02, 0x00, 0x00, 0x00, // of 2
            0x59, 0xFF, 0x8B, 0xE4, // RP2350_ARM_S
        ];
        assert_eq!(&b[..32], &expect_header);
        assert!(b[32..288].iter().all(|&x| x == 0xAA));
        assert!(b[288..508].iter().all(|&x| x == 0));
        assert_eq!(&b[508..], &[0x30, 0x6F, 0xB1, 0x0A]);
    }

    #[test]
    fn unaligned_segments_share_pages_without_overlap() {
        let a = [1u8; 8];
        let b = [2u8; 8];
        let elf = elf32(&[
            (PT_LOAD, 0x1000_00F8, 0x1000_00F8, &a, 8),
            (PT_LOAD, 0x1000_0100, 0x1000_0100, &b, 8),
        ]);
        let blocks = parse(&from_elf(&elf, RP2350_ARM_S).unwrap()).unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(&blocks[0].payload[0xF8..], &a);
        assert!(blocks[0].payload[..0xF8].iter().all(|&x| x == 0));
        assert_eq!(&blocks[1].payload[..8], &b);
    }

    #[test]
    fn errors() {
        let overlap = elf32(&[
            (PT_LOAD, 0x1000_0000, 0x1000_0000, &[1; 16], 16),
            (PT_LOAD, 0x1000_000F, 0x1000_000F, &[2; 4], 4),
        ]);
        assert!(from_elf(&overlap, RP2350_ARM_S)
            .unwrap_err()
            .contains("0x1000000f"));
        let ram = elf32(&[(PT_LOAD, 0x2000_0000, 0x2000_0000, &[1; 4], 4)]);
        assert!(from_elf(&ram, RP2350_ARM_S)
            .unwrap_err()
            .contains("not in flash"));
        assert!(from_elf(b"not an elf", RP2350_ARM_S).is_err());
        let empty = elf32(&[]);
        assert!(from_elf(&empty, RP2350_ARM_S).is_err());
        let mut elf64 = elf32(&[]);
        elf64[4] = 2;
        assert!(load_segments(&elf64).unwrap_err().contains("32-bit"));
    }

    #[test]
    fn parse_rejects_damaged_files() {
        let one = block(FLASH_BASE, &[0; 256], 0, 1, RP2350_ARM_S);
        assert!(parse(&one).is_ok());
        assert!(parse(&one[..511]).is_err());
        let mut bad = one;
        bad[508] = 0;
        assert!(parse(&bad).is_err());
        let wrong_count = block(FLASH_BASE, &[0; 256], 0, 2, RP2350_ARM_S);
        assert!(parse(&wrong_count).is_err());
    }

    #[test]
    fn families_by_name_and_number() {
        assert_eq!(family("rp2350-arm-s"), Ok(RP2350_ARM_S));
        assert_eq!(family("absolute"), Ok(0xE48B_FF57));
        assert_eq!(family("0xe48bff5a"), Ok(0xE48B_FF5A));
        assert_eq!(family("3834380121"), Ok(0xE48B_FF59));
        assert!(family("pico").is_err());
    }
}
