//! Flash usage of an ELF image: the summed size of sections that occupy
//! space in the image (`SHF_ALLOC` and not `SHT_NOBITS`): `.text`,
//! `.rodata`, `.data` (its load image), vector tables and so on. And a
//! firmware's RAM figures ([`ram_figures`]): its statics and the stack
//! thread mode runs on.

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

/// A firmware's RAM, read from its ELF32 image (budgets.toml `[ram]`, ADR
/// 0014 D8; the same figures `tools/lib/runner.bash`'s `elf_report` prints).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamFigures {
    /// `.data` + `.bss`: the statics, without the static heaps (`.uninit`).
    pub static_bytes: u64,
    /// The stack thread mode runs on: `__microraku_thread_stack_bottom` ..
    /// `__microraku_thread_stack_top` where the firmware has split stacks
    /// (the RP2040), else cortex-m-rt's `_stack_end` .. `_stack_start`;
    /// `None` without either pair.
    pub thread_stack_bytes: Option<u64>,
    /// The code copied to SRAM at reset: the sizes of the functions between
    /// cortex-m-rt's `__sdata` and `__edata` (the RAM-placed interpreter
    /// loop `vm::run_slice`, what is inlined into it, and the long-branch
    /// thunks to flash; `elf_report`'s `ram-code-bytes`, ADR 0016 D10). On
    /// an ESP firmware (esp-hal's linker scripts) the functions in
    /// `.rwtext`, `_rwtext_start` .. `_rwtext_end` (ADR 0018 D12).
    pub ram_code_bytes: u64,
    /// esp-hal's `_stack_end_cpu0`, the end of the statics where the ESP
    /// firmware's carve starts (ADR 0018 D7); `None` on other firmwares.
    pub stack_end_cpu0: Option<u32>,
}

/// Reads [`RamFigures`] from a little-endian ELF32 image.
pub fn ram_figures(bytes: &[u8]) -> Result<RamFigures, String> {
    if !is_elf(bytes) || bytes.len() < 0x34 {
        return Err("not an ELF file".into());
    }
    if bytes[4] != 1 || bytes[5] != 1 {
        return Err("only little-endian ELF32 is supported".into());
    }
    let u16_at = |o: usize| -> Result<usize, String> {
        bytes
            .get(o..o + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(|| "truncated".to_string())
    };
    let u32_at = |o: usize| -> Result<u32, String> {
        bytes
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "truncated".to_string())
    };
    let shoff = u32_at(0x20)? as usize;
    let (shentsize, shnum, shstrndx) = (u16_at(0x2e)?, u16_at(0x30)?, u16_at(0x32)?);
    // (name offset, type, offset, size, link) of each section.
    let mut sections = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let base = shoff + i * shentsize;
        sections.push((
            u32_at(base)? as usize,
            u32_at(base + 4)?,
            u32_at(base + 16)? as usize,
            u32_at(base + 20)? as usize,
            u32_at(base + 24)? as usize,
        ));
    }
    let name_at = |table: usize, off: usize| -> Result<&[u8], String> {
        let &(_, _, start, size, _) = sections.get(table).ok_or("no string table")?;
        let s = bytes
            .get(start + off..start + size)
            .ok_or("string out of range")?;
        Ok(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
    };
    let mut static_bytes = 0u64;
    let mut symbols = [None::<u32>; 9];
    const NAMES: [&[u8]; 9] = [
        b"__microraku_thread_stack_bottom",
        b"__microraku_thread_stack_top",
        b"_stack_end",
        b"_stack_start",
        b"__sdata",
        b"__edata",
        b"_rwtext_start",
        b"_rwtext_end",
        b"_stack_end_cpu0",
    ];
    // (address without the Thumb bit, size) of every FUNC symbol.
    let mut funcs = Vec::new();
    for &(name, ty, off, size, link) in &sections {
        let n = name_at(shstrndx, name)?;
        if n == b".data" || n == b".bss" {
            static_bytes += size as u64;
        }
        if ty == SHT_SYMTAB {
            for e in (off..off + size).step_by(16) {
                let sym = name_at(link, u32_at(e)? as usize)?;
                if let Some(k) = NAMES.iter().position(|&w| w == sym) {
                    symbols[k] = Some(u32_at(e + 4)?);
                } else if bytes.get(e + 12).is_some_and(|i| i & 0xF == STT_FUNC) {
                    funcs.push((u32_at(e + 4)? & !1, u64::from(u32_at(e + 8)?)));
                }
            }
        }
    }
    let span = |lo: Option<u32>, hi: Option<u32>| Some(u64::from(hi?.checked_sub(lo?)?));
    // esp-hal defines `__sdata` and `__edata` as absolute zeros; its RAM
    // code is `.rwtext`.
    let ram_code = match (symbols[6], symbols[7]) {
        (Some(lo), Some(hi)) => (Some(lo), Some(hi)),
        _ => (symbols[4], symbols[5]),
    };
    let ram_code_bytes = match ram_code {
        (Some(lo), Some(hi)) => funcs
            .iter()
            .filter(|&&(a, _)| (lo..hi).contains(&a))
            .map(|&(_, n)| n)
            .sum(),
        _ => 0,
    };
    Ok(RamFigures {
        static_bytes,
        thread_stack_bytes: span(symbols[0], symbols[1]).or(span(symbols[2], symbols[3])),
        ram_code_bytes,
        stack_end_cpu0: symbols[8],
    })
}

