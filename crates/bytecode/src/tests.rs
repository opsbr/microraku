//! Round-trip, verifier and fuzz tests.

use alloc::vec;
use alloc::vec::Vec;

use crate::image::{self, code, global, hdr, image_ref_offset, kind, reseal, word_at};
use crate::op::{self, abc, abx, asbx, ext, sax, Format, Op};
use crate::*;

/// A small but representative image: main calls a closure that captures a
/// register, uses a string, a number, a global, a method call with a cache
/// slot, a jump and an exception handler.
fn sample() -> Vec<u8> {
    let mut b = ImageBuilder::new();
    b.set_source("sample.raku");
    let s = b.add_str("héllo");
    let n = b.add_num(1.5);
    let ks = b.add_const(s).unwrap();
    let kn = b.add_const(n).unwrap();
    let sname = b.add_str("elems");
    let kname = b.add_const(sname).unwrap();
    let g = b.add_global("&say", 0).unwrap();
    let gx = b.add_global("$x", global::DEFINE | global::EXPORT).unwrap();
    let cache = b.add_caches(1).unwrap();
    // child: returns upvalue 0 + its argument
    let child = CodeDesc {
        name: Some("child".into()),
        nregs: 2,
        nreq: 1,
        flags: code::F_SIMPLE,
        upvals: vec![0],
        code: vec![
            abc(Op::GetUpval, 1, 0, 0),
            abc(Op::Add, 0, 0, 1),
            abc(Op::Ret, 0, 0, 0),
        ],
        lines: vec![(0, 3)],
        ..Default::default()
    };
    let cref = b.add_code(&child).unwrap();
    let kc = b.add_const(cref).unwrap();
    let main = CodeDesc {
        name: None,
        nregs: 6,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            asbx(Op::LoadI, 0, 41),       // 0
            abx(Op::Closure, 1, kc),      // 1
            asbx(Op::LoadI, 2, 1),        // 2
            abc(Op::Call, 1, 1, 0),       // 3: r1 = child(1)
            abx(Op::LoadK, 3, ks),        // 4
            abx(Op::LoadK, 4, kn),        // 5
            abx(Op::SetGlobal, 1, gx),    // 6
            abx(Op::GetGlobal, 5, g),     // 7
            abc(Op::CallMethod, 3, 0, 0), // 8
            ext(kname, cache),            // 9
            asbx(Op::JmpTrue, 3, 1),      // 10 -> 12
            abc(Op::Throw, 3, 0, 0),      // 11
            sax(Op::Jmp, 0),              // 12 -> 13
            abc(Op::Ret, 1, 0, 0),        // 13
        ],
        exc: vec![ExcEntry {
            start: 4,
            end: 12,
            handler: 13,
            reg: 1,
        }],
        lines: vec![(0, 1), (4, 2), (10, 5)],
        ..Default::default()
    };
    let mref = b.add_code(&main).unwrap();
    b.set_main(mref);
    b.finish().unwrap()
}

/// An image using the format-1.2 additions (ADR 0011): an `INT` data
/// object, `NCOERCE`, `MMIOREAD` and `MMIOWRITE`.
fn sample_1_2() -> Vec<u8> {
    let mut b = ImageBuilder::new();
    let big = b.add_int(1 << 40);
    let kbig = b.add_const(big).unwrap();
    let neg = b.add_int(i64::MIN);
    let kneg = b.add_const(neg).unwrap();
    let name = b.add_str("SIO.cpuid");
    let kname = b.add_const(name).unwrap();
    let main = CodeDesc {
        name: None,
        nregs: 4,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            abx(Op::LoadK, 0, kbig),                        // 0
            abx(Op::LoadK, 1, kneg),                        // 1
            abc(Op::NCoerce, 0, op::native::UINT8, 0),      // 2
            ext(kname, 0),                                  // 3
            abc(Op::MmioRead, 2, 1, op::MMIO_SIGNED as u8), // 4
            ext(kname, 0x28),                               // 5
            abc(Op::MmioWrite, 1, 2, 0),                    // 6
            ext(kname, 0xFFFC),                             // 7
            abc(Op::Ret, 2, 0, 0),                          // 8
        ],
        ..Default::default()
    };
    let mref = b.add_code(&main).unwrap();
    b.set_main(mref);
    b.finish().unwrap()
}

#[test]
fn format_1_2_round_trip() {
    let bytes = sample_1_2();
    let img = Image::from_bytes(&bytes).unwrap();
    assert_eq!(img.int_at(image_ref_offset(img.constant(0))), 1 << 40);
    assert_eq!(img.int_at(image_ref_offset(img.constant(1))), i64::MIN);
    let text = disasm::disassemble(&img);
    assert!(text.contains("LOADK r0 K0 ; 1099511627776"), "{text}");
    assert!(
        text.contains("LOADK r1 K1 ; -9223372036854775808"),
        "{text}"
    );
    assert!(text.contains("NCOERCE r0 uint8 ; \"SIO.cpuid\""), "{text}");
    assert!(
        text.contains("MMIOREAD r2 r1 int32 ; \"SIO.cpuid\" +40"),
        "{text}"
    );
    assert!(
        text.contains("MMIOWRITE r1 r2 uint32 ; \"SIO.cpuid\" +65532"),
        "{text}"
    );
    // Small values never become INT objects.
    let mut b = ImageBuilder::new();
    assert_eq!(b.add_int(5), image::small_int(5));
    assert_eq!(b.add_int(-(1 << 30)), image::small_int(-(1 << 30)));
    assert!(image::is_image_ref(b.add_int(1 << 30)));
    assert_eq!(b.add_int(1 << 30), b.add_int(1 << 30));
}

