//! Flash usage of an ELF image: the summed size of sections that occupy
//! space in the image (`SHF_ALLOC` and not `SHT_NOBITS`): `.text`,
//! `.rodata`, `.data` (its load image), vector tables and so on.

const SHF_ALLOC: u64 = 0x2;
const SHT_NOBITS: u32 = 8;

/// True if `bytes` starts with the ELF magic.
pub fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
}

/// Returns the flash footprint in bytes, or an error for malformed or
/// big-endian images.
pub fn flash_bytes(bytes: &[u8]) -> Result<u64, String> {
    if !is_elf(bytes) || bytes.len() < 0x34 {
        return Err("not an ELF file".into());
    }
    let class64 = match bytes[4] {
        1 => false,
        2 => true,
        _ => return Err("bad ELF class".into()),
    };
    if bytes[5] != 1 {
        return Err("only little-endian ELF is supported".into());
    }
    let u16_at = |o: usize| -> Result<u64, String> {
        bytes
            .get(o..o + 2)
            .map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(|| "truncated".to_string())
    };
    let u32_at = |o: usize| -> Result<u64, String> {
        bytes
            .get(o..o + 4)
            .map(|b| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            .ok_or_else(|| "truncated".to_string())
    };
    let u64_at = |o: usize| -> Result<u64, String> {
        bytes
            .get(o..o + 8)
            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
            .ok_or_else(|| "truncated".to_string())
    };
    let (shoff, shentsize, shnum) = if class64 {
        (u64_at(0x28)?, u16_at(0x3a)?, u16_at(0x3c)?)
    } else {
        (u32_at(0x20)?, u16_at(0x2e)?, u16_at(0x30)?)
    };
    let mut total = 0u64;
    for i in 0..shnum {
        let base =
            usize::try_from(shoff + i * shentsize).map_err(|_| "section table out of range")?;
        let sh_type = u32_at(base + 4)? as u32;
        let (flags, size) = if class64 {
            (u64_at(base + 8)?, u64_at(base + 32)?)
        } else {
            (u32_at(base + 8)?, u32_at(base + 20)?)
        };
        if flags & SHF_ALLOC != 0 && sh_type != SHT_NOBITS {
            total += size;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal ELF32 LE image with the given (type, flags, size)
    /// sections.
    fn elf32(sections: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut b = vec![0u8; 0x34];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 1;
        b[5] = 1;
        let shoff = 0x34u32;
        b[0x20..0x24].copy_from_slice(&shoff.to_le_bytes());
        b[0x2e..0x30].copy_from_slice(&40u16.to_le_bytes());
        b[0x30..0x32].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        for &(ty, flags, size) in sections {
            let mut sh = vec![0u8; 40];
            sh[4..8].copy_from_slice(&ty.to_le_bytes());
            sh[8..12].copy_from_slice(&flags.to_le_bytes());
            sh[20..24].copy_from_slice(&size.to_le_bytes());
            b.extend(sh);
        }
        b
    }

    #[test]
    fn sums_alloc_progbits() {
        // .text (PROGBITS, ALLOC|EXEC), .rodata, .bss (NOBITS), .debug (no ALLOC)
        let img = elf32(&[
            (0, 0, 0),
            (1, 0x6, 1000),
            (1, 0x2, 200),
            (SHT_NOBITS, 0x3, 5000),
            (1, 0, 9999),
        ]);
        assert_eq!(flash_bytes(&img).unwrap(), 1200);
    }

    #[test]
    fn rejects_garbage() {
        assert!(flash_bytes(b"hello").is_err());
        let mut img = elf32(&[]);
        img[5] = 2;
        assert!(flash_bytes(&img).is_err());
        let mut img = elf32(&[(1, 2, 3)]);
        img.truncate(0x40);
        assert!(flash_bytes(&img).is_err());
    }
}