const SHT_SYMTAB: u32 = 2;
const STT_FUNC: u8 = 2;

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

    /// An ELF32 image with named sections (name, type, size) and, when
    /// `symbols` is not empty, a symbol table holding them (name, value).
    fn named(sections: &[(&str, u32, u32)], symbols: &[(&str, u32)]) -> Vec<u8> {
        named_funcs(sections, symbols, &[])
    }

    /// [`named`] with FUNC symbols as well (name, value, size).
    fn named_funcs(
        sections: &[(&str, u32, u32)],
        symbols: &[(&str, u32)],
        funcs: &[(&str, u32, u32)],
    ) -> Vec<u8> {
        // Contents: the section names, the symbol names, the symbols.
        let mut shstr = vec![0u8];
        let mut strtab = vec![0u8];
        let mut syms = vec![0u8; 16];
        let mut all: Vec<(String, u32, u32)> = sections
            .iter()
            .map(|&(n, t, s)| (n.to_string(), t, s))
            .collect();
        if !symbols.is_empty() || !funcs.is_empty() {
            let all_syms = symbols
                .iter()
                .map(|&(n, v)| (n, v, 0, 0))
                .chain(funcs.iter().map(|&(n, v, s)| (n, v, s, STT_FUNC)));
            for (n, v, size, info) in all_syms {
                let mut e = vec![0u8; 16];
                e[..4].copy_from_slice(&(strtab.len() as u32).to_le_bytes());
                e[4..8].copy_from_slice(&v.to_le_bytes());
                e[8..12].copy_from_slice(&size.to_le_bytes());
                e[12] = info;
                syms.extend(e);
                strtab.extend(n.bytes());
                strtab.push(0);
            }
            all.push((".symtab".into(), SHT_SYMTAB, 0));
            all.push((".strtab".into(), 3, 0));
        }
        all.push((".shstrtab".into(), 3, 0));
        let names: Vec<u32> = all
            .iter()
            .map(|(n, ..)| {
                let o = shstr.len() as u32;
                shstr.extend(n.bytes());
                shstr.push(0);
                o
            })
            .collect();
        let shnum = all.len() + 1;
        let shoff = 0x34u32;
        let data = shoff as usize + shnum * 40;
        let mut b = vec![0u8; data];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 1;
        b[5] = 1;
        b[0x20..0x24].copy_from_slice(&shoff.to_le_bytes());
        b[0x2e..0x30].copy_from_slice(&40u16.to_le_bytes());
        b[0x30..0x32].copy_from_slice(&(shnum as u16).to_le_bytes());
        b[0x32..0x34].copy_from_slice(&((shnum - 1) as u16).to_le_bytes());
        let symtab = shnum - 3;
        for (i, (n, ty, size)) in all.iter().enumerate() {
            let (off, size, link) = match n.as_str() {
                ".symtab" => (b.len(), syms.len(), symtab + 1),
                ".strtab" => (b.len(), strtab.len(), 0),
                ".shstrtab" => (b.len(), shstr.len(), 0),
                _ => (0, *size as usize, 0),
            };
            match n.as_str() {
                ".symtab" => b.extend(&syms),
                ".strtab" => b.extend(&strtab),
                ".shstrtab" => b.extend(&shstr),
                _ => {}
            }
            let sh = shoff as usize + (i + 1) * 40;
            b[sh..sh + 4].copy_from_slice(&names[i].to_le_bytes());
            b[sh + 4..sh + 8].copy_from_slice(&ty.to_le_bytes());
            b[sh + 16..sh + 20].copy_from_slice(&(off as u32).to_le_bytes());
            b[sh + 20..sh + 24].copy_from_slice(&(size as u32).to_le_bytes());
            b[sh + 24..sh + 28].copy_from_slice(&(link as u32).to_le_bytes());
        }
        b
    }

    #[test]
    fn ram_figures_of_both_stack_layouts() {
        let secs = [
            (".text", 1, 1000),
            (".data", 1, 300),
            (".bss", SHT_NOBITS, 40),
            (".uninit", SHT_NOBITS, 65536),
        ];
        // One stack (the RP2350): cortex-m-rt's symbols.
        let one = named(
            &secs,
            &[
                ("_stack_end", 0x2007_58a0),
                ("_stack_start", 0x2008_2000),
                ("main", 1),
            ],
        );
        assert_eq!(
            ram_figures(&one).unwrap(),
            RamFigures {
                static_bytes: 340,
                thread_stack_bytes: Some(51_040),
                ram_code_bytes: 0,
                stack_end_cpu0: None,
            }
        );
        // Split stacks (the RP2040): the thread stack's own symbols win.
        let split = named(
            &secs,
            &[
                ("_stack_end", 0x2004_1000),
                ("_stack_start", 0x2004_2000),
                ("__microraku_thread_stack_bottom", 0x2000_0000),
                ("__microraku_thread_stack_top", 0x2000_8000),
            ],
        );
        assert_eq!(
            ram_figures(&split).unwrap().thread_stack_bytes,
            Some(32_768)
        );
        // Neither pair: no thread stack figure.
        let none = named(&secs, &[]);
        assert_eq!(
            ram_figures(&none).unwrap(),
            RamFigures {
                static_bytes: 340,
                thread_stack_bytes: None,
                ram_code_bytes: 0,
                stack_end_cpu0: None,
            }
        );
        assert!(ram_figures(b"hello").is_err());
    }

    #[test]
    fn ram_code_is_the_functions_in_data() {
        // `run_slice` (Thumb bit set) and a thunk inside `__sdata..__edata`,
        // `main` in flash.
        let img = named_funcs(
            &[(".text", 1, 1000), (".data", 1, 300)],
            &[("__sdata", 0x2000_0000), ("__edata", 0x2000_4000)],
            &[
                ("run_slice", 0x2000_0001, 15_000),
                ("__ThumbV6MPILongThunk_alloc", 0x2000_3c01, 12),
                ("main", 0x1000_0101, 500),
            ],
        );
        assert_eq!(ram_figures(&img).unwrap().ram_code_bytes, 15_012);
    }

    #[test]
    fn esp_firmwares_use_rwtext_and_stack_end_cpu0() {
        // esp-hal: `__sdata`/`__edata` are absolute zeros, RAM code is
        // `.rwtext`, the statics end at `_stack_end_cpu0`.
        let img = named_funcs(
            &[(".text", 1, 1000), (".data", 1, 300)],
            &[
                ("__sdata", 0),
                ("__edata", 0),
                ("_rwtext_start", 0x4080_07bc),
                ("_rwtext_end", 0x4080_4fb8),
                ("_stack_end_cpu0", 0x4080_8830),
            ],
            &[
                ("run_slice", 0x4080_07bc, 14_960),
                ("handle_interrupts", 0x4080_45b8, 294),
                ("main", 0x4200_0100, 500),
            ],
        );
        let r = ram_figures(&img).unwrap();
        assert_eq!(r.ram_code_bytes, 15_254);
        assert_eq!(r.stack_end_cpu0, Some(0x4080_8830));
    }
}