#[test]
fn rejects_bad_format_1_2_objects_and_operands() {
    let good = sample_1_2();
    let main = main_code_off(&good);
    let insn = |pc: usize| main + code::CODE * 4 + pc * 4;
    let reject = |b: &mut Vec<u8>, what: &str| {
        reseal(b);
        let e = Image::from_bytes(b).err();
        assert!(e.is_some(), "accepted: {what}");
        e.unwrap()
    };
    // An INT object holding a small value is not canonical.
    let mut b = good.clone();
    let int_off = image_ref_offset(word_at(&b, word_at(&b, hdr::CONST_OFF * 4) as usize));
    set_word(&mut b, int_off + 4, 5);
    set_word(&mut b, int_off + 8, 0);
    assert!(matches!(
        reject(&mut b, "small INT"),
        VerifyError::Object { .. }
    ));
    // -1 is small too.
    let mut b = good.clone();
    set_word(&mut b, int_off + 4, u32::MAX);
    set_word(&mut b, int_off + 8, u32::MAX);
    assert!(matches!(
        reject(&mut b, "INT -1"),
        VerifyError::Object { .. }
    ));
    // Wrong size.
    let mut b = good.clone();
    set_word(&mut b, int_off, kind::INT as u32 | 4 << 8);
    reject(&mut b, "INT of 4 words");
    // NCOERCE native codes 0 and 10.
    for code in [0u8, op::native::MAX + 1] {
        let mut b = good.clone();
        set_word(&mut b, insn(2), abc(Op::NCoerce, 0, code, 0));
        let e = reject(&mut b, "native code");
        assert!(
            matches!(
                e,
                VerifyError::Insn {
                    what: "bad native type code",
                    ..
                }
            ),
            "{e:?}"
        );
    }
    // NCOERCE with a cache slot or a non-string name.
    let mut b = good.clone();
    set_word(&mut b, insn(3), ext(2, 1));
    reject(&mut b, "NCOERCE Cx");
    let mut b = good.clone();
    set_word(&mut b, insn(3), ext(0, 0));
    reject(&mut b, "NCOERCE name is an Int");
    // MMIO: flags, alignment, registers.
    let mut b = good.clone();
    set_word(&mut b, insn(4), abc(Op::MmioRead, 2, 1, 2));
    let e = reject(&mut b, "MMIO flags");
    assert!(
        matches!(
            e,
            VerifyError::Insn {
                what: "bad MMIO flags",
                ..
            }
        ),
        "{e:?}"
    );
    let mut b = good.clone();
    set_word(&mut b, insn(5), ext(2, 0x2A));
    let e = reject(&mut b, "MMIO offset");
    assert!(
        matches!(
            e,
            VerifyError::Insn {
                what: "misaligned MMIO register offset",
                ..
            }
        ),
        "{e:?}"
    );
    let mut b = good.clone();
    set_word(&mut b, insn(6), abc(Op::MmioWrite, 4, 2, 0));
    reject(&mut b, "MMIO register out of range");
}

#[test]
fn round_trip() {
    let bytes = sample();
    let img = Image::from_bytes(&bytes).unwrap();
    assert_eq!(img.source_name(), Some("sample.raku"));
    assert_eq!(img.global_count(), 2);
    assert_eq!(img.global(0).name, "&say");
    assert_eq!(img.global(1).name, "$x");
    assert_eq!(img.global(1).flags, global::DEFINE | global::EXPORT);
    assert_eq!(img.ncache(), 1);
    let s = img.str_at(image_ref_offset(img.constant(0)));
    assert_eq!(s.bytes, "héllo".as_bytes());
    assert_eq!(s.chars, 5);
    assert_eq!(img.num_at(image_ref_offset(img.constant(1))), 1.5);
    let main = img.code_at(img.main().unwrap());
    assert_eq!(main.nregs(), 6);
    assert_eq!(main.ncode(), 14);
    assert_eq!(main.line_of(0), 1);
    assert_eq!(main.line_of(5), 2);
    assert_eq!(main.line_of(13), 5);
    assert_eq!(main.nexc(), 1);
    assert_eq!(main.exc(0).handler, 13);
    let codes: Vec<_> = img.objects().filter(|o| o.1 == kind::CODE).collect();
    assert_eq!(codes.len(), 2);
    let child = img.code_at(codes[0].0);
    assert_eq!(child.name(), Some("child"));
    assert_eq!(child.nupvals(), 1);
    assert_eq!(child.upval(0), 0);
    let text = disasm::disassemble(&img);
    assert!(
        text.contains("CALLM r3 pos=0 named=0 ; \"elems\" cache=0"),
        "{text}"
    );
    assert!(text.contains("JT r3 -> 12"), "{text}");
}

#[test]
fn builder_dedups() {
    let mut b = ImageBuilder::new();
    assert_eq!(b.add_str("a"), b.add_str("a"));
    assert_ne!(b.add_str("a"), b.add_str("b"));
    assert_eq!(b.add_num(2.0), b.add_num(2.0));
    let k = b.add_const(5).unwrap();
    assert_eq!(b.add_const(5).unwrap(), k);
}

fn set_word(bytes: &mut [u8], off: usize, w: u32) {
    bytes[off..off + 4].copy_from_slice(&w.to_le_bytes());
}

fn main_code_off(bytes: &[u8]) -> usize {
    image_ref_offset(word_at(bytes, hdr::MAIN * 4))
}

#[test]
fn rejects_bad_header() {
    let good = sample();
    assert!(matches!(
        Image::from_bytes(&good[..10]),
        Err(VerifyError::Truncated)
    ));
    let mut b = good.clone();
    b[0] = b'X';
    assert_eq!(Image::from_bytes(&b).err(), Some(VerifyError::BadMagic));
    // Version mismatch fails cleanly with both versions in the message.
    let mut b = good.clone();
    set_word(&mut b, hdr::VERSION * 4, 2 << 16);
    let e = Image::from_bytes(&b).err().unwrap();
    assert!(matches!(e, VerifyError::Version { .. }));
    let msg = e.render();
    assert!(msg.contains("version 2.0"), "{msg}");
    assert!(msg.contains("expects 1.3"), "{msg}");
    // Newer minor version.
    let mut b = good.clone();
    set_word(&mut b, hdr::VERSION * 4, 1 << 16 | 7);
    assert!(matches!(
        Image::from_bytes(&b),
        Err(VerifyError::Version { .. })
    ));
    // Corruption is caught by the checksum.
    let mut b = good.clone();
    let last = b.len() - 1;
    b[last] ^= 1;
    assert_eq!(Image::from_bytes(&b).err(), Some(VerifyError::Checksum));
    // Unknown flags.
    let mut b = good.clone();
    set_word(&mut b, hdr::FLAGS * 4, 0x80);
    reseal(&mut b);
    assert_eq!(Image::from_bytes(&b).err(), Some(VerifyError::Flags));
}

/// Patches main's instruction `pc`, reseals, and returns the error.
fn patch_main(pc: usize, w: u32) -> VerifyError {
    let mut b = sample();
    let off = main_code_off(&b) + (code::CODE + pc) * 4;
    set_word(&mut b, off, w);
    reseal(&mut b);
    Image::from_bytes(&b)
        .err()
        .expect("patched image must be rejected")
}

