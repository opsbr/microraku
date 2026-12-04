//! Hash (string-keyed, insertion-ordered) tables.
//!
//! Layout (`kind::HASH`, scan 2): `[entries, index, count, used, cap]`.
//!
//! * `entries` is a `BUF` of `2 * cap` words: key (a Str value) and value
//!   per slot, in insertion order. A deleted slot keeps EMPTY as its key
//!   (a tombstone); `used` counts slots ever filled, `count` live ones.
//! * `index` is EMPTY while `used <= LINEAR_MAX` (lookups scan the
//!   entries), else a `RAW` object of a power-of-two number of words, each
//!   0 (free) or `slot + 1`, probed linearly from the FNV-1a hash of the key.
//!
//! Iteration order is insertion order (Raku leaves it unspecified).
//!
//! An image `MAP` (ADR 0016 D3) is a Map too: the accessors below read its
//! entries in insertion order and look keys up through its sorted index;
//! writers refuse it like a heap Map.

use gc::Header;

use crate::object::{kind, HF_MAP};
use crate::value::Value;
use crate::vm::{Vm, VmResult};

const LINEAR_MAX: usize = 8;

/// FNV-1a over the key bytes.
pub fn hash_bytes(s: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in s {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

impl Vm {
    /// A new empty Hash with room for `cap` entries.
    pub fn new_hash(&mut self, cap: usize) -> VmResult<Value> {
        let cap = cap.max(4);
        let entries = self.alloc_obj(kind::BUF, 0, 2 * cap)?;
        let mark = self.heap.save();
        self.root(entries.to_word())?;
        let r = self.alloc(Header::new(kind::HASH, 0, 2), 5 * 4);
        self.heap.restore(mark);
        let h = Value::from_ref(r?);
        self.set_field(h, 0, Value::from_ref(entries));
        self.set_field(h, 1, Value::EMPTY);
        self.set_field(h, 2, Value::int(0));
        self.set_field(h, 3, Value::int(0));
        self.set_field(h, 4, Value::int(cap as i32));
        Ok(h)
    }

    /// True for a (defined) Hash or Map, heap or image.
    #[inline]
    pub fn is_hash(&self, v: Value) -> bool {
        self.kind_of(v) == kind::HASH
    }

    /// True for an immutable Map: a heap Hash with [`HF_MAP`], or an image
    /// `MAP` (ADR 0016 D3).
    #[inline]
    pub fn is_map(&self, v: Value) -> bool {
        self.kind_of(v) == kind::HASH && self.hash_flags(v) & HF_MAP != 0
    }

    /// The `HF_*` flags of a Hash (heap or image); an image `MAP` is
    /// always [`HF_MAP`] (a `HASH`-flagged one reached without its heap
    /// copy too: it cannot be written).
    #[inline]
    pub fn hash_flags(&self, h: Value) -> u8 {
        if h.is_image() {
            return HF_MAP;
        }
        self.heap.header(h.heap_ref()).flags()
    }

    /// Makes the heap Hash `h` an immutable Map.
    pub fn set_map(&mut self, h: Value) {
        crate::object::assert_heap(h);
        let r = h.heap_ref();
        let f = self.heap.header(r).flags();
        self.heap.set_flags(r, f | HF_MAP);
    }

    /// Number of live entries.
    #[inline]
    pub fn hash_len(&self, h: Value) -> usize {
        if h.is_image() {
            return self.image_map_len(h);
        }
        self.field(h, 2).as_int() as usize
    }

    /// Number of entry slots ever used (iterate `0..used`, skipping EMPTY
    /// keys).
    #[inline]
    pub fn hash_used(&self, h: Value) -> usize {
        if h.is_image() {
            return self.image_map_len(h);
        }
        self.field(h, 3).as_int() as usize
    }

    /// Key and value of entry slot `i` (key EMPTY for a deleted slot). An
    /// image `MAP`'s entries are in insertion order.
    #[inline]
    pub fn hash_slot(&self, h: Value, i: usize) -> (Value, Value) {
        if h.is_image() {
            return self.image_map_slot(h, i);
        }
        let e = self.field(h, 0);
        (self.field(e, 2 * i), self.field(e, 2 * i + 1))
    }

    fn hash_find(&self, h: Value, key: &[u8]) -> Option<usize> {
        if h.is_image() {
            return self.image_map_find(h, key);
        }
        let index = self.field(h, 1);
        let entries = self.field(h, 0);
        if index.is_empty() {
            let used = self.hash_used(h);
            return (0..used).find(|&i| {
                let k = self.field(entries, 2 * i);
                !k.is_empty() && self.str_bytes(k) == key
            });
        }
        let ir = index.heap_ref();
        let mask = (self.field(h, 4).as_int() as usize * 2).next_power_of_two() - 1;
        let mut p = hash_bytes(key) as usize & mask;
        loop {
            let s = self.heap.word(ir, p) as usize;
            if s == 0 {
                return None;
            }
            let k = self.field(entries, 2 * (s - 1));
            if !k.is_empty() && self.str_bytes(k) == key {
                return Some(s - 1);
            }
            p = (p + 1) & mask;
        }
    }

    /// The value stored under `key`, if any.
    pub fn hash_get(&self, h: Value, key: &[u8]) -> Option<Value> {
        self.hash_find(h, key).map(|i| self.hash_slot(h, i).1)
    }

    /// True if `key` exists.
    pub fn hash_exists(&self, h: Value, key: &[u8]) -> bool {
        self.hash_find(h, key).is_some()
    }

    /// Stores `value` under the Str `key` (all three rooted by the caller or
    /// non-heap). Returns the entry slot. A Map refuses (Rakudo's
    /// messages).
    pub fn hash_set(&mut self, h: Value, key: Value, value: Value) -> VmResult<usize> {
        let kb_found = {
            let kb = self.str_bytes(key);
            self.hash_find(h, kb)
        };
        if self.hash_flags(h) & HF_MAP != 0 {
            return Err(self.map_write_error(key, kb_found.is_some()));
        }
        if let Some(i) = kb_found {
            let e = self.field(h, 0);
            self.set_field(e, 2 * i + 1, value);
            return Ok(i);
        }
        let used = self.hash_used(h);
        let cap = self.field(h, 4).as_int() as usize;
        if used == cap {
            let mark = self.heap.save();
            self.root(h.0)?;
            self.root(key.0)?;
            self.root(value.0)?;
            let r = self.hash_resize(h);
            self.heap.restore(mark);
            r?;
        }
        let used = self.hash_used(h);
        let e = self.field(h, 0);
        self.set_field(e, 2 * used, key);
        self.set_field(e, 2 * used + 1, value);
        self.set_field(h, 3, Value::int(used as i32 + 1));
        let count = self.hash_len(h);
        self.set_field(h, 2, Value::int(count as i32 + 1));
        let index = self.field(h, 1);
        if !index.is_empty() {
            self.index_insert(h, used);
        } else if used + 1 > LINEAR_MAX {
            let mark = self.heap.save();
            self.root(h.0)?;
            let r = self.hash_reindex(h);
            self.heap.restore(mark);
            r?;
        }
        Ok(used)
    }

    /// "Cannot add key 'k' to an immutable Map" (or change, for a key that
    /// exists).
    #[cold]
    #[inline(never)]
    fn map_write_error(&mut self, key: Value, exists: bool) -> crate::native::Ctl {
        let mut m = alloc::string::String::from(if exists {
            "Cannot change key '"
        } else {
            "Cannot add key '"
        });
        m.push_str(core::str::from_utf8(self.str_bytes(key)).unwrap_or(""));
        m.push_str(if exists {
            "' in an immutable Map"
        } else {
            "' to an immutable Map"
        });
        self.die_str(&m)
    }

    /// Removes `key`; returns its value.
    pub fn hash_delete(&mut self, h: Value, key: &[u8]) -> Option<Value> {
        crate::object::assert_heap(h);
        let i = self.hash_find(h, key)?;
        let e = self.field(h, 0);
        let v = self.field(e, 2 * i + 1);
        self.set_field(e, 2 * i, Value::EMPTY);
        self.set_field(e, 2 * i + 1, Value::EMPTY);
        let count = self.hash_len(h);
        self.set_field(h, 2, Value::int(count as i32 - 1));
        Some(v)
    }

    /// Removes every entry.
    pub fn hash_clear(&mut self, h: Value) {
        crate::object::assert_heap(h);
        let used = self.hash_used(h);
        let e = self.field(h, 0);
        for i in 0..2 * used {
            self.set_field(e, i, Value::EMPTY);
        }
        self.set_field(h, 1, Value::EMPTY);
        self.set_field(h, 2, Value::int(0));
        self.set_field(h, 3, Value::int(0));
    }

    fn index_insert(&mut self, h: Value, slot: usize) {
        let index = self.field(h, 1).heap_ref();
        let k = self.hash_slot(h, slot).0;
        let hv = hash_bytes(self.str_bytes(k)) as usize;
        let mask = (self.field(h, 4).as_int() as usize * 2).next_power_of_two() - 1;
        let mut p = hv & mask;
        while self.heap.word(index, p) != 0 {
            p = (p + 1) & mask;
        }
        self.heap.set_word(index, p, slot as u32 + 1);
    }

    /// Rebuilds the index (the hash must be rooted).
    fn hash_reindex(&mut self, h: Value) -> VmResult<()> {
        let cap = self.field(h, 4).as_int() as usize;
        let n = (cap * 2).next_power_of_two();
        let r = self.alloc(Header::new(kind::RAW, 0, 0), n * 4)?;
        self.set_field(h, 1, Value::from_ref(r));
        for i in 0..self.hash_used(h) {
            if !self.hash_slot(h, i).0.is_empty() {
                self.index_insert(h, i);
            }
        }
        Ok(())
    }

    /// Compacts or doubles the entries (the hash must be rooted).
    fn hash_resize(&mut self, h: Value) -> VmResult<()> {
        let used = self.hash_used(h);
        let count = self.hash_len(h);
        let cap = self.field(h, 4).as_int() as usize;
        let new_cap = if count * 2 <= cap { cap } else { cap * 2 };
        let entries = self.alloc_obj(kind::BUF, 0, 2 * new_cap)?;
        let old = self.field(h, 0);
        let mut j = 0;
        for i in 0..used {
            let k = self.field(old, 2 * i);
            if !k.is_empty() {
                let v = self.field(old, 2 * i + 1);
                self.heap.set_word(entries, 2 * j, k.0);
                self.heap.set_word(entries, 2 * j + 1, v.0);
                j += 1;
            }
        }
        self.set_field(h, 0, Value::from_ref(entries));
        self.set_field(h, 3, Value::int(j as i32));
        self.set_field(h, 4, Value::int(new_cap as i32));
        self.set_field(h, 1, Value::EMPTY);
        if j > LINEAR_MAX {
            self.hash_reindex(h)?;
        }
        Ok(())
    }
}
