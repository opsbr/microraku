//! A text disassembler for verified images (debugging aid; `microraku
//! --disasm`). Built without `core::fmt`.

use alloc::string::String;

use crate::image::{image_ref_offset, imm, is_image_ref, kind, list, map, ImageView, REF_I};
use crate::op::{self, Format, Op};
use crate::verify::push_u32;

fn push_i32(s: &mut String, v: i32) {
    if v < 0 {
        s.push('-');
    }
    push_u32(s, v.unsigned_abs());
}

fn push_u64(s: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        s.push(b as char);
    }
}

/// Appends a readable rendering of a constant value word.
pub fn push_value(s: &mut String, img: &ImageView<'_>, w: u32) {
    if w & 1 == 1 {
        push_i32(s, (w as i32) >> 1);
    } else if is_image_ref(w) {
        let off = image_ref_offset(w);
        match img.kind_at(off) {
            kind::STR => {
                s.push('"');
                let st = img.str_at(off);
                for ch in core::str::from_utf8(st.bytes).unwrap_or("?").chars() {
                    match ch {
                        '"' => s.push_str("\\\""),
                        '\\' => s.push_str("\\\\"),
                        '\n' => s.push_str("\\n"),
                        c => s.push(c),
                    }
                }
                s.push('"');
            }
            kind::NUM => s.push_str("<num>"),
            kind::INT => {
                let v = img.int_at(off);
                if v < 0 {
                    s.push('-');
                }
                push_u64(s, v.unsigned_abs());
            }
            kind::CODE => {
                s.push_str("<code ");
                s.push_str(img.code_at(off).name().unwrap_or("anon"));
                s.push_str(" @");
                push_u32(s, off as u32);
                s.push('>');
            }
            // Containers (format 1.3): the kind and size, not the content
            // (`K3 ; List(256)`); `$` marks an itemized element.
            kind::LIST | kind::MAP | kind::PAIR => {
                if w & REF_I != 0 {
                    s.push('$');
                }
                let k = img.kind_at(off);
                let (name, n) = match k {
                    kind::LIST => {
                        let f = img.list_flags(off);
                        let name = if f & list::SEQ != 0 {
                            "Seq"
                        } else if f & list::ARRAY != 0 {
                            "Array"
                        } else {
                            "List"
                        };
                        (name, Some(img.list_len(off)))
                    }
                    kind::MAP => {
                        let name = if img.map_flags(off) & map::HASH != 0 {
                            "Hash"
                        } else {
                            "Map"
                        };
                        (name, Some(img.map_len(off)))
                    }
                    _ => ("Pair", None),
                };
                s.push_str(name);
                if let Some(n) = n {
                    s.push('(');
                    push_u32(s, n as u32);
                    s.push(')');
                }
            }
            _ => s.push('?'),
        }
    } else {
        s.push_str(match w {
            imm::NIL => "Nil",
            imm::TRUE => "True",
            imm::FALSE => "False",
            imm::EMPTY_SLIP => "Empty",
            _ => "?",
        });
    }
}