fn what(e: VerifyError) -> &'static str {
    match e {
        VerifyError::Insn { what, .. } => what,
        _ => "<not an insn error>",
    }
}

#[test]
fn rejects_bad_instructions() {
    assert_eq!(
        what(patch_main(0, abc(Op::Move, 6, 0, 0))),
        "register out of range"
    );
    assert_eq!(what(patch_main(0, 0xEE)), "unknown opcode");
    assert_eq!(
        what(patch_main(4, abx(Op::LoadK, 3, 999))),
        "constant index out of range"
    );
    assert_eq!(
        what(patch_main(1, abx(Op::Closure, 1, 0))),
        "constant is not a code object"
    );
    assert_eq!(
        what(patch_main(7, abx(Op::GetGlobal, 5, 9))),
        "global index out of range"
    );
    assert_eq!(
        what(patch_main(10, asbx(Op::JmpTrue, 3, 50))),
        "jump target out of range"
    );
    // Into the middle of the CALLM + extension pair.
    assert_eq!(
        what(patch_main(10, asbx(Op::JmpTrue, 3, -2))),
        "jump target out of range"
    );
    assert_eq!(
        what(patch_main(3, abc(Op::Call, 1, 3, 1))),
        "call registers out of range"
    );
    assert_eq!(
        what(patch_main(9, ext(1, 0))),
        "name constant is not a string"
    );
    assert_eq!(
        what(patch_main(9, ext(2, 5))),
        "inline-cache slot out of range"
    );
    assert_eq!(
        what(patch_main(0, abc(Op::GetUpval, 0, 0, 0))),
        "upvalue index out of range"
    );
    assert_eq!(
        what(patch_main(13, abc(Op::Move, 0, 0, 0))),
        "code does not end in RET, THROW or JMP"
    );
    assert_eq!(
        what(patch_main(0, abc(Op::ArgPos, 0, 0, 0))),
        "argument binding in code with simple arguments"
    );
}

