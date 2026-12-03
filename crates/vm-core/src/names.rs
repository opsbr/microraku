//! The VM's exported global names: static tables read in place, plus the
//! names defined since in RAM (ADR 0014, D3).
//!
//! A board's VM used to copy every name into a `BTreeMap<String, u32>`
//! (359 names, 12.8 KB of its Rust heap). Now the builtins' names come
//! from a table in the firmware (`builtins::NAMES`, given in
//! [`VmConfig::builtin_names`](crate::VmConfig::builtin_names)) and the
//! prelude's from a table in the prelude blob
//! ([`Vm::add_name_table`](crate::Vm::add_name_table)). A table is never
//! trusted: an entry counts only once the VM itself defined that name at
//! that slot (a bit per entry), and anything else (a REPL line, a program,
//! a stale table) goes to the RAM map. So a table can only save memory,
//! never change what a name means.

use alloc::collections::btree_map;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::iter::Peekable;
use core::ops::Bound;

use bytecode::NameTable;

/// At most this many tables (the builtins', the prelude's, two spare).
const MAX_TABLES: usize = 4;

struct Layer {
    table: NameTable<'static>,
    /// Bit `i`: entry `i` is the name's current definition.
    live: Vec<u32>,
}

impl Layer {
    #[inline]
    fn is_live(&self, i: usize) -> bool {
        self.live[i / 32] >> (i % 32) & 1 != 0
    }

    fn set_live(&mut self, i: usize, on: bool) {
        let bit = 1 << (i % 32);
        if on {
            self.live[i / 32] |= bit;
        } else {
            self.live[i / 32] &= !bit;
        }
    }
}

/// The name → slot map.
pub(crate) struct Names {
    layers: Vec<Layer>,
    ram: BTreeMap<String, u32>,
}

impl Names {
    pub(crate) fn new() -> Names {
        Names {
            layers: Vec::new(),
            ram: BTreeMap::new(),
        }
    }

    /// Adds a table; the names already defined at the slots it records
    /// move out of RAM. False (and nothing changes) when the VM has
    /// [`MAX_TABLES`] tables.
    pub(crate) fn add_table(&mut self, table: NameTable<'static>) -> bool {
        if self.layers.len() >= MAX_TABLES {
            return false;
        }
        let words = table.len().div_ceil(32);
        let mut live = Vec::with_capacity(words);
        live.resize(words, 0);
        let mut layer = Layer { table, live };
        self.ram.retain(|name, slot| match table.find(name) {
            Some(i) if table.slot(i) == *slot => {
                layer.set_live(i, true);
                false
            }
            _ => true,
        });
        self.layers.push(layer);
        true
    }

    /// The slot of `name`.
    pub(crate) fn get(&self, name: &str) -> Option<u32> {
        // A name is in one place only, so the order is free: the tables
        // hold the builtins and the prelude, which most lookups want.
        for l in &self.layers {
            if let Some(i) = l.table.find(name) {
                if l.is_live(i) {
                    return Some(l.table.slot(i));
                }
            }
        }
        if self.ram.is_empty() {
            return None;
        }
        self.ram.get(name).copied()
    }

    /// Defines (or redefines) `name` at `slot`.
    pub(crate) fn define(&mut self, name: &str, slot: u32) {
        let mut in_table = false;
        for l in &mut self.layers {
            if let Some(i) = l.table.find(name) {
                let hit = !in_table && l.table.slot(i) == slot;
                l.set_live(i, hit);
                in_table |= hit;
            }
        }
        if in_table {
            if !self.ram.is_empty() {
                self.ram.remove(name);
            }
        } else {
            self.ram.insert(String::from(name), slot);
        }
    }

    /// The names from `from` on, sorted (byte order, as a `BTreeMap`).
    pub(crate) fn iter_from<'a>(&'a self, from: &str) -> NamesIter<'a> {
        let mut pos = [0usize; MAX_TABLES];
        for (k, l) in self.layers.iter().enumerate() {
            pos[k] = l.table.lower_bound(from);
        }
        NamesIter {
            names: self,
            pos,
            heads: [None; MAX_TABLES],
            ram: self
                .ram
                .range::<str, _>((Bound::Included(from), Bound::Unbounded))
                .peekable(),
        }
    }

    /// Names held in RAM (not served from a table).
    pub(crate) fn ram_len(&self) -> usize {
        self.ram.len()
    }
}

/// Sorted names: a merge of the tables' live entries and the RAM map
/// (a name is in exactly one of them).
pub(crate) struct NamesIter<'a> {
    names: &'a Names,
    pos: [usize; MAX_TABLES],
    /// The name at `pos[k]` once read (each entry is decoded once).
    heads: [Option<&'a str>; MAX_TABLES],
    ram: Peekable<btree_map::Range<'a, String, u32>>,
}

impl<'a> Iterator for NamesIter<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        // (name, source): a table's index, or MAX_TABLES for RAM.
        let mut best: Option<(&'a str, usize)> = None;
        for (k, l) in self.names.layers.iter().enumerate() {
            if self.heads[k].is_none() {
                let n = l.table.len();
                while self.pos[k] < n && !l.is_live(self.pos[k]) {
                    self.pos[k] += 1;
                }
                if self.pos[k] < n {
                    self.heads[k] = Some(l.table.get(self.pos[k]).0);
                }
            }
            if let Some(name) = self.heads[k] {
                if best.is_none_or(|(b, _)| name < b) {
                    best = Some((name, k));
                }
            }
        }
        if let Some((name, _)) = self.ram.peek() {
            if best.is_none_or(|(b, _)| name.as_str() < b) {
                best = Some((name.as_str(), MAX_TABLES));
            }
        }
        let (name, k) = best?;
        if k == MAX_TABLES {
            self.ram.next();
        } else {
            self.pos[k] += 1;
            self.heads[k] = None;
        }
        Some(name)
    }
}
