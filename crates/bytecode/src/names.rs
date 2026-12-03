//! Global name tables read in place (ADR 0014, D3).
//!
//! A VM maps every exported global name to a slot. On a board most of
//! those names never change after boot: the builtins' names are fixed by
//! the firmware, the prelude's by the prelude blob. A [`NameTable`] holds
//! such names sorted, with their slots, where they already are: a Rust
//! `static` in the firmware ([`NameTable::from_pairs`]) or bytes in the
//! prelude blob ([`NameTable::from_bytes`]), so the VM keeps only the names
//! defined later (REPL lines, programs) in RAM.
//!
//! The encoded form ([`encode`]), little-endian:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 4 | entry count `n` |
//! | 8 × `n` | per entry: name offset (`u32`, from the table's start), name length (`u16`), slot (`u16`) |
//! | ... | the names (UTF-8), in entry order |
//!
//! Entries are sorted by name (byte order) and names are unique.

use alloc::vec::Vec;
use core::cmp::Ordering;

/// A sorted table of `(name, slot)` read in place.
#[derive(Clone, Copy)]
pub struct NameTable<'a>(Repr<'a>);

#[derive(Clone, Copy)]
enum Repr<'a> {
    Pairs(&'a [(&'a str, u16)]),
    Bytes(&'a [u8]),
}

const ENTRY: usize = 8;

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

impl<'a> NameTable<'a> {
    /// A table over sorted pairs (a `static` in the firmware). Unsorted
    /// pairs are not an error, but names out of order are not found.
    pub const fn from_pairs(pairs: &'a [(&'a str, u16)]) -> NameTable<'a> {
        NameTable(Repr::Pairs(pairs))
    }

    /// A table over its encoded form, checked: `None` unless every entry
    /// lies inside `bytes`, every name is UTF-8 and the names are strictly
    /// increasing.
    pub fn from_bytes(bytes: &'a [u8]) -> Option<NameTable<'a>> {
        if bytes.len() < 4 {
            return None;
        }
        let n = u32_at(bytes, 0) as usize;
        let end = n.checked_mul(ENTRY)?.checked_add(4)?;
        if end > bytes.len() {
            return None;
        }
        let t = NameTable(Repr::Bytes(bytes));
        let mut prev: Option<&str> = None;
        for i in 0..n {
            let e = 4 + i * ENTRY;
            let off = u32_at(bytes, e) as usize;
            let len = u16_at(bytes, e + 4) as usize;
            let name = bytes.get(off..off.checked_add(len)?)?;
            let name = core::str::from_utf8(name).ok()?;
            if prev.is_some_and(|p| p >= name) {
                return None;
            }
            prev = Some(name);
        }
        Some(t)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        match self.0 {
            Repr::Pairs(p) => p.len(),
            Repr::Bytes(b) => u32_at(b, 0) as usize,
        }
    }

    /// True for a table without entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Entry `i`: `(name, slot)`.
    ///
    /// # Panics
    ///
    /// If `i` is out of range.
    pub fn get(&self, i: usize) -> (&'a str, u32) {
        match self.0 {
            Repr::Pairs(p) => (p[i].0, u32::from(p[i].1)),
            Repr::Bytes(b) => {
                assert!(i < self.len(), "name table index out of range");
                let e = 4 + i * ENTRY;
                let off = u32_at(b, e) as usize;
                let len = u16_at(b, e + 4) as usize;
                // Checked by `from_bytes`.
                let name = core::str::from_utf8(&b[off..off + len]).unwrap_or("");
                (name, u32::from(u16_at(b, e + 6)))
            }
        }
    }

    /// Entry `i`'s slot.
    ///
    /// # Panics
    ///
    /// If `i` is out of range.
    #[inline]
    pub fn slot(&self, i: usize) -> u32 {
        match self.0 {
            Repr::Pairs(p) => u32::from(p[i].1),
            Repr::Bytes(b) => {
                assert!(i < self.len(), "name table index out of range");
                u32::from(u16_at(b, 4 + i * ENTRY + 6))
            }
        }
    }

    /// Entry `i`'s name as bytes, for searching: byte order is `str`
    /// order, and no UTF-8 check runs per probe.
    #[inline]
    fn name_bytes(&self, i: usize) -> &'a [u8] {
        match self.0 {
            Repr::Pairs(p) => p[i].0.as_bytes(),
            Repr::Bytes(b) => {
                let e = 4 + i * ENTRY;
                let off = u32_at(b, e) as usize;
                let len = u16_at(b, e + 4) as usize;
                &b[off..off + len]
            }
        }
    }

    /// The index of the first entry whose name is not less than `name`.
    pub fn lower_bound(&self, name: &str) -> usize {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.name_bytes(mid) < name.as_bytes() {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// The index of the entry called `name`.
    pub fn find(&self, name: &str) -> Option<usize> {
        let i = self.lower_bound(name);
        (i < self.len() && self.name_bytes(i).cmp(name.as_bytes()) == Ordering::Equal).then_some(i)
    }

    /// The entries, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&'a str, u32)> + '_ {
        (0..self.len()).map(|i| self.get(i))
    }
}