#[test]
fn rejects_closure_capture_out_of_range() {
    // Child captures register 9 of main, which has 6 registers.
    let mut b = ImageBuilder::new();
    let child = CodeDesc {
        nregs: 1,
        flags: code::F_SIMPLE,
        upvals: vec![9],
        code: vec![abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let cr = b.add_code(&child).unwrap();
    let k = b.add_const(cr).unwrap();
    let main = CodeDesc {
        nregs: 6,
        flags: code::F_SIMPLE,
        code: vec![abx(Op::Closure, 0, k), abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let m = b.add_code(&main).unwrap();
    b.set_main(m);
    let bytes = b.finish().unwrap();
    assert_eq!(
        what(Image::from_bytes(&bytes).err().unwrap()),
        "closure captures a register or upvalue out of range"
    );
}

#[test]
fn rejects_static_load_of_closure_code() {
    let mut b = ImageBuilder::new();
    let child = CodeDesc {
        nregs: 1,
        flags: code::F_SIMPLE,
        upvals: vec![0],
        code: vec![abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let cr = b.add_code(&child).unwrap();
    let k = b.add_const(cr).unwrap();
    let main = CodeDesc {
        nregs: 1,
        flags: code::F_SIMPLE,
        code: vec![abx(Op::LoadK, 0, k), abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let m = b.add_code(&main).unwrap();
    b.set_main(m);
    let bytes = b.finish().unwrap();
    assert!(Image::from_bytes(&bytes).is_err());
}

#[test]
fn every_opcode_has_a_name_and_round_trips() {
    for &op in Op::ALL {
        assert_eq!(Op::from_u8(op as u8), Some(op));
        assert!(!op.name().is_empty());
    }
    assert!(Op::from_u8(255).is_none());
}

#[test]
fn encoding_helpers() {
    let w = asbx(Op::JmpTrue, 7, -3);
    assert_eq!(op::a(w), 7);
    assert_eq!(op::sbx(w), -3);
    let w = sax(Op::Jmp, -100_000);
    assert_eq!(op::sax_of(w), -100_000);
    let w = ext(0x1234, 0xABCD);
    assert_eq!(op::ext_k(w), 0x1234);
    assert_eq!(op::ext_c(w), 0xABCD);
    assert_eq!(image::crc32(b"123456789"), 0xCBF4_3926);
}

/// xorshift32: a tiny deterministic generator for the fuzz loop.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

/// An oracle independent of the verifier's code paths: for an accepted
/// image, decode every instruction again and check the operand invariants
/// the interpreter relies on.
fn oracle_ok(bytes: &[u8]) -> bool {
    containers_ok(bytes) && code_ok(bytes)
}

/// The oracle for format-1.3 containers and constant words (ADR 0016 D2,
/// D3), written against the object list rather than the verifier's bitmap.
fn containers_ok(bytes: &[u8]) -> bool {
    let img = ImageView::unchecked(bytes);
    let objs: Vec<(usize, u8)> = img.objects().collect();
    let kind_at = |w: u32| -> Option<u8> {
        if w & 7 != 0b010 || w >> 29 != 0 {
            return None;
        }
        let off = ((w >> 3) & 0x03FF_FFFC) as usize;
        objs.iter().find(|&&(o, _)| o == off).map(|&(_, k)| k)
    };
    let is_cont = |k: u8| matches!(k, kind::LIST | kind::MAP | kind::PAIR);
    // A reference: C exactly for containers, never I without C.
    let ref_ok = |w: u32| -> Option<u8> {
        let k = kind_at(w)?;
        let c = w & image::REF_C != 0;
        let i = w & image::REF_I != 0;
        (c == is_cont(k) && (!i || c)).then_some(k)
    };
    let elem_ok = |w: u32, owner: usize, holes: bool| -> bool {
        if w & 1 == 1 {
            return true;
        }
        if w == 0 {
            return holes;
        }
        if w & 7 == 0b110 {
            return w == image::imm::NIL || w == image::imm::TRUE || w == image::imm::FALSE;
        }
        match ref_ok(w) {
            Some(k) if is_cont(k) => (((w >> 3) & 0x03FF_FFFC) as usize) < owner,
            Some(k) => matches!(k, kind::STR | kind::NUM | kind::INT),
            None => false,
        }
    };
    let minor = word_at(bytes, hdr::VERSION * 4) & 0xFFFF;
    for &(off, k) in &objs {
        if !is_cont(k) {
            continue;
        }
        if minor < 3 {
            return false;
        }
        match k {
            kind::LIST => {
                let f = img.list_flags(off);
                if f > 2 {
                    return false;
                }
                for i in 0..img.list_len(off) {
                    if !elem_ok(img.list_elem(off, i), off, f == image::list::ARRAY) {
                        return false;
                    }
                }
            }
            kind::PAIR => {
                if img.size_words_at(off) != 3 {
                    return false;
                }
                let (a, b) = img.pair_at(off);
                if !elem_ok(a, off, false) || !elem_ok(b, off, false) {
                    return false;
                }
            }
            _ => {
                let n = img.map_len(off);
                if img.map_flags(off) > 1 || img.size_words_at(off) != 2 + 2 * n + n.div_ceil(2) {
                    return false;
                }
                let mut keys: Vec<&[u8]> = Vec::new();
                for i in 0..n {
                    let (key, v) = img.map_entry(off, i);
                    if ref_ok(key) != Some(kind::STR) || !elem_ok(v, off, false) {
                        return false;
                    }
                    keys.push(img.str_at(image_ref_offset(key)).bytes);
                }
                let mut order: Vec<usize> = (0..n).map(|j| img.map_index(off, j)).collect();
                if order.iter().any(|&e| e >= n) {
                    return false;
                }
                if order.windows(2).any(|p| keys[p[0]] >= keys[p[1]]) {
                    return false;
                }
                order.sort_unstable();
                order.dedup();
                if order.len() != n {
                    return false;
                }
            }
        }
    }
    // Constant words never carry I; references follow the C rule.
    (0..img.const_count()).all(|i| {
        let w = img.constant(i);
        w & 7 != 0b010 || (w & image::REF_I == 0 && ref_ok(w).is_some())
    })
}

fn code_ok(bytes: &[u8]) -> bool {
    let img = ImageView::unchecked(bytes);
    let mut caches_seen = Vec::new();
    for (off, k) in img.objects() {
        if k == kind::INT {
            // Canonical: never a value that fits a small Int.
            let v = img.int_at(off);
            if (image::SMALL_INT_MIN..=image::SMALL_INT_MAX).contains(&v) {
                return false;
            }
        }
        if k != kind::CODE {
            continue;
        }
        let c = img.code_at(off);
        let n = c.nregs();
        let mut pc = 0;
        while pc < c.ncode() {
            let w = c.insn(pc);
            let Some(op) = Op::from_u8(op::op_byte(w)) else {
                return false;
            };
            let (a, b, cc) = (op::a(w), op::b(w), op::c(w));
            let ok = match op.format() {
                Format::RRR | Format::RRRExtI => a < n && b < n && cc < n,
                Format::RR | Format::RRExt => a < n && b < n,
                Format::Call | Format::CallExt => a + b + 2 * cc < n,
                Format::RK => a < n && op::bx(w) < img.const_count(),
                Format::RIName => {
                    let e = c.insn(pc + 1);
                    a < n && (1..=op::native::MAX as usize).contains(&b) && op::ext_c(e) == 0
                }
                Format::Mmio => {
                    let e = c.insn(pc + 1);
                    a < n && b < n && cc <= 1 && op::ext_c(e) % 4 == 0
                }
                _ => true,
            };
            // Inline-cache slots: in range and used by one site only.
            let cache_ok = if matches!(
                op.format(),
                Format::CallExt | Format::RRExt | Format::RRPairExt
            ) {
                let slot = op::ext_c(c.insn(pc + 1));
                let fresh = !caches_seen.contains(&slot);
                caches_seen.push(slot);
                slot < img.ncache() && fresh
            } else {
                true
            };
            let ok = ok && cache_ok;
            if !ok {
                return false;
            }
            pc += op.format().len();
        }
        if pc != c.ncode() {
            return false;
        }
    }
    true
}

#[test]
fn fuzz_mutated_images_never_panic_or_pass_invalid() {
    for good in [sample(), sample_1_2(), sample_1_3(), sample_1_3_maps()] {
        fuzz_one(good);
    }
}

fn fuzz_one(good: Vec<u8>) {
    let mut rng = Rng(0x2545_F491);
    let mut accepted = 0;
    for i in 0..20_000 {
        let mut b = good.clone();
        let flips = 1 + (rng.next() % 4) as usize;
        for _ in 0..flips {
            let pos = (rng.next() as usize) % b.len();
            let bit = 1u8 << (rng.next() % 8);
            b[pos] ^= bit;
        }
        // Unsealed: the checksum must reject any change.
        if b != good {
            assert!(Image::from_bytes(&b).is_err());
        }
        // Resealed: structural checks must hold without panicking.
        if i % 4 != 0 {
            reseal(&mut b);
        }
        // Truncations too.
        if i % 97 == 0 {
            let cut = (rng.next() as usize) % b.len();
            b.truncate(cut);
        }
        if let Ok(img) = Image::from_bytes(&b) {
            accepted += 1;
            assert!(
                oracle_ok(img.bytes()),
                "accepted an invalid image (iteration {i})"
            );
            // Disassembling an accepted image must not panic either.
            let _ = disasm::disassemble(&img);
        }
    }
    // Some mutations (e.g. in string bytes or immediates) stay valid.
    assert!(accepted > 0);
}

#[test]
fn rejects_shared_inline_cache_slots() {
    // Two method-call sites naming the same cache slot: a GETATTR reading
    // a method cached by a CALLM (or the reverse) would misread it.
    let mut b = ImageBuilder::new();
    let name = b.add_str("x");
    let k = b.add_const(name).unwrap();
    let cache = b.add_caches(2).unwrap();
    let code = |second: u16| CodeDesc {
        name: None,
        nregs: 2,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            abc(Op::CallMethod, 0, 0, 0),
            ext(k, cache),
            abc(Op::GetAttr, 1, 0, 0),
            ext(k, second),
            abc(Op::Ret, 1, 0, 0),
        ],
        ..Default::default()
    };
    let main = b.add_code(&code(cache + 1)).unwrap();
    b.set_main(main);
    let good = b.finish().unwrap();
    assert!(Image::from_bytes(&good).is_ok());
    // The same image with the GETATTR on the CALLM's slot.
    let mut bad = good.clone();
    let off = main_code_off(&bad) + (code::CODE + 3) * 4;
    set_word(&mut bad, off, ext(k, cache));
    reseal(&mut bad);
    assert_eq!(
        what(Image::from_bytes(&bad).err().expect("rejected")),
        "inline-cache slot shared by two sites"
    );
}

#[test]
fn boundary_bitmap_is_cleared_between_code_objects() {
    // The verifier reuses one instruction-boundary bitmap for every code
    // object. A larger object with a boundary at pc 1, then one whose pc 1
    // is the extension word of a two-word instruction: a jump there must
    // be rejected, not accepted on the first object's stale bit.
    let mut b = ImageBuilder::new();
    let name = b.add_str("x");
    let k = b.add_const(name).unwrap();
    let cache = b.add_caches(1).unwrap();
    let big = CodeDesc {
        name: None,
        nregs: 1,
        flags: code::F_SIMPLE,
        code: vec![
            asbx(Op::LoadI, 0, 1),
            asbx(Op::LoadI, 0, 2),
            asbx(Op::LoadI, 0, 3),
            abc(Op::Ret, 0, 0, 0),
        ],
        ..Default::default()
    };
    b.add_code(&big).unwrap();
    let main = CodeDesc {
        name: None,
        nregs: 2,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            abc(Op::CallMethod, 0, 0, 0),
            ext(k, cache),
            sax(Op::Jmp, 0),
            abc(Op::Ret, 0, 0, 0),
        ],
        ..Default::default()
    };
    let m = b.add_code(&main).unwrap();
    b.set_main(m);
    let good = b.finish().unwrap();
    assert!(Image::from_bytes(&good).is_ok());
    // JMP at pc 2 to pc 1 (offset -2 from pc 3): inside CALLM.
    let mut bad = good.clone();
    let off = main_code_off(&bad) + (code::CODE + 2) * 4;
    set_word(&mut bad, off, sax(Op::Jmp, -2));
    reseal(&mut bad);
    assert_eq!(
        what(Image::from_bytes(&bad).err().expect("rejected")),
        "jump target out of range"
    );
}

#[test]
fn constants_must_point_at_object_starts() {
    let good = sample();
    let img = Image::from_bytes(&good).unwrap();
    let k0 = img.constant(0);
    let const_off = word_at(&good, hdr::CONST_OFF * 4) as usize;
    let bad_ref = |w: u32| {
        let mut bad = good.clone();
        set_word(&mut bad, const_off, w);
        reseal(&mut bad);
        Image::from_bytes(&bad).err()
    };
    // Into the middle of the string object, or misaligned.
    assert_eq!(
        bad_ref(k0 + (4 << 3)),
        Some(VerifyError::Constant { index: 0 })
    );
    assert_eq!(
        bad_ref(k0 + (1 << 3)),
        Some(VerifyError::Constant { index: 0 })
    );
    // Past the data area (at the constants table) and before it (header).
    let at = |off: u32| (off << 3) | (k0 & 7);
    assert_eq!(
        bad_ref(at(const_off as u32)),
        Some(VerifyError::Constant { index: 0 })
    );
    assert_eq!(bad_ref(at(0)), Some(VerifyError::Constant { index: 0 }));
}

#[test]
fn scratch_bytes_counts_the_bitmaps() {
    // 1 bit per data word, per cache slot and per instruction word (+1).
    assert_eq!(verify::scratch_bytes(0, 0, 0), 4);
    assert_eq!(verify::scratch_bytes(32 * 4, 32, 31), 12);
    assert_eq!(verify::scratch_bytes(192 * 1024, 0, 0), 6 * 1024 + 4);
    assert_eq!(VerifyError::NoMemory.render(), verify::NO_MEMORY);
}

// ---- format 1.3: LIST, MAP, PAIR (ADR 0016 D2) -----------------------------

use crate::image::{container_ref, imm, list, map, small_int, REF_C, REF_I};

/// Constants 0-3 of [`sample_1_3`]: `((1, 2).Seq, $(3, 4), "x", 2.5e0,
/// 2**40, Nil, True)`, an Array with holes `[1, Any, Any, 4]`, a Map with
/// keys inserted `b, a, c` (an odd count) whose `a` is a Pair holding an
/// itemized empty List, and a Pair `led => 25`.
fn sample_1_3() -> Vec<u8> {
    // Children first: a container refers only to earlier ones.
    let mut b = ImageBuilder::new();
    let seq = b.begin_list(2, list::SEQ).unwrap();
    let item = b.begin_list(2, 0).unwrap();
    let outer = b.begin_list(7, 0).unwrap();
    for (i, v) in [1, 2].into_iter().enumerate() {
        b.set_slot(seq, i, small_int(v)).unwrap();
    }
    for (i, v) in [3, 4].into_iter().enumerate() {
        b.set_slot(item, i, small_int(v)).unwrap();
    }
    let x = b.add_str("x");
    let n = b.add_num(2.5);
    let big = b.add_int(1 << 40);
    let elems = [seq, item | REF_I, x, n, big, imm::NIL, imm::TRUE];
    for (i, w) in elems.into_iter().enumerate() {
        b.set_slot(outer, i, w).unwrap();
    }
    let arr = b.begin_list(4, list::ARRAY).unwrap();
    b.set_slot(arr, 0, small_int(1)).unwrap();
    b.set_slot(arr, 3, small_int(4)).unwrap();
    let empty = b.begin_list(0, 0).unwrap();
    let pair = b.add_pair(small_int(0), empty | REF_I).unwrap();
    let m = b.begin_map(3, 0).unwrap();
    for (i, (k, v)) in [("b", small_int(1)), ("a", pair), ("c", imm::FALSE)]
        .into_iter()
        .enumerate()
    {
        let k = b.add_str(k);
        b.set_slot(m, 2 * i, k).unwrap();
        b.set_slot(m, 2 * i + 1, v).unwrap();
    }
    let led = b.add_str("led");
    let p = b.add_pair(led, small_int(25)).unwrap();
    let ks: Vec<u16> = [outer, arr, m, p]
        .into_iter()
        .map(|w| b.add_const(w).unwrap())
        .collect();
    let mut code: Vec<u32> = ks
        .iter()
        .enumerate()
        .map(|(r, &k)| abx(Op::LoadK, r as u8, k))
        .collect();
    code.push(abc(Op::Ret, 0, 0, 0));
    let main = CodeDesc {
        nregs: 4,
        flags: code::F_SIMPLE | code::F_MAIN,
        code,
        ..Default::default()
    };
    let mref = b.add_code(&main).unwrap();
    b.set_main(mref);
    b.finish().unwrap()
}

/// Maps for the fuzzer: an even and an odd map with nested maps and a
/// Hash-flagged one.
fn sample_1_3_maps() -> Vec<u8> {
    let mut b = ImageBuilder::new();
    let inner = b.begin_map(1, 0).unwrap();
    let outer = b.begin_map(2, map::HASH).unwrap();
    let k = b.add_str("z");
    b.set_slot(inner, 0, k).unwrap();
    b.set_slot(inner, 1, small_int(-1)).unwrap();
    for (i, key) in ["é", "e"].into_iter().enumerate() {
        let kw = b.add_str(key);
        b.set_slot(outer, 2 * i, kw).unwrap();
    }
    b.set_slot(outer, 1, inner).unwrap();
    b.set_slot(outer, 3, inner | REF_I).unwrap();
    let k = b.add_const(outer).unwrap();
    let main = CodeDesc {
        nregs: 1,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![abx(Op::LoadK, 0, k), abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let mref = b.add_code(&main).unwrap();
    b.set_main(mref);
    b.finish().unwrap()
}

#[test]
fn format_1_3_round_trip() {
    let bytes = sample_1_3();
    assert_eq!(word_at(&bytes, hdr::VERSION * 4), 1 << 16 | 3);
    let img = Image::from_bytes(&bytes).unwrap();
    assert!(oracle_ok(&bytes));
    // The outer list: nested Seq, itemized List, leaves.
    let outer = img.constant(0);
    assert!(image::is_container_ref(outer));
    assert_eq!(outer & REF_I, 0);
    let o = image_ref_offset(outer);
    assert_eq!(img.kind_at(o), kind::LIST);
    assert_eq!(img.list_len(o), 7);
    assert_eq!(img.list_flags(o), 0);
    let seq = img.list_elem(o, 0);
    assert_eq!(seq & (REF_C | REF_I), REF_C);
    assert_eq!(img.list_flags(image_ref_offset(seq)), list::SEQ);
    let item = img.list_elem(o, 1);
    assert_eq!(item & (REF_C | REF_I), REF_C | REF_I);
    assert_eq!(img.list_elem(image_ref_offset(item), 1), small_int(4));
    assert_eq!(
        img.str_at(image_ref_offset(img.list_elem(o, 2))).bytes,
        b"x"
    );
    assert_eq!(img.num_at(image_ref_offset(img.list_elem(o, 3))), 2.5);
    assert_eq!(img.int_at(image_ref_offset(img.list_elem(o, 4))), 1 << 40);
    assert_eq!(img.list_elem(o, 5), imm::NIL);
    // Holes in the Array.
    let a = image_ref_offset(img.constant(1));
    assert_eq!(img.list_flags(a), list::ARRAY);
    assert_eq!(img.list_elem(a, 1), imm::EMPTY);
    assert_eq!(img.list_elem(a, 3), small_int(4));
    // The Map: insertion order kept, the index sorted, lookups.
    let m = image_ref_offset(img.constant(2));
    assert_eq!(img.map_len(m), 3);
    let key = |e: usize| img.str_at(image_ref_offset(img.map_entry(m, e).0)).bytes;
    assert_eq!([key(0), key(1), key(2)], [&b"b"[..], b"a", b"c"]);
    assert_eq!(
        [
            img.map_index(m, 0),
            img.map_index(m, 1),
            img.map_index(m, 2)
        ],
        [1, 0, 2]
    );
    assert_eq!(img.map_find(m, b"a"), Some(1));
    assert_eq!(img.map_find(m, b"c"), Some(2));
    assert_eq!(img.map_find(m, b"d"), None);
    assert_eq!(img.map_find(m, b""), None);
    let p = img.map_entry(m, 1).1;
    assert_eq!(img.pair_at(image_ref_offset(p)).0, small_int(0));
    // The Pair.
    let (k, v) = img.pair_at(image_ref_offset(img.constant(3)));
    assert_eq!(img.str_at(image_ref_offset(k)).bytes, b"led");
    assert_eq!(v, small_int(25));
    // Disassembly names containers by kind and size.
    let text = disasm::disassemble(&img);
    assert!(text.contains("LOADK r0 K0 ; List(7)"), "{text}");
    assert!(text.contains("LOADK r1 K1 ; Array(4)"), "{text}");
    assert!(text.contains("LOADK r2 K2 ; Map(3)"), "{text}");
    assert!(text.contains("LOADK r3 K3 ; Pair"), "{text}");
    let maps = sample_1_3_maps();
    let img = Image::from_bytes(&maps).unwrap();
    let m = image_ref_offset(img.constant(0));
    assert_eq!(img.map_flags(m), map::HASH);
    // Byte order: "e" < "é".
    assert_eq!(img.map_find(m, "é".as_bytes()), Some(0));
    assert_eq!(img.map_index(m, 0), 1);
    assert!(disasm::disassemble(&img).contains("; Hash(2)"));
}

#[test]
fn images_without_containers_stay_1_2() {
    // The lowest-minor rule: only a 1.3 object makes an image 1.3.
    for bytes in [sample(), sample_1_2()] {
        assert_eq!(word_at(&bytes, hdr::VERSION * 4), 1 << 16 | 2);
    }
}

/// Patches the word at `off`, reseals, and returns the verifier's verdict.
fn patched(good: &[u8], off: usize, w: u32) -> Result<(), VerifyError> {
    let mut b = good.to_vec();
    set_word(&mut b, off, w);
    reseal(&mut b);
    Image::from_bytes(&b).map(|_| ())
}

#[test]
fn rejects_bad_containers() {
    let good = sample_1_3();
    let img = Image::from_bytes(&good).unwrap();
    let outer = image_ref_offset(img.constant(0));
    let arr = image_ref_offset(img.constant(1));
    let m = image_ref_offset(img.constant(2));
    let pair = image_ref_offset(img.constant(3));
    let seq = image_ref_offset(img.list_elem(outer, 0));
    let item = image_ref_offset(img.list_elem(outer, 1));
    let x = img.list_elem(outer, 2);
    let code_ref = word_at(&good, hdr::MAIN * 4);
    let obj = |at: usize| Err(VerifyError::Object { at: at as u32 });
    let elem = |l: usize, i: usize| l + 8 + i * 4;

    // A LIST in an image declaring 1.2.
    // (the first container in the image is the Seq)
    assert_eq!(patched(&good, hdr::VERSION * 4, 1 << 16 | 2), obj(seq));
    // A forward container reference (the Seq pointing at the outer list).
    assert_eq!(
        patched(&good, elem(seq, 0), container_ref(outer as u32)),
        obj(seq)
    );
    // A reference to itself is not backward either.
    assert_eq!(
        patched(&good, elem(seq, 0), container_ref(seq as u32)),
        obj(seq)
    );
    // A C bit on a string; a container reference without C.
    assert_eq!(patched(&good, elem(outer, 0), x | REF_C), obj(outer));
    assert_eq!(
        patched(&good, elem(outer, 0), image::image_ref(item as u32)),
        obj(outer)
    );
    // I without C (reserved).
    assert_eq!(patched(&good, elem(outer, 0), x | REF_I), obj(outer));
    // I in a constant word.
    let const_off = word_at(&good, hdr::CONST_OFF * 4) as usize;
    assert_eq!(
        patched(&good, const_off, img.constant(0) | REF_I),
        Err(VerifyError::Constant { index: 0 })
    );
    // EMPTY outside an ARRAY list (the outer list, a map value, a pair).
    assert_eq!(patched(&good, elem(outer, 5), imm::EMPTY), obj(outer));
    assert_eq!(patched(&good, m + 12, imm::EMPTY), obj(m));
    assert_eq!(patched(&good, pair + 8, imm::EMPTY), obj(pair));
    // ... and fine inside one.
    assert_eq!(patched(&good, elem(arr, 0), imm::EMPTY), Ok(()));
    // EMPTY_SLIP and code are never elements.
    assert_eq!(patched(&good, elem(arr, 0), imm::EMPTY_SLIP), obj(arr));
    assert_eq!(patched(&good, elem(arr, 0), code_ref), obj(arr));
    // ARRAY|SEQ, and unknown list flags.
    assert_eq!(patched(&good, arr + 4, list::ARRAY | list::SEQ), obj(arr));
    assert_eq!(patched(&good, arr + 4, 4), obj(arr));
    // A LIST of size 1 (no flags word).
    assert_eq!(patched(&good, item, kind::LIST as u32 | 1 << 8), obj(item));
    // PAIR size.
    assert_eq!(patched(&good, pair, kind::PAIR as u32 | 4 << 8), obj(pair));
    // MAP: unknown flags, a size that does not fit n, a non-zero pad, a
    // key that is not a string, an index out of range, unsorted or
    // duplicate index keys.
    assert_eq!(patched(&good, m + 4, 2 << 24 | 3), obj(m));
    assert_eq!(patched(&good, m + 4, 2), obj(m));
    let idx = m + 8 + 3 * 8;
    assert_eq!(patched(&good, idx + 4, 2 | 1 << 16), obj(m));
    assert_eq!(patched(&good, m + 8, small_int(1)), obj(m));
    assert_eq!(patched(&good, m + 8, img.list_elem(outer, 3)), obj(m));
    assert_eq!(patched(&good, idx, 3 | 0 << 16), obj(m));
    assert_eq!(patched(&good, idx, 0 | 1 << 16), obj(m));
    assert_eq!(patched(&good, idx, 1 | 1 << 16), obj(m));
    // Two equal keys (both "b"), whatever the index says.
    let kb = img.map_entry(m, 0).0;
    assert_eq!(patched(&good, m + 8 + 8, kb), obj(m));
    // A container reference into the middle of an object.
    assert_eq!(
        patched(&good, elem(outer, 0), container_ref(seq as u32 + 4)),
        obj(outer)
    );
    // A container where a code object or a string is needed: the main
    // and source references (an instruction operand is tested below).
    assert_eq!(
        patched(&good, hdr::MAIN * 4, container_ref(outer as u32)),
        Err(VerifyError::Main)
    );
    assert_eq!(
        patched(&good, hdr::SOURCE * 4, container_ref(outer as u32)),
        Err(VerifyError::Main)
    );
    assert_eq!(
        patched(&good, hdr::SOURCE * 4, x | REF_C),
        Err(VerifyError::Main)
    );
    // A list declaring 1.4 (newer than this VM) fails on the version.
    assert!(matches!(
        patched(&good, hdr::VERSION * 4, 1 << 16 | 4),
        Err(VerifyError::Version { .. })
    ));
}

#[test]
fn container_names_and_string_operands_must_be_plain() {
    // A CALLM naming a method through a constant that is a container (or
    // a string reference with C set) is refused.
    let mut b = ImageBuilder::new();
    let l = b.begin_list(0, 0).unwrap();
    let kl = b.add_const(l).unwrap();
    let cache = b.add_caches(1).unwrap();
    let main = CodeDesc {
        nregs: 2,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            abx(Op::LoadK, 0, kl),
            abc(Op::CallMethod, 0, 0, 0),
            ext(kl, cache),
            abc(Op::Ret, 0, 0, 0),
        ],
        ..Default::default()
    };
    let mref = b.add_code(&main).unwrap();
    b.set_main(mref);
    let bytes = b.finish().unwrap();
    assert!(matches!(
        Image::from_bytes(&bytes),
        Err(VerifyError::Insn { pc: 1, .. })
    ));
}

#[test]
fn builder_refuses_bad_containers() {
    let mut b = ImageBuilder::new();
    let child = b.begin_list(1, 0).unwrap();
    let parent = b.begin_list(2, 0).unwrap();
    // Forward (child to parent) and self references.
    assert_eq!(
        b.set_slot(child, 0, parent),
        Err(image::BuildError::BadContainer)
    );
    assert_eq!(
        b.set_slot(parent, 0, parent),
        Err(image::BuildError::BadContainer)
    );
    // Backward is fine, itemized too.
    assert_eq!(b.set_slot(parent, 0, child | REF_I), Ok(()));
    // Out of range, a hole outside an Array, I on a string, a code ref.
    assert_eq!(
        b.set_slot(parent, 2, imm::NIL),
        Err(image::BuildError::BadContainer)
    );
    assert_eq!(
        b.set_slot(parent, 1, imm::EMPTY),
        Err(image::BuildError::BadContainer)
    );
    let s = b.add_str("s");
    assert_eq!(
        b.set_slot(parent, 1, s | REF_I),
        Err(image::BuildError::BadContainer)
    );
    assert_eq!(
        b.set_slot(parent, 1, s | REF_C),
        Err(image::BuildError::BadContainer)
    );
    assert_eq!(
        b.set_slot(parent, 1, imm::EMPTY_SLIP),
        Err(image::BuildError::BadContainer)
    );
    // ARRAY|SEQ.
    assert_eq!(
        b.begin_list(1, list::ARRAY | list::SEQ),
        Err(image::BuildError::BadContainer)
    );
    // Map keys must be strings, maps at most 65535 entries.
    let m = b.begin_map(2, 0).unwrap();
    assert_eq!(
        b.set_slot(m, 0, small_int(1)),
        Err(image::BuildError::BadContainer)
    );
    assert_eq!(
        b.begin_map(map::MAX_ENTRIES + 1, 0).err(),
        Some(image::BuildError::TooManyEntries)
    );
    // Duplicate keys fail at finish.
    b.set_slot(m, 0, s).unwrap();
    b.set_slot(m, 2, s).unwrap();
    b.set_slot(m, 1, small_int(1)).unwrap();
    b.set_slot(m, 3, small_int(2)).unwrap();
    assert_eq!(b.finish().err(), Some(image::BuildError::DuplicateKey));
    // An unset key also fails at finish.
    let mut b = ImageBuilder::new();
    b.begin_map(1, 0).unwrap();
    assert_eq!(b.finish().err(), Some(image::BuildError::BadContainer));
}

#[test]
fn copy_from_keeps_sharing_order_and_leaves() {
    // In `src`: outer = (shared, $shared, "s", 1.5e0, 2**40), shared = (7,).
    let mut src = ImageBuilder::new();
    let shared = src.begin_list(1, 0).unwrap();
    let outer = src.begin_list(5, list::SEQ).unwrap();
    src.set_slot(shared, 0, small_int(7)).unwrap();
    let s = src.add_str("s");
    let n = src.add_num(1.5);
    let big = src.add_int(-(1 << 40));
    for (i, w) in [shared, shared | REF_I, s, n, big].into_iter().enumerate() {
        src.set_slot(outer, i, w).unwrap();
    }
    let m = src.begin_map(1, 0).unwrap();
    src.set_slot(m, 0, s).unwrap();
    src.set_slot(shared, 0, outer).unwrap_err(); // forward: refused
    src.set_slot(m, 1, outer).unwrap();
    let p = src.add_pair(s, imm::NIL).unwrap();
    // Into a builder that already has the string "s" and other data.
    let mut dst = ImageBuilder::new();
    let s2 = dst.add_str("s");
    dst.add_str("other");
    let copied = dst.copy_from(&src, outer | REF_I).unwrap();
    assert_eq!(copied & (REF_C | REF_I), REF_C | REF_I);
    let pc = dst.copy_from(&src, p).unwrap();
    assert_eq!(dst.copy_from(&src, small_int(3)).unwrap(), small_int(3));
    assert_eq!(dst.copy_from(&src, s).unwrap(), s2);
    let k = dst.add_const(copied & !REF_I).unwrap();
    let kp = dst.add_const(pc).unwrap();
    let main = CodeDesc {
        nregs: 2,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![
            abx(Op::LoadK, 0, k),
            abx(Op::LoadK, 1, kp),
            abc(Op::Ret, 0, 0, 0),
        ],
        ..Default::default()
    };
    let mref = dst.add_code(&main).unwrap();
    dst.set_main(mref);
    let bytes = dst.finish().unwrap();
    let img = Image::from_bytes(&bytes).unwrap();
    let o = image_ref_offset(img.constant(k as usize));
    assert_eq!(img.list_flags(o), list::SEQ);
    let (a, b) = (img.list_elem(o, 0), img.list_elem(o, 1));
    // One shared object, the I bit per reference.
    assert_eq!(a | REF_I, b);
    assert_eq!(a & REF_I, 0);
    assert_eq!(img.list_elem(image_ref_offset(a), 0), small_int(7));
    // The string deduplicated against the one already there.
    assert_eq!(img.list_elem(o, 2), s2);
    assert_eq!(img.num_at(image_ref_offset(img.list_elem(o, 3))), 1.5);
    assert_eq!(
        img.int_at(image_ref_offset(img.list_elem(o, 4))),
        -(1 << 40)
    );
    let (pk, pv) = img.pair_at(image_ref_offset(img.constant(kp as usize)));
    assert_eq!((pk, pv), (s2, imm::NIL));
    // Copying code is refused.
    let code_ref = word_at(&bytes, hdr::MAIN * 4);
    let mut b2 = ImageBuilder::new();
    b2.add_code(&main).unwrap();
    let mut b3 = ImageBuilder::new();
    assert_eq!(
        b3.copy_from(&b2, code_ref),
        Err(image::BuildError::BadContainer)
    );
}

#[test]
fn copy_from_diamond_stays_backward() {
    // A = (X, B), B = (X): X is reached twice, from A and from B; the
    // copy must still point backward from B to X.
    let mut src = ImageBuilder::new();
    let x = src.begin_list(1, 0).unwrap();
    let bb = src.begin_list(1, 0).unwrap();
    let a = src.begin_list(2, 0).unwrap();
    src.set_slot(a, 0, x).unwrap();
    src.set_slot(a, 1, bb).unwrap();
    src.set_slot(bb, 0, x).unwrap();
    src.set_slot(x, 0, small_int(1)).unwrap();
    let mut dst = ImageBuilder::new();
    let c = dst.copy_from(&src, a).unwrap();
    let k = dst.add_const(c).unwrap();
    let main = CodeDesc {
        nregs: 1,
        flags: code::F_SIMPLE | code::F_MAIN,
        code: vec![abx(Op::LoadK, 0, k), abc(Op::Ret, 0, 0, 0)],
        ..Default::default()
    };
    let mref = dst.add_code(&main).unwrap();
    dst.set_main(mref);
    let bytes = dst.finish().unwrap();
    let img = Image::from_bytes(&bytes).unwrap();
    let ao = image_ref_offset(img.constant(0));
    let bo = image_ref_offset(img.list_elem(ao, 1));
    assert_eq!(img.list_elem(ao, 0), img.list_elem(bo, 0));
}