/// Disassembles every code object of a verified image.
pub fn disassemble(img: &ImageView<'_>) -> String {
    let mut s = String::new();
    for (off, k) in img.objects() {
        if k != kind::CODE {
            continue;
        }
        let c = img.code_at(off);
        s.push_str("code ");
        s.push_str(c.name().unwrap_or("<anon>"));
        s.push_str(" @");
        push_u32(&mut s, off as u32);
        s.push_str(" regs=");
        push_u32(&mut s, c.nregs() as u32);
        s.push_str(" req=");
        push_u32(&mut s, c.nreq() as u32);
        s.push_str(" opt=");
        push_u32(&mut s, c.nopt() as u32);
        s.push_str(" flags=");
        push_u32(&mut s, c.flags() as u32);
        s.push_str(" upvals=");
        push_u32(&mut s, c.nupvals() as u32);
        s.push_str(" states=");
        push_u32(&mut s, c.nstates() as u32);
        s.push('\n');
        let mut pc = 0;
        while pc < c.ncode() {
            let w = c.insn(pc);
            s.push_str("  ");
            push_u32(&mut s, pc as u32);
            s.push_str("\t[");
            push_u32(&mut s, c.line_of(pc));
            s.push_str("]\t");
            let Some(op) = Op::from_u8(op::op_byte(w)) else {
                s.push_str("???\n");
                pc += 1;
                continue;
            };
            s.push_str(op.name());
            let fmt = op.format();
            let next = pc + fmt.len();
            let (a, b, cc) = (op::a(w) as u32, op::b(w) as u32, op::c(w) as u32);
            let reg = |s: &mut String, r: u32| {
                s.push_str(" r");
                push_u32(s, r);
            };
            match fmt {
                Format::None => {}
                Format::R => reg(&mut s, a),
                Format::RR | Format::RRPair => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                }
                Format::RRR => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                    reg(&mut s, cc);
                }
                Format::RI | Format::RU | Format::RS => {
                    reg(&mut s, a);
                    s.push(' ');
                    push_u32(&mut s, b);
                }
                Format::RK | Format::RKCode | Format::RKStr => {
                    reg(&mut s, a);
                    s.push_str(" K");
                    push_u32(&mut s, op::bx(w) as u32);
                    s.push_str(" ; ");
                    let k = op::bx(w);
                    if k < img.const_count() {
                        push_value(&mut s, img, img.constant(k));
                    }
                }
                Format::RG => {
                    reg(&mut s, a);
                    s.push_str(" G");
                    push_u32(&mut s, op::bx(w) as u32);
                    let g = op::bx(w);
                    if g < img.global_count() {
                        s.push_str(" ; ");
                        s.push_str(img.global(g).name);
                    }
                }
                Format::RsI => {
                    reg(&mut s, a);
                    s.push(' ');
                    push_i32(&mut s, op::sbx(w));
                }
                Format::RJ => {
                    reg(&mut s, a);
                    s.push_str(" -> ");
                    push_i32(&mut s, next as i32 + op::sbx(w));
                }
                Format::J => {
                    s.push_str(" -> ");
                    push_i32(&mut s, next as i32 + op::sax_of(w));
                }
                Format::RRange => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                    s.push_str(" n=");
                    push_u32(&mut s, cc);
                }
                Format::Call | Format::CallExt => {
                    reg(&mut s, a);
                    s.push_str(" pos=");
                    push_u32(&mut s, b);
                    s.push_str(" named=");
                    push_u32(&mut s, cc);
                }
                Format::RRExt | Format::RRPairExt | Format::RRName => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                }
                Format::RIName => {
                    reg(&mut s, a);
                    s.push(' ');
                    s.push_str(op::native::name(b as u8));
                }
                Format::Mmio => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                    s.push_str(if cc as u8 & op::MMIO_SIGNED != 0 {
                        " int32"
                    } else {
                        " uint32"
                    });
                }
                Format::RRRExtI => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                    reg(&mut s, cc);
                }
                Format::RRs8 => {
                    reg(&mut s, a);
                    reg(&mut s, b);
                    s.push_str(" #");
                    push_i32(&mut s, op::sc(w));
                }
                Format::III => {
                    s.push(' ');
                    push_u32(&mut s, a);
                    s.push(' ');
                    push_u32(&mut s, b);
                    s.push(' ');
                    push_u32(&mut s, cc);
                }
            }
            if fmt.has_ext() && pc + 1 < c.ncode() {
                let e = c.insn(pc + 1);
                if fmt == Format::RRRExtI {
                    s.push_str(" ext=");
                    push_u32(&mut s, e);
                } else {
                    s.push_str(" ; ");
                    let k = op::ext_k(e);
                    if k < img.const_count() {
                        push_value(&mut s, img, img.constant(k));
                    }
                    if fmt == Format::Mmio {
                        s.push_str(" +");
                    } else {
                        s.push_str(" cache=");
                    }
                    push_u32(&mut s, op::ext_c(e) as u32);
                }
            }
            s.push('\n');
            pc = next;
        }
        for i in 0..c.nexc() {
            let e = c.exc(i);
            s.push_str("  catch ");
            push_u32(&mut s, e.start as u32);
            s.push_str("..");
            push_u32(&mut s, e.end as u32);
            s.push_str(" -> ");
            push_u32(&mut s, e.handler as u32);
            s.push_str(" r");
            push_u32(&mut s, e.reg as u32);
            s.push('\n');
        }
    }
    s
}