/// Encodes `entries` (any order; names unique, slots below 65,536 and
/// names shorter than 64 KiB) as a table [`NameTable::from_bytes`] reads.
///
/// # Panics
///
/// If a slot or a name does not fit, or a name repeats.
pub fn encode(entries: &[(&str, u32)]) -> Vec<u8> {
    let mut sorted: Vec<(&str, u32)> = entries.to_vec();
    sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
    assert!(
        sorted.windows(2).all(|w| w[0].0 != w[1].0),
        "name table: a name repeats"
    );
    let mut out = Vec::new();
    out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    let mut off = 4 + sorted.len() * ENTRY;
    for (name, slot) in &sorted {
        let len = u16::try_from(name.len()).expect("name table: name too long");
        let slot = u16::try_from(*slot).expect("name table: slot too large");
        out.extend_from_slice(&(off as u32).to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&slot.to_le_bytes());
        off += name.len();
    }
    for (name, _) in &sorted {
        out.extend_from_slice(name.as_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn encoded_tables_round_trip_and_are_checked() {
        let bytes = encode(&[("&say", 7), ("Int", 2), ("&print", 300), ("é", 9)]);
        let t = NameTable::from_bytes(&bytes).unwrap();
        assert_eq!(t.len(), 4);
        let all: Vec<(&str, u32)> = t.iter().collect();
        assert_eq!(
            all,
            vec![("&print", 300), ("&say", 7), ("Int", 2), ("é", 9)]
        );
        assert_eq!(t.find("&say"), Some(1));
        assert_eq!(t.find("&sa"), None);
        assert_eq!(t.find("zzz"), None);
        assert_eq!(t.lower_bound("&r"), 1);
        assert_eq!(t.lower_bound(""), 0);
        assert_eq!(t.lower_bound("~"), 3);
        let empty = encode(&[]);
        assert!(NameTable::from_bytes(&empty).unwrap().is_empty());
        // Truncation, bad offsets, bad UTF-8 and disorder are refused.
        assert!(NameTable::from_bytes(&bytes[..3]).is_none());
        assert!(NameTable::from_bytes(&bytes[..bytes.len() - 1]).is_none());
        let mut b = bytes.clone();
        b[0] = 200;
        assert!(NameTable::from_bytes(&b).is_none());
        let mut b = bytes.clone();
        let n = b.len();
        b[n - 1] = 0xFF;
        assert!(NameTable::from_bytes(&b).is_none());
        let mut b = bytes.clone();
        b[4..12].copy_from_slice(&bytes[12..20]);
        assert!(NameTable::from_bytes(&b).is_none());
        for i in 0..bytes.len() {
            let mut b = bytes.clone();
            b[i] ^= 0x41;
            // Never a panic; often a refusal.
            if let Some(t) = NameTable::from_bytes(&b) {
                for e in t.iter() {
                    let _ = t.find(e.0);
                }
            }
        }
    }

    #[test]
    fn pair_tables_search_in_place() {
        static P: NameTable<'static> = NameTable::from_pairs(&[("a", 1), ("b", 5), ("d", 2)]);
        assert_eq!(P.find("b"), Some(1));
        assert_eq!(P.get(2), ("d", 2));
        assert_eq!(P.find("c"), None);
        assert_eq!(P.lower_bound("c"), 2);
    }
}
