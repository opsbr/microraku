//! `microraku --print-allocs FILE` (ADR 0015 D6): where a program
//! allocates on the GC heap, from the `allocates` column of the opcode
//! table (`bytecode::op::Allocates`), without running it.
//!
//! One line per instruction site, `FILE:LINE: MNEMONIC CLASS`, sorted by
//! file and line; modules linked into the image are reported under their
//! own file names. By default only the `always` sites; `--print-allocs=all`
//! adds `maybe` (depends on the operands: arithmetic that boxes, coercions,
//! growth) and `frame` (calls: a frame, freed on return, and whatever the
//! callee allocates). The line table has no columns, so neither does the
//! report.

use bytecode::image::kind;
use bytecode::op::{Allocates, Op};
use bytecode::Image;

/// The report for the program image `img`, whose own source is `name`.
pub fn report(img: &[u8], name: &str, all: bool) -> Result<String, String> {
    let view = Image::from_bytes(img).map_err(|e| format!("microraku: {}", e.render()))?;
    let mut sites: Vec<(&str, u32, usize, usize, Op)> = Vec::new();
    for (off, k) in view.objects() {
        if k != kind::CODE {
            continue;
        }
        let code = view.code_at(off);
        let file = vm_core::vm::unit_source(&view, off as u32)
            .or(view.source_name())
            .unwrap_or(name);
        let mut pc = 0;
        while pc < code.ncode() {
            let w = code.insn(pc);
            let Some(op) = Op::from_u8(bytecode::op::op_byte(w)) else {
                break;
            };
            let shown = match op.allocates() {
                Allocates::Always => true,
                Allocates::Maybe | Allocates::Frame => all,
                Allocates::Never => false,
            };
            if shown {
                sites.push((file, code.line_of(pc), off, pc, op));
            }
            pc += op.format().len();
        }
    }
    sites.sort_by_key(|s| (s.0, s.1, s.2, s.3));
    let mut out = String::new();
    for (file, line, _, _, op) in sites {
        out.push_str(&format!(
            "{file}:{line}: {} {}\n",
            op.name(),
            op.allocates().name()
        ));
    }
    Ok(out)
}
