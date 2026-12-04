extern crate std;

use std::collections::BTreeSet;
use std::vec::Vec;
use std::{println, vec};

use crate::heap::{FREE, HEAD, TAIL};
use crate::*;

const K_NODE: u8 = 1;
const K_RAW: u8 = 2;

fn heap(bytes: usize) -> Heap {
    let h = Heap::new(bytes);
    h.verify().unwrap();
    h
}

/// A node whose first `scan` words are traced, with `words` payload words.
fn node(h: &mut Heap, scan: u16, words: usize) -> Ref {
    h.alloc(Header::new(K_NODE, 0, scan), words * 4).unwrap()
}

fn live(h: &Heap) -> usize {
    h.objects().count()
}

/// Tiny deterministic PRNG (xorshift32).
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
    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

// ---- value representation -------------------------------------------------

#[test]
fn heap_ref_predicate_matches_adr_0002() {
    assert!(!is_heap_ref(0)); // EMPTY
    assert!(!is_heap_ref(0x4)); // offset 0 with U
    assert!(!is_heap_ref(0xC)); // offset 0 with U+I
    assert!(is_heap_ref(0x10));
    assert!(is_heap_ref(0x14)); // U set
    assert!(is_heap_ref(0x18)); // I set
    assert!(is_heap_ref(0xFFFF_FFF0));
    assert!(!is_heap_ref(0x11)); // small int
    assert!(!is_heap_ref(0x12)); // image ref (.010)
    assert!(!is_heap_ref(0x16)); // immediate (.110)
    assert!(!is_heap_ref((3 << 3) | 0b110));
    assert_eq!(ref_of(0x1C), ref_of(0x10));
    assert_eq!(ref_of(0x1C).offset(), 0x10);
    assert_eq!(Ref::from_word(0x24).map(Ref::offset), Some(0x20));
    assert_eq!(Ref::from_word(0x21), None);
    assert_eq!(Ref::from_word(0), None);
}

#[test]
fn header_packing() {
    let h = Header::new(0xAB, 0xCD, 0x1234);
    assert_eq!(h.bits(), 0x1234_CDAB);
    assert_eq!((h.kind(), h.flags(), h.scan()), (0xAB, 0xCD, 0x1234));
    let h2 = h.with_flags(0x01).with_scan(SCAN_ALL);
    assert_eq!((h2.kind(), h2.flags(), h2.scan()), (0xAB, 0x01, 0xFFFF));
    assert_eq!(Header::from_bits(h.bits()), h);
}

#[test]
fn block_rounding() {
    assert_eq!(blocks_for(0), Some(1));
    assert_eq!(blocks_for(12), Some(1));
    assert_eq!(blocks_for(13), Some(2));
    assert_eq!(blocks_for(28), Some(2));
    assert_eq!(blocks_for(29), Some(3));
    assert_eq!(blocks_for(usize::MAX), None);
}

// ---- allocation and access -------------------------------------------------

#[test]
fn new_heap_reserves_block_zero() {
    let mut h = heap(1024);
    assert_eq!(h.capacity(), 1024 - 16);
    assert_eq!(h.used(), 0);
    assert_eq!(h.limit(), h.capacity());
    let r = node(&mut h, 0, 0);
    assert_eq!(r.offset(), 16);
    assert_eq!(h.size_bytes(r), 16);
    assert_eq!(h.used(), 16);
    assert!(!h.is_object(ref_of(0)));
    assert_eq!(h.try_header(ref_of(0)), None);
    h.verify().unwrap();
}

#[test]
fn tiny_heaps_fail_cleanly() {
    for cap in [0, 15, 16, 31] {
        let mut h = Heap::new(cap);
        assert_eq!(h.capacity(), 0);
        assert_eq!(h.alloc(Header::new(1, 0, 0), 0), Err(AllocError::NoSpace));
        h.collect([]);
        h.verify().unwrap();
    }
    let mut h = Heap::new(32);
    assert!(h.alloc(Header::new(1, 0, 0), 12).is_ok());
    assert!(h.alloc(Header::new(1, 0, 0), 0).is_err());
}

#[test]
fn header_and_payload_access() {
    let mut h = heap(1024);
    let r = h.alloc(Header::new(7, 3, 2), 40).unwrap();
    assert_eq!(h.size_blocks(r), 3);
    assert_eq!(h.size_bytes(r), 48);
    assert_eq!(h.payload_words(r), 11);
    assert_eq!(h.kind(r), 7);
    assert_eq!(h.header(r).flags(), 3);
    h.set_flags(r, 9);
    h.set_scan(r, 1);
    assert_eq!(
        (h.kind(r), h.header(r).flags(), h.header(r).scan()),
        (7, 9, 1)
    );
    for i in 0..11 {
        assert_eq!(h.word(r, i), 0, "fresh payload is zeroed");
        h.set_word(r, i, 100 + i as u32);
    }
    assert_eq!(h.word(r, 10), 110);
    assert_eq!(h.bytes(r).len(), 44);
    assert_eq!(&h.bytes(r)[..4], &100u32.to_ne_bytes());
    h.bytes_mut(r)[40..44].copy_from_slice(&0xDEAD_BEEFu32.to_ne_bytes());
    assert_eq!(h.word(r, 10), 0xDEAD_BEEF);
    // The header is not part of the payload.
    assert_eq!(h.kind(r), 7);
}

#[test]
fn checked_accessors_reject_bad_refs() {
    let mut h = heap(1024);
    let a = node(&mut h, 0, 5); // 2 blocks
    let tail = ref_of(a.offset() + 16);
    let outside = ref_of(1 << 20);
    for bad in [ref_of(0), tail, outside, ref_of(0x200)] {
        assert!(!h.is_object(bad));
        assert_eq!(h.try_header(bad), None);
        assert_eq!(h.try_word(bad, 0), None);
        assert!(!h.try_set_word(bad, 0, 1));
        assert!(!h.free(bad));
    }
    assert_eq!(h.try_word(a, 6), Some(0));
    assert_eq!(h.try_word(a, 7), None);
    assert!(h.try_set_word(a, 6, 5));
    assert!(!h.try_set_word(a, 7, 5));
    assert!(h.free(a));
    assert_eq!(h.try_word(a, 0), None);
    h.verify().unwrap();
}

#[test]
#[should_panic]
fn word_outside_arena_panics() {
    let h = heap(256);
    let _ = h.word(ref_of(0x10_0000), 0);
}

#[test]
#[should_panic]
fn bytes_outside_arena_panics() {
    let h = heap(256);
    let _ = h.bytes(ref_of(0x10_0000));
}

#[test]
fn reuse_is_zeroed_and_first_fit() {
    let mut h = heap(1024);
    let a = node(&mut h, 0, 3);
    let b = node(&mut h, 0, 3);
    let c = node(&mut h, 0, 3);
    h.set_word(a, 2, 77);
    assert!(h.free(a));
    let d = node(&mut h, 0, 3);
    assert_eq!(d, a, "first fit reuses the lowest hole");
    assert_eq!(h.word(d, 2), 0);
    assert!(h.free(b));
    let e = node(&mut h, 0, 7); // 2 blocks: does not fit in b's hole
    assert_eq!(e.offset(), c.offset() + 16);
    let f = node(&mut h, 0, 0);
    assert_eq!(f, b);
    h.verify().unwrap();
}

/// Allocates an object of exactly `n` blocks.
fn blocks(h: &mut Heap, n: usize) -> Result<Ref, AllocError> {
    h.alloc(Header::new(K_RAW, 0, 0), n * 16 - 4)
}

/// The first-fit position of a run of `n` free blocks in `used` (block 0
/// is reserved), or `None`.
fn model_first_fit(used: &[bool], n: usize) -> Option<usize> {
    let mut run = 0;
    for (b, &u) in used.iter().enumerate().skip(1) {
        run = if u { 0 } else { run + 1 };
        if run == n {
            return Some(b + 1 - n);
        }
    }
    None
}

// `find_free` skips whole bitmap bytes (4 blocks) and words (16 blocks) with
// no FREE field. A single free block at any position in a byte or word, at
// the edges of a byte or word, or in the last partial word, must still be
// found, and free runs that cross byte and word boundaries must still count.
//
// `free` lowers the hint to the freed block, which would start the search
// right at the hole. So each case also frees block 1 and refills it first:
// the search for the hole then starts at block 2 and has to skip every full
// byte and word below the hole.
#[test]
fn first_fit_finds_holes_at_every_bitmap_position() {
    const N: usize = 100; // usable blocks: 6 full ATB words plus a tail
    let full_heap = || {
        let mut h = heap(16 * (N + 1));
        let objs: Vec<Ref> = (0..N).map(|_| blocks(&mut h, 1).unwrap()).collect();
        assert_eq!(blocks(&mut h, 1), Err(AllocError::Limit));
        (h, objs)
    };
    for hole in 3..=N {
        let (mut h, objs) = full_heap();
        assert!(h.free(objs[hole - 1]));
        assert!(h.free(objs[0]));
        assert_eq!(blocks(&mut h, 1).unwrap(), objs[0]);
        let r = blocks(&mut h, 1).unwrap();
        assert_eq!(r.offset() as usize / 16, hole, "hole at block {hole}");
        h.verify().unwrap();
    }
    // Two-block holes, including ones that straddle a byte or word edge;
    // the single free block 1 is too small and is passed over.
    for first in 3..N {
        let (mut h, objs) = full_heap();
        assert!(h.free(objs[first - 1]));
        assert!(h.free(objs[first]));
        assert!(h.free(objs[0]));
        let r = blocks(&mut h, 2).unwrap();
        assert_eq!(r.offset() as usize / 16, first, "run at block {first}");
        h.verify().unwrap();
    }
}

// Random allocations and frees, with every placement checked against a
// naive first-fit model of the block map. With the free lists off the
// placement is exactly first fit (the word-mask search); with them on, an
// allocation lands on free blocks and fails only when no run fits.
#[test]
fn placement_matches_a_naive_first_fit_model() {
    const N: usize = 700;
    for (seed, lists) in [1u32, 0x9E37_79B9, 0xDEAD_BEEF, 12345]
        .into_iter()
        .flat_map(|s| [(s, false), (s, true)])
    {
        let mut rng = Rng(seed);
        let mut h = heap(16 * (N + 1));
        h.lists_off = !lists;
        let mut used = vec![false; N + 1];
        used[0] = true;
        let mut live: Vec<(Ref, usize)> = Vec::new();
        for step in 0..6000 {
            if live.is_empty() || rng.below(100) < 60 {
                // Mostly small objects, sometimes a large one.
                let n = if rng.below(10) == 0 {
                    1 + rng.below(40)
                } else {
                    1 + rng.below(3)
                };
                match (blocks(&mut h, n), model_first_fit(&used, n)) {
                    (Ok(r), Some(at)) => {
                        let b = r.offset() as usize / 16;
                        if lists {
                            assert!(
                                used[b..b + n].iter().all(|u| !u),
                                "seed {seed:#x} step {step}: {n} blocks at {b} not free"
                            );
                        } else {
                            assert_eq!(b, at, "seed {seed:#x} step {step}: {n} blocks");
                        }
                        used[b..b + n].iter_mut().for_each(|u| *u = true);
                        live.push((r, n));
                    }
                    (Err(_), None) => {}
                    (got, want) => {
                        panic!("seed {seed:#x} step {step}: {n} blocks: got {got:?}, want {want:?}")
                    }
                }
            } else {
                let (r, n) = live.swap_remove(rng.below(live.len()));
                let b = r.offset() as usize / 16;
                assert!(h.free(r));
                used[b..b + n].iter_mut().for_each(|u| *u = false);
            }
        }
        h.verify().unwrap();
    }
}

#[test]
fn large_objects() {
    let mut h = heap(64 * 1024);
    let cap = h.capacity();
    assert_eq!(
        h.alloc(Header::new(K_RAW, 0, 0), cap),
        Err(AllocError::NoSpace)
    );
    assert_eq!(
        h.alloc(Header::new(K_RAW, 0, 0), usize::MAX),
        Err(AllocError::NoSpace)
    );
    assert_eq!(
        h.alloc(Header::new(K_RAW, 0, 0), usize::MAX - 3),
        Err(AllocError::NoSpace)
    );
    let r = h.alloc(Header::new(K_RAW, 0, 0), cap - 4).unwrap();
    assert_eq!(h.size_bytes(r), cap);
    assert_eq!(h.used(), cap);
    assert_eq!(h.alloc(Header::new(K_RAW, 0, 0), 0), Err(AllocError::Limit));
    h.bytes_mut(r).fill(0xA5);
    h.verify().unwrap();
    h.collect([r.to_word()]);
    assert!(h.is_object(r));
    assert!(h.bytes(r).iter().all(|&b| b == 0xA5));
    h.collect([]);
    assert_eq!(h.used(), 0);
    h.verify().unwrap();
}

/// The table-driven sweep against the per-block rule: objects of 1 to 70
/// blocks (whole table words of TAILs among them) at every alignment, kept
/// or dropped at random, in heaps whose size is not a multiple of 16
/// blocks. Counts, the first free block and the table must match.
#[test]
fn table_sweep_matches_the_per_block_rule() {
    for seed in 1..40u32 {
        let mut rng = Rng(seed * 7919);
        let blocks = 200 + rng.below(if seed % 2 == 0 { 2000 } else { 300 });
        let mut h = heap(blocks * BLOCK_BYTES);
        let mut objs = Vec::new();
        while let Ok(r) = h.alloc(Header::new(K_RAW, 0, 0), rng.below(70 * 16)) {
            objs.push(r);
            if rng.below(4) == 0 {
                // Leave a hole (an eager free), so FREE runs mix in.
                let r = objs.pop().unwrap();
                h.free(r);
            }
        }
        let keep: Vec<Ref> = objs.iter().copied().filter(|_| rng.below(2) == 0).collect();
        // The per-block rule (the sweep before ADR 0015 D2).
        let n = h.capacity() / BLOCK_BYTES + 1;
        let kept: BTreeSet<usize> = keep.iter().map(|r| r.block()).collect();
        let (mut want, mut freeing) = (Vec::new(), false);
        let (mut live_b, mut freed_b, mut live_o, mut freed_o) = (0, 0, 0, 0);
        for b in 1..n {
            let v = match h.atb_get(b) {
                HEAD if kept.contains(&b) => {
                    freeing = false;
                    live_o += 1;
                    live_b += 1;
                    HEAD
                }
                HEAD => {
                    freeing = true;
                    freed_o += 1;
                    freed_b += 1;
                    FREE
                }
                TAIL if freeing => {
                    freed_b += 1;
                    FREE
                }
                TAIL => {
                    live_b += 1;
                    TAIL
                }
                _ => {
                    freeing = false;
                    FREE
                }
            };
            want.push(v);
        }
        let first_free = want.iter().position(|&v| v == FREE).map_or(n, |i| i + 1);
        if seed % 2 == 0 {
            // Lazily, in chunks (some starting inside a table word after
            // an object run on past a chunk end): the same table.
            let freed_before = h.stats().bytes_released_eager;
            let mut c = h.begin_collection();
            c.mark_all(keep.iter().map(|r| r.to_word()));
            let s = c.finish_lazy();
            assert!(s.lazy);
            while h.sweep_pending() {
                h.sweep_chunk();
                h.verify().unwrap();
            }
            let got: Vec<u8> = (1..n).map(|b| h.atb_get(b)).collect();
            assert_eq!(got, want, "seed {seed} (lazy)");
            let st = h.stats();
            assert_eq!(st.freed_last, freed_b * BLOCK_BYTES, "seed {seed}");
            assert_eq!(st.live_last, live_b * BLOCK_BYTES, "seed {seed}");
            assert_eq!(st.bytes_released_eager, freed_before);
            continue;
        }
        let s = h.collect(keep.iter().map(|r| r.to_word()));
        assert_eq!(
            (s.live_objects, s.freed_objects),
            (live_o, freed_o),
            "seed {seed}"
        );
        assert_eq!(
            (s.live_bytes, s.freed_bytes),
            (live_b * BLOCK_BYTES, freed_b * BLOCK_BYTES),
            "seed {seed}"
        );
        let got: Vec<u8> = (1..n).map(|b| h.atb_get(b)).collect();
        assert_eq!(got, want, "seed {seed}");
        assert_eq!(h.hint, first_free, "seed {seed}");
        h.verify().unwrap();
    }
}

#[test]
fn fragmentation() {
    let mut h = heap(16 * 65); // 64 usable blocks
    let objs: Vec<Ref> = (0..64).map(|_| node(&mut h, 0, 0)).collect();
    assert_eq!(h.alloc(Header::new(1, 0, 0), 0), Err(AllocError::Limit));
    let keep: Vec<u32> = objs.iter().step_by(2).map(|r| r.to_word()).collect();
    let s = h.collect(keep.iter().copied());
    assert_eq!(s.freed_objects, 32);
    assert_eq!(h.used(), 32 * 16);
    assert_eq!(h.largest_free_bytes(), 16);
    // Plenty of free bytes, but no two adjacent free blocks.
    assert_eq!(h.alloc(Header::new(1, 0, 0), 16), Err(AllocError::NoSpace));
    // Single blocks still fit, filling the holes in order.
    let r = node(&mut h, 0, 0);
    assert_eq!(r, objs[1]);
    h.collect([]);
    assert_eq!(h.largest_free_bytes(), h.capacity());
    assert!(h.alloc(Header::new(1, 0, 0), 500).is_ok());
    h.verify().unwrap();
}

#[test]
fn limit_enforcement() {
    let mut h = heap(4096);
    h.set_limit(100); // rounds to block granularity in effect: 6 blocks fit
    assert_eq!(h.limit(), 100);
    let mut n = 0;
    while h.alloc(Header::new(1, 0, 0), 0).is_ok() {
        n += 1;
    }
    assert_eq!(n, 6);
    assert!(h.used() <= h.limit());
    assert_eq!(h.alloc(Header::new(1, 0, 0), 0), Err(AllocError::Limit));
    assert!(
        h.largest_free_bytes() > 1000,
        "limit, not space, is the constraint"
    );
    h.set_limit(usize::MAX);
    assert_eq!(h.limit(), h.capacity());
    assert!(h.alloc(Header::new(1, 0, 0), 0).is_ok());
    // A limit below current use blocks allocation but keeps objects.
    h.set_limit(16);
    assert_eq!(h.alloc(Header::new(1, 0, 0), 0), Err(AllocError::Limit));
    assert_eq!(h.objects().count(), 7);
    h.verify().unwrap();
}

#[test]
fn grow_and_shrink() {
    let mut h = heap(1024);
    let a = node(&mut h, SCAN_ALL, 3);
    for i in 0..3 {
        h.set_word(a, i, 1 + 2 * i as u32);
    }
    // In place: the following blocks are free.
    let a2 = h.grow(a, 40).unwrap();
    assert_eq!(a2, a);
    assert_eq!(h.size_blocks(a), 3);
    assert_eq!(
        (h.word(a, 0), h.word(a, 2), h.word(a, 3), h.word(a, 10)),
        (1, 5, 0, 0)
    );
    assert_eq!(h.used(), 48);
    h.verify().unwrap();
    // Blocked by a neighbour: relocates and frees the old object.
    let blocker = node(&mut h, 0, 0);
    h.set_word(a, 10, 99);
    let a3 = h.grow(a, 100).unwrap();
    assert_ne!(a3, a);
    assert!(!h.is_object(a));
    assert_eq!(h.size_blocks(a3), 7);
    assert_eq!(h.header(a3).scan(), SCAN_ALL);
    assert_eq!(
        (
            h.word(a3, 0),
            h.word(a3, 10),
            h.word(a3, 11),
            h.word(a3, 26)
        ),
        (1, 99, 0, 0)
    );
    assert_eq!(h.used(), (7 + 1) * 16);
    h.verify().unwrap();
    // Shrink in place frees the tail; the hole is reusable.
    assert_eq!(h.grow(a3, 4).unwrap(), a3);
    assert_eq!(h.size_blocks(a3), 1);
    assert_eq!(h.word(a3, 0), 1);
    assert_eq!(h.used(), 32);
    h.verify().unwrap();
    let small = node(&mut h, 0, 0);
    assert_eq!(small, a, "old location is free again");
    let _ = blocker;
    // Growth that cannot fit leaves the object untouched.
    assert_eq!(h.grow(a3, 4096), Err(AllocError::NoSpace));
    h.set_limit(h.used());
    assert_eq!(h.grow(a3, 40), Err(AllocError::Limit));
    assert_eq!(h.size_blocks(a3), 1);
    h.verify().unwrap();
}

/// Regression: a relocating `grow` of the emergency reserve must move the
/// heap's record of it, or `release_emergency` frees whatever reuses the
/// old blocks.
#[test]
fn grow_relocating_the_emergency_reserve_tracks_it() {
    let mut h = heap(1024);
    h.reserve_emergency(12).unwrap();
    let e = h.emergency().unwrap();
    let _blocker = node(&mut h, 0, 0);
    let e2 = h.grow(e, 60).unwrap();
    assert_ne!(e2, e);
    assert_eq!(h.emergency(), Some(e2));
    let victim = node(&mut h, 0, 0);
    assert_eq!(victim, e, "old reserve blocks reused");
    h.verify().unwrap();
    assert!(h.release_emergency());
    assert!(h.is_object(victim));
    assert!(!h.is_object(e2));
    assert_eq!(h.emergency(), None);
    h.verify().unwrap();
}

/// `size_blocks` takes the 4-blocks-per-ATB-byte fast path; check it at
/// every alignment and size around the byte boundaries, with neighbours.
#[test]
fn object_sizes_at_every_alignment() {
    for pad in 0..4 {
        for n in 1..=21 {
            let mut h = heap(1024);
            for _ in 0..pad {
                node(&mut h, 0, 0);
            }
            let r = h.alloc(Header::new(K_RAW, 0, 0), n * 16 - 4).unwrap();
            let after = node(&mut h, 0, 0);
            assert_eq!(h.size_blocks(r), n, "pad={pad} n={n}");
            assert_eq!(h.size_blocks(after), 1);
            assert_eq!(h.payload_words(r), n * 4 - 1);
            assert_eq!(h.try_word(r, n * 4 - 2), Some(0));
            assert_eq!(h.try_word(r, n * 4 - 1), None);
        }
    }
    // An object that ends exactly at the end of the arena.
    let mut h = heap(16 * 13);
    let r = h.alloc(Header::new(K_RAW, 0, 0), h.capacity() - 4).unwrap();
    assert_eq!(h.size_blocks(r), 12);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "bad word access")]
fn word_past_object_debug_asserts() {
    let mut h = heap(1024);
    let r = node(&mut h, 0, 3); // one block: payload words 0..3
    let _ = h.word(r, 3);
}

#[test]
#[should_panic(expected = "grow of a non-object")]
fn grow_of_non_object_panics() {
    let mut h = heap(256);
    let _ = h.grow(ref_of(0x40), 8);
}

// ---- collection -------------------------------------------------------------

#[test]
fn collect_frees_unreachable_and_keeps_reachable() {
    let mut h = heap(4096);
    let a = node(&mut h, 2, 2);
    let b = node(&mut h, 0, 1);
    let c = node(&mut h, 0, 1);
    let garbage = node(&mut h, 2, 2);
    h.set_word(a, 0, b.to_word());
    h.set_word(a, 1, 0x8 | c.to_word()); // itemized ref still traced
    h.set_word(garbage, 0, a.to_word());
    let s = h.collect([a.to_word() | 0x4]); // U flag set on the root
    assert_eq!((s.freed_objects, s.live_objects), (1, 3));
    assert_eq!(s.freed_bytes, 16);
    assert_eq!(s.live_bytes, 48);
    assert!(h.is_object(a) && h.is_object(b) && h.is_object(c));
    assert!(!h.is_object(garbage));
    let stats = h.stats();
    assert_eq!((stats.collections, stats.freed_last), (1, 16));
    h.verify().unwrap();
    let s = h.collect([]);
    assert_eq!(s.freed_objects, 3);
    assert_eq!(h.used(), 0);
}

#[test]
fn non_reference_words_are_ignored() {
    let mut h = heap(1024);
    let a = node(&mut h, SCAN_ALL, 7);
    let victim = node(&mut h, 0, 0);
    let v = victim.offset();
    // Small int, image ref, immediates, EMPTY, all with victim's bit pattern.
    for (i, w) in [v | 1, v | 2, v | 6, 0, 0x4, 0xC, 0x8 | 2]
        .into_iter()
        .enumerate()
    {
        h.set_word(a, i, w);
    }
    h.collect([a.to_word(), 0x13, 0x16, 0]);
    assert!(!h.is_object(victim));
    h.verify().unwrap();
}

#[test]
fn stale_and_bogus_roots_are_ignored() {
    let mut h = heap(1024);
    let a = node(&mut h, 0, 5); // 2 blocks
    let interior = a.offset() + 16;
    let s = h.collect([interior, 0x7FFF_FFF0, 0x400]);
    assert_eq!(s.freed_objects, 1);
    assert!(!h.is_object(a));
    h.verify().unwrap();
}

#[test]
fn scan_limits_tracing() {
    let mut h = heap(4096);
    let a = node(&mut h, 1, 3);
    let traced = node(&mut h, 0, 0);
    let untraced = node(&mut h, 0, 0);
    h.set_word(a, 0, traced.to_word());
    h.set_word(a, 1, untraced.to_word());
    h.collect([a.to_word()]);
    assert!(h.is_object(traced));
    assert!(!h.is_object(untraced));
    // Raw data after the traced words is never treated as references.
    h.verify().unwrap();
}

#[test]
fn scan_all_traces_every_word_of_a_multi_block_object() {
    let mut h = heap(8192);
    let arr = node(&mut h, SCAN_ALL, 40);
    let words = h.payload_words(arr);
    assert_eq!(words, 43);
    let kids: Vec<Ref> = (0..words).map(|_| node(&mut h, 0, 0)).collect();
    for (i, k) in kids.iter().enumerate() {
        h.set_word(arr, i, k.to_word());
    }
    let s = h.collect([arr.to_word()]);
    assert_eq!(s.freed_objects, 0);
    assert!(kids.iter().all(|&k| h.is_object(k)));
    // Explicit scan larger than the object is clamped, not an overrun.
    let big = node(&mut h, 0xFFFE, 2);
    let s = h.collect([big.to_word()]);
    assert_eq!(s.live_objects, 1);
    h.verify().unwrap();
}

#[test]
fn cycles() {
    let mut h = heap(4096);
    // Reachable 3-cycle plus a self loop.
    let a = node(&mut h, 1, 1);
    let b = node(&mut h, 1, 1);
    let c = node(&mut h, 1, 1);
    h.set_word(a, 0, b.to_word());
    h.set_word(b, 0, c.to_word());
    h.set_word(c, 0, a.to_word());
    let s = node(&mut h, 1, 1);
    h.set_word(s, 0, s.to_word());
    // Unreachable 2-cycle.
    let x = node(&mut h, 1, 1);
    let y = node(&mut h, 1, 1);
    h.set_word(x, 0, y.to_word());
    h.set_word(y, 0, x.to_word());
    let st = h.collect([b.to_word(), s.to_word()]);
    assert_eq!((st.freed_objects, st.live_objects), (2, 4));
    assert!(!h.is_object(x) && !h.is_object(y));
    h.verify().unwrap();
    let st = h.collect([]);
    assert_eq!(st.freed_objects, 4);
}

/// A linked list whose nodes link through their first word and also point
/// at a traced leaf after it: each node's entry stays on the mark stack
/// while its successor is traced (the leaf is still to come), so the path
/// is the whole list, the mark stack overflows and the rescan path runs.
fn deep_list(h: &mut Heap, n: usize) -> Ref {
    deep_list_linked_at(h, n, 0)
}

/// [`deep_list`] with the link in word `link` (0 or 1) and the leaf in the
/// other.
fn deep_list_linked_at(h: &mut Heap, n: usize, link: usize) -> Ref {
    let mark = h.save();
    let head = h.push(0);
    for i in 0..n {
        let inner = h.save();
        let leaf = h.alloc(Header::new(K_NODE, 0, 1), 4).unwrap();
        h.set_word(leaf, 0, ((i as u32) << 1) | 1);
        h.push(leaf.to_word()); // held across the next allocation
        let nd = node(h, 2, 2);
        h.set_word(nd, 1 - link, leaf.to_word());
        h.set_word(nd, link, h.root(head));
        h.set_root(head, nd.to_word());
        h.restore(inner);
    }
    let r = ref_of(h.root(head));
    h.restore(mark);
    r
}

#[test]
fn deep_list_overflows_mark_stack_and_survives() {
    let n = 5000;
    let mut h = heap(n * 2 * 16 + 1024);
    let list = deep_list(&mut h, n);
    assert_eq!(h.root_depth(), 0);
    let s = h.collect([list.to_word()]);
    assert!(s.mark_overflows > 0, "expected the overflow path");
    assert_eq!(s.live_objects, 2 * n);
    assert_eq!(s.freed_objects, 0);
    h.verify().unwrap();
    // Walk the list: every node and leaf intact, in order.
    let mut cur = Some(list);
    let mut i = n;
    while let Some(nd) = cur {
        i -= 1;
        let leaf = ref_of(h.word(nd, 1));
        assert_eq!(h.word(leaf, 0), ((i as u32) << 1) | 1);
        cur = Ref::from_word(h.word(nd, 0));
    }
    assert_eq!(i, 0);
    let s = h.collect([]);
    assert_eq!(s.freed_objects, 2 * n);
    assert_eq!(h.used(), 0);
}

/// The same list linked through its *last* word: the successor found there
/// takes its predecessor's mark-stack entry, so the stack never holds more
/// than a node and its leaf, and nothing overflows (ADR 0015 D2).
#[test]
fn list_linked_through_last_word_needs_no_rescan() {
    let n = 5000;
    let mut h = heap(n * 2 * 16 + 1024);
    let list = deep_list_linked_at(&mut h, n, 1);
    let s = h.collect([list.to_word()]);
    assert_eq!((s.mark_overflows, s.rescan_blocks), (0, 0));
    assert_eq!((s.live_objects, s.freed_objects), (2 * n, 0));
    h.verify().unwrap();
}

/// Heap-frame-like chain: each frame has two traced leaves (themselves
/// traced, so they occupy mark-stack slots) and, traced *last*, a link to
/// its caller, which was allocated earlier and so sits at a lower address.
/// With `link_first` the link is word 0 instead: then every frame's entry
/// stays on the mark stack while its caller is traced, so the chain
/// overflows (linked last, the caller takes the frame's entry).
fn frame_chain(h: &mut Heap, n: usize, link_first: bool) -> Ref {
    let (link, l0, l1) = if link_first { (0, 1, 2) } else { (2, 0, 1) };
    let mark = h.save();
    let top = h.push(0);
    for i in 0..n {
        let f = node(h, 3, 3);
        h.set_word(f, link, h.root(top));
        h.set_root(top, f.to_word());
        for (j, slot) in [l0, l1].into_iter().enumerate() {
            let leaf = node(h, 1, 1);
            h.set_word(leaf, 0, (((2 * i + j) as u32) << 1) | 1);
            h.set_word(f, slot, leaf.to_word());
        }
    }
    let r = ref_of(h.root(top));
    h.restore(mark);
    r
}

/// Regression: the overflow rescan used to restart from block 1 each pass,
/// so a chain pointing to lower addresses advanced only ~one mark stack per
/// pass (quadratic). It must now examine O(heap) blocks in total.
#[test]
fn downward_chain_rescan_is_linear() {
    for &n in &[1000usize, 5000, 20_000] {
        for link_first in [false, true] {
            let mut h = Heap::new(n * 3 * 16 + 1024);
            let top = frame_chain(&mut h, n, link_first);
            let blocks = (h.capacity() / BLOCK_BYTES) as u32;
            let s = h.collect([top.to_word()]);
            assert_eq!(s.live_objects, 3 * n);
            assert_eq!(s.freed_objects, 0);
            println!(
                "frame chain n={n} link_first={link_first}: overflows={} rescan_blocks={} heap_blocks={blocks}",
                s.mark_overflows, s.rescan_blocks
            );
            assert!(
                s.rescan_blocks <= 2 * blocks,
                "n={n} link_first={link_first}: rescan examined {} blocks of {blocks}",
                s.rescan_blocks
            );
            if link_first {
                assert!(s.mark_overflows > 0, "expected the overflow path");
            } else {
                assert_eq!(s.mark_overflows, 0, "a chain linked last fits one entry");
            }
            h.verify().unwrap();
            // Every frame and leaf intact.
            let mut cur = Some(top);
            let mut i = n;
            let link = if link_first { 0 } else { 2 };
            while let Some(f) = cur {
                i -= 1;
                let leaf = ref_of(h.word(f, if link_first { 2 } else { 1 }));
                assert_eq!(h.word(leaf, 0), (((2 * i + 1) as u32) << 1) | 1);
                cur = Ref::from_word(h.word(f, link));
            }
            assert_eq!(i, 0);
            assert_eq!(h.collect([]).freed_objects, 3 * n);
        }
    }
}

/// Overflowed objects both above and below the rescan cursor, repeatedly:
/// several interleaved downward chains hanging off one wide root. The
/// single-cursor rescan sweeps the span about once per interleaved chain,
/// so the cost is O(chains * heap): linear in the chain length.
#[test]
fn interleaved_chains_overflow_in_both_directions() {
    for len in [400, 1600] {
        interleaved_chains(8, len);
    }
}

fn interleaved_chains(chains: usize, len: usize) {
    let mut h = heap(chains * len * 3 * 16 + 4096);
    let mark = h.save();
    let tops: Vec<RootSlot> = (0..chains).map(|_| h.push(0)).collect();
    let mut rng = Rng(7);
    for _ in 0..chains * len {
        let c = rng.below(chains);
        // Linked first, so that the chains overflow (see `frame_chain`).
        let f = node(&mut h, 3, 3);
        h.set_word(f, 0, h.root(tops[c]));
        h.set_root(tops[c], f.to_word());
        for slot in 1..3 {
            let leaf = node(&mut h, 1, 1);
            h.set_word(f, slot, leaf.to_word());
        }
    }
    let words: Vec<u32> = tops.iter().map(|&t| h.root(t)).collect();
    h.restore(mark);
    let arr = h
        .alloc(Header::new(K_NODE, 0, SCAN_ALL), chains * 4)
        .unwrap();
    for (i, &w) in words.iter().enumerate() {
        h.set_word(arr, i, w);
    }
    let blocks = (h.capacity() / BLOCK_BYTES) as u32;
    let s = h.collect([arr.to_word()]);
    assert_eq!(s.live_objects, 1 + 3 * chains * len);
    assert!(s.mark_overflows > 0);
    let bound = (chains as u32 + 1) * blocks;
    assert!(
        s.rescan_blocks <= bound,
        "len={len}: rescan examined {} blocks, bound {bound}",
        s.rescan_blocks
    );
    h.verify().unwrap();
}

#[test]
fn long_plain_list_does_not_need_rescan() {
    let mut h = heap(64 * 1024);
    let mut prev = 0;
    for _ in 0..2000 {
        let nd = node(&mut h, 1, 1);
        h.set_word(nd, 0, prev);
        prev = nd.to_word();
    }
    let s = h.collect([prev]);
    assert_eq!((s.mark_overflows, s.rescan_blocks), (0, 0));
    assert_eq!(s.live_objects, 2000);
}

/// A wide object takes one mark-stack entry however many children it has
/// (ADR 0015 D2; before, each traced child took one and 600 overflowed).
#[test]
fn wide_object_does_not_overflow_mark_stack() {
    let mut h = heap(64 * 1024);
    let n = 600;
    let arr = h.alloc(Header::new(K_NODE, 0, SCAN_ALL), n * 4).unwrap();
    for i in 0..n {
        let child = node(&mut h, 1, 1);
        let grandchild = node(&mut h, 0, 0);
        h.set_word(child, 0, grandchild.to_word());
        h.set_word(arr, i, child.to_word());
    }
    let s = h.collect([arr.to_word()]);
    assert_eq!((s.mark_overflows, s.rescan_blocks), (0, 0));
    assert_eq!(s.live_objects, 1 + 2 * n);
    h.verify().unwrap();
}

// ---- roots -------------------------------------------------------------------

#[test]
fn root_stack_save_push_restore() {
    let mut h = heap(1024);
    let outer = h.save();
    let a = node(&mut h, 0, 0);
    h.push(a.to_word());
    let inner = h.save();
    let b = node(&mut h, 0, 0);
    let slot = h.push(b.to_word());
    assert_eq!(h.root(slot), b.to_word());
    assert_eq!(h.root_depth(), 2);
    h.collect([]);
    assert!(h.is_object(a) && h.is_object(b));
    h.restore(inner);
    h.collect([]);
    assert!(h.is_object(a) && !h.is_object(b));
    h.restore(outer);
    h.collect([]);
    assert!(!h.is_object(a));
    assert_eq!(h.root_depth(), 0);
}

/// mruby's idiom: save once, restore at the end of every iteration.
#[test]
fn root_mark_is_reusable() {
    let mut h = heap(1024);
    let keep = node(&mut h, 0, 0);
    h.push(keep.to_word());
    let mark = h.save();
    for _ in 0..20 {
        let t = node(&mut h, 0, 0);
        h.push(t.to_word());
        h.collect([]);
        assert!(h.is_object(t));
        h.restore(mark);
        assert_eq!(h.root_depth(), 1);
    }
    h.collect([]);
    assert_eq!(live(&h), 1);
    let m2 = mark; // Copy
    h.restore(m2);
    h.restore(mark);
    assert_eq!(h.root_depth(), 1);
}

#[test]
fn set_root_updates_an_accumulator() {
    let mut h = heap(1024);
    let m = h.save();
    let acc = h.push(0);
    for _ in 0..10 {
        let nd = node(&mut h, 1, 1);
        h.set_word(nd, 0, h.root(acc));
        h.set_root(acc, nd.to_word());
        h.collect([]);
    }
    assert_eq!(live(&h), 10);
    h.restore(m);
    h.collect([]);
    assert_eq!(live(&h), 0);
}

#[test]
fn root_stack_capacity() {
    let mut h = heap(1024);
    assert_eq!(h.root_capacity(), DEFAULT_ROOT_CAPACITY);
    h.set_root_capacity(ROOT_RESERVE + 3);
    let m = h.save();
    for i in 0..3 {
        h.try_push(i).unwrap();
    }
    // try_push leaves the reserve; push may use it, up to the capacity.
    assert_eq!(h.try_push(9), Err(RootStackFull));
    assert_eq!(h.root_depth(), 3);
    for i in 0..ROOT_RESERVE as u32 {
        h.push(i);
    }
    assert_eq!(h.root_depth(), h.root_capacity());
    assert_eq!(h.try_push(9), Err(RootStackFull));
    h.restore(m);
    h.set_root_capacity(ROOT_RESERVE + 5);
    assert!(h.try_push(9).is_ok());
    h.restore(m);
    // A capacity below the reserve: try_push always fails.
    h.set_root_capacity(ROOT_RESERVE - 1);
    assert_eq!(h.try_push(9), Err(RootStackFull));
    h.push(1);
    h.restore(m);
}

#[test]
#[should_panic(expected = "root stack overflow")]
fn root_stack_overflow_panics() {
    let mut h = heap(256);
    h.set_root_capacity(1);
    h.push(1);
    h.push(1);
}

#[test]
fn root_scope_guard() {
    let mut h = heap(1024);
    let a;
    {
        let mut s = h.scope();
        a = node(&mut s, 0, 0);
        s.push(a.to_word());
        {
            let mut s2 = s.scope();
            let b = node(&mut s2, 0, 0);
            s2.push(b.to_word());
            assert_eq!(s2.root_depth(), 2);
            s2.collect([]);
            assert!(s2.is_object(b));
        }
        assert_eq!(s.root_depth(), 1);
        let st = s.collect([]);
        assert_eq!(st.freed_objects, 1);
        assert!(s.is_object(a));
    }
    assert_eq!(h.root_depth(), 0);
    h.collect([]);
    assert!(!h.is_object(a));
}

// ---- collection API variants ------------------------------------------------

#[test]
fn phased_collection_and_drop_aborts() {
    let mut h = heap(1024);
    let a = node(&mut h, 1, 1);
    let b = node(&mut h, 0, 0);
    let c0 = node(&mut h, 0, 0);
    h.set_word(a, 0, c0.to_word());
    {
        let mut c = h.begin_collection();
        assert!(c.heap().is_object(a));
        c.mark(a.to_word());
        c.heap().verify().unwrap(); // MARK bits allowed mid-collection
                                    // Dropped without finish(): aborted, nothing freed.
    }
    assert!(h.is_object(a) && h.is_object(b) && h.is_object(c0));
    assert_eq!(h.stats().collections, 0);
    h.verify().unwrap(); // and no stray MARK bits left
    let c = h.begin_collection();
    c.abort();
    assert_eq!(live(&h), 3);
    h.verify().unwrap();
    let st = {
        let mut c = h.begin_collection();
        c.mark_all([a.to_word()]);
        c.finish()
    };
    assert_eq!(st.live_objects, 2);
    assert!(!h.is_object(b));
    assert_eq!(h.stats().collections, 1);
    h.verify().unwrap();
}

/// Root enumeration that bails out with `?` part-way must not free the
/// objects reachable only from the roots it never got to.
#[test]
fn early_return_during_root_enumeration_frees_nothing() {
    fn enumerate(h: &mut Heap, roots: &[u32], fail_at: usize) -> Result<CollectStats, ()> {
        let mut c = h.begin_collection();
        for (i, &w) in roots.iter().enumerate() {
            if i == fail_at {
                Err(())?;
            }
            c.mark(w);
        }
        Ok(c.finish())
    }
    let mut h = heap(1024);
    let a = node(&mut h, 0, 0);
    let b = node(&mut h, 0, 0);
    let roots = [a.to_word(), b.to_word()];
    assert!(enumerate(&mut h, &roots, 1).is_err());
    assert!(h.is_object(a) && h.is_object(b));
    h.verify().unwrap();
    let s = enumerate(&mut h, &roots, usize::MAX).unwrap();
    assert_eq!((s.live_objects, s.freed_objects), (2, 0));
}

#[test]
fn leaked_collection_is_recovered() {
    let mut h = heap(1024);
    let a = node(&mut h, 0, 0);
    let mut c = h.begin_collection();
    c.mark(a.to_word());
    core::mem::forget(c);
    assert!(h.verify().is_ok(), "marking flag still set; MARK tolerated");
    let st = h.collect([]);
    assert_eq!(st.freed_objects, 1, "stale marks are cleared, not trusted");
    h.verify().unwrap();
}

// ---- emergency reserve -------------------------------------------------------

#[test]
fn emergency_reserve() {
    let mut h = heap(16 * 33); // 32 usable blocks
    h.reserve_emergency(28).unwrap(); // 2 blocks
    let e = h.emergency().unwrap();
    assert_eq!(h.used(), 32);
    h.collect([]);
    assert_eq!(h.emergency(), Some(e), "reserve survives collection");
    // Fill the heap.
    let mut n = 0;
    while h.alloc(Header::new(1, 0, 0), 0).is_ok() {
        n += 1;
    }
    assert_eq!(n, 30);
    assert!(h.release_emergency());
    assert!(!h.release_emergency());
    assert_eq!(h.emergency(), None);
    let exc = h.alloc(Header::new(9, 0, 0), 20).unwrap();
    assert_eq!(exc, e, "the exception lands in the released block");
    h.verify().unwrap();
    // Re-reserving after OOM fails until memory is freed.
    assert!(h.reserve_emergency(0).is_err());
    h.collect([]);
    h.reserve_emergency(0).unwrap();
    h.reserve_emergency(12).unwrap(); // replaces, no leak
    assert_eq!(h.used(), 16);
    h.verify().unwrap();
}

// ---- static region ----------------------------------------------------------

#[test]
fn from_static_unaligned_buffer() {
    let buf: &'static mut [u8] = std::boxed::Box::leak(vec![0xEEu8; 4099].into_boxed_slice());
    let mut h = Heap::from_static(&mut buf[3..]);
    // 4096 bytes minus alignment slack and the mark stack (512 bytes):
    // ~1/65 of the rest goes to the ATB.
    let blocks = h.capacity() / 16 + 1;
    assert!(blocks * 16 + blocks.div_ceil(4) + 512 <= 4096);
    assert!(blocks >= 215, "{blocks}");
    h.verify().unwrap();
    let mut objs = Vec::new();
    while let Ok(r) = h.alloc(Header::new(1, 0, 1), 0) {
        assert_eq!(h.word(r, 0), 0, "garbage in the buffer never leaks out");
        objs.push(r);
    }
    assert_eq!(objs.len(), blocks - 1);
    h.collect(objs.iter().take(10).map(|r| r.to_word()));
    assert_eq!(live(&h), 10);
    h.verify().unwrap();
}

#[test]
#[should_panic(expected = "too small")]
fn from_static_too_small() {
    let buf: &'static mut [u8] = std::boxed::Box::leak(vec![0u8; 20].into_boxed_slice());
    let _ = Heap::from_static(buf);
}

// ---- accounting, stress flag, debug helpers --------------------------------

#[test]
fn accounting() {
    let mut h = heap(4096);
    let a = node(&mut h, 0, 10); // 3 blocks
    let _b = node(&mut h, 0, 0);
    let st = h.stats();
    assert_eq!(
        (st.used, st.peak, st.allocs, st.collections),
        (64, 64, 2, 0)
    );
    h.collect([a.to_word()]);
    let st = h.stats();
    assert_eq!(
        (st.used, st.peak, st.collections, st.freed_last),
        (48, 64, 1, 16)
    );
    h.reset_peak();
    assert_eq!(h.peak(), 48);
    h.record_pause(120);
    h.record_pause(80);
    assert_eq!(h.stats().max_pause_us, 120);
    assert_eq!(st.capacity, 4096 - 16);
}

#[test]
fn net_allocation_counters() {
    // ADR 0015 D3/D9: bytes claimed, bytes released eagerly (free, grow),
    // net allocation since the last collection.
    let mut h = heap(4096);
    assert_eq!(h.stats().region_bytes % 16, 0);
    assert!(h.stats().region_bytes > 4096);
    let a = node(&mut h, 0, 10); // 3 blocks
    let b = node(&mut h, 0, 0); // 1 block
    let st = h.stats();
    assert_eq!((st.bytes_claimed, st.bytes_released_eager), (64, 0));
    assert_eq!(st.allocated_since_gc, 64);
    assert!(h.free(b));
    // Shrink in place (3 -> 1 block) releases 32; growing back claims 32.
    let a = h.grow(a, 0).unwrap();
    let a = h.grow(a, 10 * 4).unwrap();
    let st = h.stats();
    assert_eq!((st.bytes_claimed, st.bytes_released_eager), (96, 48));
    assert_eq!(st.allocated_since_gc, 48);
    let _c = node(&mut h, 0, 0);
    let s = h.collect([a.to_word()]);
    assert_eq!(s.freed_bytes, 16);
    let st = h.stats();
    // A collection's frees are not eager; the net count restarts.
    assert_eq!((st.bytes_claimed, st.bytes_released_eager), (112, 48));
    assert_eq!((st.allocated_since_gc, st.live_last), (0, 48));
    // Freeing an object older than the collection: net stays at 0.
    assert!(h.free(a));
    assert_eq!(h.stats().allocated_since_gc, 0);
    assert_eq!(h.stats().alloc_sweep_blocks_max, 0);
}

#[test]
fn search_span_counter() {
    // Allocations that miss their free list count the table words their
    // first-fit search visited; a request that fits nowhere visits every
    // word from the hint.
    let mut h = heap(64 * 16);
    h.lists_off = true;
    let _a = node(&mut h, 0, 0); // block 1, at the hint: no search
    assert_eq!(h.stats().alloc_search_words_max, 0);
    let f = h.alloc(Header::new(K_NODE, 0, 0), 29 * 16).unwrap(); // 2..32
    let _m = node(&mut h, 0, 0); // block 32
    assert!(h.free(f));
    // Free runs of 30 and 31 blocks: 40 fit nowhere; the search visits
    // blocks 2..64, 4 table words.
    assert_eq!(
        h.alloc(Header::new(K_NODE, 0, 0), 39 * 16),
        Err(AllocError::NoSpace)
    );
    assert_eq!(h.stats().alloc_search_words_max, 4);
    // A clock resets the maxima and times the slow path.
    fn tick() -> u64 {
        use core::sync::atomic::{AtomicU64, Ordering};
        static T: AtomicU64 = AtomicU64::new(0);
        T.fetch_add(5, Ordering::Relaxed)
    }
    h.set_alloc_clock(Some(tick));
    assert_eq!(h.stats().alloc_search_words_max, 0);
    // 17 blocks: past the fast path's bump, the first-fit search.
    let _b = h.alloc(Header::new(K_NODE, 0, 0), 16 * 16).unwrap();
    assert!(h.stats().alloc_max_ticks > 0);
    assert_eq!(h.stats().alloc_sweep_max_ticks, 0);
}

#[test]
fn split_rescan_then_finish() {
    // The overflow rescan as its own call: `finish` then only sweeps.
    let n = 500;
    let mut h = heap(n * 2 * 16 + 1024);
    let list = deep_list(&mut h, n);
    let mut c = h.begin_collection();
    c.mark(list.to_word());
    c.rescan();
    c.rescan(); // idempotent
    let s = c.finish();
    assert!(s.mark_overflows > 0 && s.rescan_blocks > 0);
    assert_eq!((s.live_objects, s.freed_objects), (2 * n, 0));
    h.verify().unwrap();
}

#[test]
fn stress_flag() {
    let mut h = heap(256);
    assert_eq!(h.stress(), cfg!(feature = "stress"));
    h.set_stress(true);
    assert!(h.stress());
    h.set_stress(false);
    assert!(!h.stress());
}

#[test]
fn objects_iteration_is_a_position_independent_dump() {
    let mut h = heap(1024);
    let a = h.alloc(Header::new(5, 0, 0), 0).unwrap();
    let b = h.alloc(Header::new(6, 1, 0), 20).unwrap();
    let c = h.alloc(Header::new(7, 0, 0), 60).unwrap();
    h.free(b);
    let dump: Vec<(u32, u8, usize)> = h
        .objects()
        .map(|o| (o.r.offset(), o.header.kind(), o.size_bytes))
        .collect();
    assert_eq!(dump, vec![(a.offset(), 5, 16), (c.offset(), 7, 64)]);
    assert_eq!((a.offset(), c.offset()), (16, 64));
}

#[test]
fn verify_detects_corruption() {
    let mut h = heap(1024);
    let a = node(&mut h, 1, 1);
    let b = node(&mut h, 0, 0);
    h.set_word(a, 0, b.to_word());
    h.free(b); // a now holds a dangling reference
    assert_eq!(
        h.verify(),
        Err(VerifyError::DanglingRef {
            object: a,
            index: 0,
            word: b.to_word()
        })
    );
    h.set_word(a, 0, 0);
    h.verify().unwrap();

    let m = h.save();
    h.push(0x300);
    assert_eq!(
        h.verify(),
        Err(VerifyError::DanglingRoot {
            slot: 0,
            word: 0x300
        })
    );
    h.restore(m);

    let t = a.block() + 2;
    h.atb_set(t, TAIL);
    assert_eq!(h.verify(), Err(VerifyError::OrphanTail(t as u32)));
    h.atb_set(t, HEAD);
    assert!(matches!(h.verify(), Err(VerifyError::UsedMismatch { .. })));
    h.atb_set(t, crate::heap::MARK);
    assert_eq!(h.verify(), Err(VerifyError::StrayMark(t as u32)));
    h.atb_set(t, FREE);
    h.verify().unwrap();
    h.atb_set(0, HEAD);
    assert_eq!(h.verify(), Err(VerifyError::Block0Used));
    h.atb_set(0, FREE);
    h.hint = 3;
    assert!(matches!(h.verify(), Err(VerifyError::BadHint { .. })));
}

// ---- randomized stress ------------------------------------------------------

/// Random alloc / link / unroot / free / grow / collect against a model.
/// After every collection: `verify()` passes, the live set equals the set
/// reachable from the roots (computed independently), and every object's
/// identity tag (an untraced word) is intact.
#[test]
fn randomized_stress() {
    for seed in [1u32, 0xC0FFEE, 0xDEAD_BEEF, 12345] {
        stress_run(seed, 3000, 32 * 1024, false);
    }
}

// The same workload with lazy collections (ADR 0015 D4), eager frees of
// singly referenced objects, sweep chunks at random points and `verify`
// after every step: allocations land in the unswept region (black), on
// blocks freed early there, and on free-list entries.
#[test]
fn randomized_stress_lazy_sweep() {
    for seed in [1u32, 0xC0FFEE, 0xDEAD_BEEF, 12345, 99] {
        stress_run(seed, 3000, 32 * 1024, true);
    }
}

/// A collection with `roots`: eager, or leaving the sweep lazy.
fn gc(h: &mut Heap, roots: &[u32], lazy: bool) {
    let mut c = h.begin_collection();
    c.mark_all(roots.iter().copied());
    if lazy {
        c.finish_lazy();
    } else {
        c.finish();
    }
}

fn stress_run(seed: u32, steps: usize, cap: usize, lazy: bool) {
    let mut rng = Rng(seed);
    let mut h = heap(cap);
    if lazy {
        h.set_stress(true);
    }
    h.set_root_capacity(64);
    h.reserve_emergency(16).unwrap();
    let mut roots: Vec<u32> = Vec::new(); // VM roots
    let mut tag = 0u32;
    // Object layout: words [0, scan) traced refs; last word = tag (untraced).
    fn alloc_obj(h: &mut Heap, rng: &mut Rng, tag: &mut u32) -> Option<Ref> {
        let scan = rng.below(6) as u16;
        let big = rng.below(10) == 0;
        let words = scan as usize + 1 + rng.below(if big { 60 } else { 4 });
        let r = h.alloc(Header::new(K_NODE, 0, scan), words * 4).ok()?;
        *tag += 1;
        let last = h.payload_words(r) - 1;
        h.set_word(r, last, (*tag << 1) | 1);
        Some(r)
    }
    let mut collections = 0;
    for _ in 0..steps {
        match rng.below(100) {
            0..=44 => {
                let r = match alloc_obj(&mut h, &mut rng, &mut tag) {
                    Some(r) => r,
                    None => {
                        gc(&mut h, &roots, lazy);
                        collections += 1;
                        check_model(&h, &roots);
                        continue;
                    }
                };
                if rng.below(3) == 0 || roots.is_empty() {
                    roots.push(r.to_word());
                } else {
                    // Link from a random rooted object, which keeps it alive.
                    let p = ref_of(roots[rng.below(roots.len())]);
                    let scan = h.header(p).scan() as usize;
                    if scan > 0 {
                        h.set_word(
                            p,
                            rng.below(scan),
                            r.to_word() | ((rng.below(4) as u32) << 2),
                        );
                    } else {
                        roots.push(r.to_word());
                    }
                }
            }
            45..=59 => {
                // Random link between live reachable objects (may form cycles).
                let objs: Vec<Ref> = h.objects().map(|o| o.r).collect();
                if roots.is_empty() || objs.is_empty() {
                    continue;
                }
                let p = ref_of(roots[rng.below(roots.len())]);
                let scan = h.header(p).scan() as usize;
                let reach = reachable(&h, &roots);
                let targets: Vec<&u32> = reach.iter().collect();
                if scan > 0 && !targets.is_empty() {
                    let t = *targets[rng.below(targets.len())];
                    h.set_word(p, rng.below(scan), t);
                }
            }
            60..=74 => {
                if !roots.is_empty() {
                    roots.swap_remove(rng.below(roots.len()));
                }
            }
            75..=79 => {
                // Root-stack churn: temporarily rooted allocation.
                let m = h.save();
                if let Some(r) = alloc_obj(&mut h, &mut rng, &mut tag) {
                    h.push(r.to_word());
                    gc(&mut h, &roots, lazy);
                    collections += 1;
                    assert!(h.is_object(r));
                }
                h.restore(m);
            }
            85..=87 if lazy => {
                // Free a singly referenced root eagerly (as the VM frees a
                // frame on return), in the swept or the unswept region.
                if roots.is_empty() {
                    continue;
                }
                let i = rng.below(roots.len());
                let r = ref_of(roots[i]);
                if count_refs(&h, &roots, r) != 1 || h.emergency() == Some(r) {
                    continue;
                }
                roots.swap_remove(i);
                assert!(h.free(r));
            }
            88..=91 if lazy => {
                h.sweep_chunk();
            }
            80..=84 => {
                // Grow a rooted object; only its root refers to it if nothing
                // else does, so only grow objects with exactly one reference.
                if roots.is_empty() {
                    continue;
                }
                let i = rng.below(roots.len());
                let r = ref_of(roots[i]);
                if count_refs(&h, &roots, r) != 1 {
                    continue;
                }
                let old_tag = h.word(r, h.payload_words(r) - 1);
                let new_bytes = (h.payload_words(r) + rng.below(20)) * 4;
                if let Ok(nr) = h.grow(r, new_bytes) {
                    // Keep the tag in the last word.
                    let last = h.payload_words(nr) - 1;
                    h.set_word(nr, last, old_tag);
                    roots[i] = nr.to_word();
                }
            }
            _ => {
                gc(&mut h, &roots, lazy);
                collections += 1;
                check_model(&h, &roots);
            }
        }
        if h.stress() {
            h.verify().unwrap();
        }
    }
    if lazy {
        // Some collections left their sweep to allocations.
        assert!(h.stats().alloc_sweep_blocks_max > 0, "seed {seed}");
    }
    h.collect(roots.iter().copied());
    check_model(&h, &roots);
    roots.clear();
    h.collect([]);
    assert_eq!(live(&h), 1, "only the emergency reserve is left");
    assert!(collections > 10, "seed {seed}: {collections}");
}

fn traced_refs(h: &Heap, r: Ref) -> Vec<u32> {
    let scan = h.header(r).scan() as usize;
    let n = if scan == SCAN_ALL as usize {
        h.payload_words(r)
    } else {
        scan.min(h.payload_words(r))
    };
    (0..n)
        .map(|i| h.word(r, i))
        .filter(|&w| is_heap_ref(w))
        .map(|w| ref_of(w).to_word())
        .collect()
}

fn reachable(h: &Heap, roots: &[u32]) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<u32> = roots.iter().map(|&w| ref_of(w).to_word()).collect();
    while let Some(w) = todo.pop() {
        if seen.insert(w) {
            todo.extend(traced_refs(h, ref_of(w)));
        }
    }
    seen
}

fn count_refs(h: &Heap, roots: &[u32], target: Ref) -> usize {
    let t = target.to_word();
    let from_roots = roots.iter().filter(|&&w| ref_of(w).to_word() == t).count();
    let from_heap: usize = h
        .objects()
        .map(|o| traced_refs(h, o.r).iter().filter(|&&w| w == t).count())
        .sum();
    from_roots + from_heap
}

fn check_model(h: &Heap, roots: &[u32]) {
    h.verify().unwrap();
    let mut expect = reachable(h, roots);
    if let Some(e) = h.emergency() {
        expect.insert(e.to_word());
    }
    let got: BTreeSet<u32> = h.objects().map(|o| o.r.to_word()).collect();
    assert_eq!(got, expect, "live set == reachable set");
    for &w in roots {
        let r = ref_of(w);
        let tag = h.word(r, h.payload_words(r) - 1);
        assert_eq!(tag & 1, 1, "tag word intact");
    }
}

#[test]
fn randomized_stress_with_stress_flag_verifies_every_step() {
    // Same workload, smaller, with per-step verify.
    let mut rng = Rng(77);
    let mut h = heap(8 * 1024);
    h.set_stress(true);
    let mut roots = Vec::new();
    for _ in 0..500 {
        if h.stress() {
            h.collect(roots.iter().copied());
        }
        let scan = rng.below(3) as u16;
        let r = match h.alloc(Header::new(1, 0, scan), (scan as usize + rng.below(5)) * 4) {
            Ok(r) => r,
            Err(_) => {
                roots.clear();
                continue;
            }
        };
        if scan > 0 && !roots.is_empty() {
            h.set_word(r, 0, roots[rng.below(roots.len())]);
        }
        if rng.below(4) == 0 {
            roots.clear();
        }
        roots.push(r.to_word());
        h.verify().unwrap();
    }
    assert!(h.stats().collections >= 500);
}

// ---- lazy sweep (ADR 0015 D4) ------------------------------------------------

/// A heap of `blocks` usable blocks, lists on, after a lazy collection
/// that kept `keep` alive: the sweep is pending from block 0.
fn lazy_after(h: &mut Heap, keep: &[Ref]) {
    let roots: Vec<u32> = keep.iter().map(|r| r.to_word()).collect();
    gc(h, &roots, true);
    assert!(h.sweep_pending());
    h.verify().unwrap();
}

/// Sweeps chunk by chunk, verifying after each.
fn sweep_out(h: &mut Heap) {
    while h.sweep_pending() {
        assert!(h.sweep_chunk() > 0);
        h.verify().unwrap();
    }
}

#[test]
fn lazy_collection_leaves_garbage_until_swept() {
    let mut h = heap(64 * 1024);
    let keep = node(&mut h, 1, 3);
    let garbage: Vec<Ref> = (0..100).map(|_| node(&mut h, 0, 3)).collect();
    let kept_child = node(&mut h, 0, 0);
    h.set_word(keep, 0, kept_child.to_word());
    let used = h.used();
    lazy_after(&mut h, &[keep]);
    // Marking freed nothing yet: `used` still counts the garbage, which
    // is no longer an object for `objects` or `verify`.
    assert_eq!(h.used(), used);
    assert_eq!(live(&h), 2);
    let st = h.stats();
    assert!(st.sweep_pending);
    assert_eq!(st.allocated_since_gc, 0);
    assert!(h.is_object(garbage[0]), "garbage stays HEAD until swept");
    sweep_out(&mut h);
    assert_eq!(h.used(), 2 * 16);
    let st = h.stats();
    assert_eq!((st.live_last, st.freed_last), (32, 100 * 16));
    assert!(!st.sweep_pending);
    assert_eq!(
        st.bytes_released_eager, 0,
        "the sweep is not an eager release"
    );
    assert!(!h.is_object(garbage[0]));
}

#[test]
fn allocation_sweeps_chunks_on_demand() {
    // 2,000 garbage objects of 2 blocks: an allocation finds nothing in the
    // empty swept region and sweeps one chunk, not the heap.
    let mut h = heap(80 * 1024);
    for _ in 0..2000 {
        node(&mut h, 0, 7);
    }
    lazy_after(&mut h, &[]);
    let a = node(&mut h, 0, 7);
    assert!(h.sweep_pending());
    let st = h.stats();
    // One chunk: 256 blocks and the end of the object across block 256.
    assert_eq!(st.alloc_sweep_blocks_max, 257);
    assert_eq!(a.block(), 1, "the lowest run, from the first chunk");
    h.verify().unwrap();
    // The rest of the chunk serves the next ones without a sweep.
    let b = node(&mut h, 0, 7);
    assert_eq!(b.block(), 3);
    // The rest gets swept by allocations or `finish_sweep`.
    h.finish_sweep();
    assert!(!h.sweep_pending());
    assert_eq!(h.used(), 64);
    h.verify().unwrap();
}

#[test]
fn eager_free_in_the_unswept_region_then_allocation_there() {
    // A frame freed on return before the sweep reached it: its blocks are
    // FREE in the unswept region and go on the free list; the next
    // allocation of its size takes them, written MARK (R1), and the sweep
    // keeps it.
    let mut h = heap(64 * 1024);
    let mut objs = Vec::new();
    for _ in 0..600 {
        objs.push(node(&mut h, 0, 3));
    }
    let frame = objs[500]; // far above the first chunk
    lazy_after(&mut h, &[frame]);
    assert!(frame.block() >= 256);
    assert!(h.free(frame));
    h.verify().unwrap();
    let again = node(&mut h, 0, 3);
    assert_eq!(again, frame, "the free list hands back the freed frame");
    assert!(h.sweep_pending());
    h.set_word(again, 0, 0x1234_5679);
    h.verify().unwrap();
    sweep_out(&mut h);
    assert!(h.is_object(again), "allocated black, kept by the sweep");
    assert_eq!(h.word(again, 0), 0x1234_5679);
    assert_eq!(live(&h), 1);
}

#[test]
fn free_list_pop_above_the_sweep() {
    // A list entry above `sweep_ptr`, from an eager free of a 3-block
    // object: popped for a 3-block request (and split for a 2-block one).
    let mut h = heap(64 * 1024);
    let mut objs = Vec::new();
    for _ in 0..400 {
        objs.push(node(&mut h, 0, 10)); // 3 blocks
    }
    let keep = objs[300];
    lazy_after(&mut h, &[keep]);
    assert!(h.free(keep));
    // Two blocks from the 3-block run; its last block goes on list 1.
    let a = node(&mut h, 0, 7);
    assert_eq!(a, keep);
    let b = node(&mut h, 0, 0);
    assert_eq!(b.block(), keep.block() + 2);
    h.verify().unwrap();
    sweep_out(&mut h);
    assert!(h.is_object(a) && h.is_object(b));
    assert_eq!(live(&h), 2);
}

#[test]
fn grow_in_place_across_the_sweep_pointer_and_a_chunk_end() {
    // An object below `sweep_ptr` grows in place into FREE blocks above
    // it, then across the end of the next chunk: the TAILs it gained in
    // the unswept region start a chunk (nothing being freed, R2) and stay.
    let mut h = heap(64 * 1024);
    let mut filler = Vec::new();
    for _ in 0..300 {
        filler.push(node(&mut h, 0, 3));
    }
    // Free blocks 250..290 eagerly before the collection: FREE in the
    // unswept region, so in-place growth can use them.
    for r in &filler[249..289] {
        assert!(h.free(*r));
    }
    let obj = filler[248]; // block 249
    lazy_after(&mut h, &[obj]);
    // Sweep the first chunk (blocks 0..256): `obj` at 249 is swept.
    h.sweep_chunk();
    assert_eq!(h.stats().sweep_pending, true);
    // Grow 1 -> 20 blocks: 249..269, across sweep_ptr = 256.
    let g = h.grow(obj, 19 * 16 + 12).unwrap();
    assert_eq!(g, obj, "grown in place");
    h.set_word(g, 75, 0x55);
    h.verify().unwrap();
    // Grow again across the next chunk end (512) is impossible here (the
    // blocks after 290 are garbage, not FREE): it relocates.
    let g2 = h.grow(g, 300 * 16).unwrap();
    assert_ne!(g2, g);
    assert_eq!(h.word(g2, 75), 0x55);
    h.verify().unwrap();
    sweep_out(&mut h);
    assert!(h.is_object(g2));
    assert_eq!(h.size_blocks(g2), 301);
    assert_eq!(live(&h), 1);
}

#[test]
fn growth_across_a_chunk_end_survives_the_sweep() {
    // In-place growth from the swept region far into the unswept one,
    // across several chunk boundaries.
    let mut h = heap(64 * 1024);
    let a = node(&mut h, 0, 0); // block 1
    let big = h.alloc(Header::new(K_RAW, 0, 0), 1000 * 16).unwrap(); // 2..1003
    assert!(h.free(big));
    lazy_after(&mut h, &[a]);
    h.sweep_chunk(); // 0..256
    let g = h.grow(a, 700 * 16).unwrap(); // 1..702: chunks end at 256 and 512
    assert_eq!(g, a);
    h.verify().unwrap();
    sweep_out(&mut h);
    assert_eq!(h.size_blocks(g), 701);
    assert_eq!(live(&h), 1);
}

#[test]
fn garbage_straddling_a_chunk_end_is_freed_whole() {
    // A garbage object across the nominal end of the first chunk: the
    // chunk runs on to its end (R2), so the next chunk starts with nothing
    // being freed, and the live object right after it stays.
    let mut h = heap(64 * 1024);
    let mut objs = Vec::new();
    for _ in 0..250 {
        objs.push(node(&mut h, 0, 0)); // blocks 1..251
    }
    let straddle = h.alloc(Header::new(K_RAW, 0, 0), 40 * 16).unwrap(); // 251..292
    assert_eq!(straddle.block(), 251);
    let after = node(&mut h, 0, 0); // block 292
    lazy_after(&mut h, &[objs[0], after]);
    let swept = h.sweep_chunk();
    assert!(swept > 256, "ran on past the nominal end: {swept}");
    h.verify().unwrap();
    assert!(!h.is_object(straddle));
    sweep_out(&mut h);
    assert!(h.is_object(after));
    assert_eq!(live(&h), 2);
}

#[test]
fn invalid_free_list_entries_drop_the_list() {
    // R3: a list entry whose blocks are no longer FREE (or out of range)
    // is not used, and the rest of its list goes too.
    let mut h = heap(4096);
    let objs: Vec<Ref> = (0..10).map(|_| node(&mut h, 0, 0)).collect();
    assert!(h.free(objs[2]));
    assert!(h.free(objs[5]));
    // List 1: 6 -> 3. Corrupt the head's link and take 6 by another path.
    let six = objs[5].block();
    h.mem[six * 4] = 0xFFFF_FFF0;
    h.lists_off = true;
    let x = h.grow(objs[4], 16 + 12).unwrap(); // 5 grows in place over 6
    assert_eq!(x, objs[4]);
    h.lists_off = false;
    assert_eq!(h.lists[0] as usize, six);
    assert_eq!(h.pop_list(1), None, "6 is taken: the list is dropped");
    assert_eq!(h.lists[0], 0);
    // An out-of-range link is dropped at its pop too.
    assert!(h.free(objs[7]));
    h.mem[objs[7].block() * 4] = 1_000_000;
    assert_eq!(h.pop_list(1), Some(objs[7].block()));
    assert_eq!(h.lists[0], 1_000_000);
    assert_eq!(h.pop_list(1), None);
    assert_eq!(h.lists[0], 0);
    h.verify().unwrap();
    // First fit still finds what the lists lost.
    assert_eq!(node(&mut h, 0, 0), objs[2]);
}

#[test]
fn free_list_link_near_u32_max_is_dropped() {
    // R3 with a link that is object data near `u32::MAX` (the small Int
    // -1 is 0xFFFF_FFFF): on a 32-bit target `e + n` wrapped and the
    // range check passed (the M7 review's finding; the QEMU regression is
    // t/qemu/freelist-link-wrap.raku). The check must not wrap.
    let mut h = heap(4096);
    let h1 = node(&mut h, 0, 3);
    let _g = node(&mut h, 0, 3);
    let x = node(&mut h, 0, 3);
    let f = node(&mut h, 0, 7); // 2 blocks
    let _y = node(&mut h, 0, 3);
    let fb = f.block();
    assert_eq!(fb, x.block() + 1);
    assert!(h.free(f));
    assert_eq!(h.lists[1] as usize, fb);
    // X grows in place over F; its payload word 3 is F's first word.
    assert_eq!(h.grow(x, 11 * 4).unwrap(), x);
    h.set_word(x, 3, 0xFFFF_FFFF);
    // X relocates: its blocks go back without feeding the lists.
    assert_ne!(h.grow(x, 40 * 4).unwrap(), x);
    assert!(h.free(h1));
    // A 2-block request pops F's run and loads the data word as the link.
    let a = h.alloc(Header::new(K_NODE, 0, 0), 28).unwrap();
    assert_eq!(a.block(), fb);
    assert_eq!(h.lists[1], 0xFFFF_FFFF);
    assert_eq!(h.pop_list(2), None, "the data link is dropped");
    assert_eq!(h.lists[1], 0);
    h.verify().unwrap();

    // The same link stored in a FREE listed block, popped twice, for
    // every list length near the wrap.
    for link in [0xFFFF_FFFFu32, 0xFFFF_FFFD, 0xFFFF_FFF0] {
        let mut h = heap(4096);
        let objs: Vec<Ref> = (0..4).map(|_| node(&mut h, 0, 7)).collect();
        assert!(h.free(objs[1]));
        h.mem[objs[1].block() * 4] = link;
        assert_eq!(h.pop_list(2), Some(objs[1].block()));
        assert_eq!(h.lists[1], link);
        assert_eq!(h.pop_list(2), None);
        assert_eq!(h.lists[1], 0);
        h.verify().unwrap();
    }
}

#[test]
fn verify_after_every_chunk_and_stray_marks_below_the_sweep() {
    let mut h = heap(128 * 1024);
    let mut keep = Vec::new();
    for i in 0..3000 {
        let r = node(&mut h, 1, i % 9);
        if i % 7 == 0 {
            if let Some(&p) = keep.last() {
                h.set_word(r, 0, Ref::to_word(p));
            }
            keep.push(r);
        }
    }
    let roots: Vec<u32> = keep.iter().map(|r| r.to_word()).collect();
    gc(&mut h, &roots, true);
    let mut chunks = 0;
    while h.sweep_pending() {
        h.sweep_chunk();
        chunks += 1;
        h.verify().unwrap();
        // Interleave allocations, frees and growth with the chunks.
        let r = node(&mut h, 1, chunks % 5);
        h.set_word(r, 0, roots[chunks % roots.len()]);
        if chunks % 3 == 0 {
            assert!(h.free(r));
        }
        h.verify().unwrap();
    }
    assert!(chunks > 5);
    for r in &keep {
        assert!(h.is_object(*r));
    }
    // A MARK left below the sweep is a stray.
    let b = keep[0].block();
    h.atb_set(b, crate::heap::MARK);
    assert_eq!(h.verify(), Err(VerifyError::StrayMark(b as u32)));
}

#[test]
fn collection_finishes_a_pending_sweep_first() {
    let mut h = heap(32 * 1024);
    for _ in 0..500 {
        node(&mut h, 0, 3);
    }
    let a = node(&mut h, 0, 3);
    lazy_after(&mut h, &[a]);
    h.sweep_chunk();
    // An eager collection now: the rest of the old sweep, then its own.
    let s = h.collect([a.to_word()]);
    assert!(!h.sweep_pending());
    assert_eq!((s.freed_objects, s.live_objects), (0, 1));
    assert_eq!(h.used(), 16);
    h.verify().unwrap();
}

#[test]
fn limit_sweeps_before_failing() {
    // `used` counts unswept garbage, so an allocation over the limit
    // sweeps first.
    let mut h = heap(16 * 1024);
    let cap = h.capacity();
    let mut n = 0;
    while node(&mut h, 0, 3).block() != 0 && h.used() + 16 <= cap {
        n += 1;
    }
    assert!(n > 900);
    lazy_after(&mut h, &[]);
    assert!(h.used() + 16 > h.capacity());
    let r = node(&mut h, 0, 3);
    assert!(h.is_object(r));
    h.verify().unwrap();
}

#[test]
fn threshold_asks_for_a_collection() {
    let mut h = heap(64 * 1024);
    h.set_threshold(1024);
    // The first allocation after a collection never trips it.
    let big = h.alloc(Header::new(K_RAW, 0, 0), 4000).unwrap();
    let mut got = None;
    for i in 0..100 {
        if let Err(e) = h.alloc(Header::new(K_RAW, 0, 0), 12) {
            got = Some((i, e));
            break;
        }
    }
    assert_eq!(got.map(|g| g.1), Some(AllocError::Threshold));
    h.collect([big.to_word()]);
    assert_eq!(h.stats().allocated_since_gc, 0);
    // Net counting: allocating and freeing does not trip it.
    for _ in 0..1000 {
        let r = node(&mut h, 0, 3);
        assert!(h.free(r));
    }
    assert!(node(&mut h, 0, 3).block() != 0);
    // A lazy collection: the threshold counts from its marking, while
    // the sweep frees garbage.
    let mut c = h.begin_collection();
    c.mark(big.to_word());
    c.finish_lazy();
    for _ in 0..64 {
        h.alloc(Header::new(K_RAW, 0, 0), 12).unwrap();
    }
    assert_eq!(
        h.alloc(Header::new(K_RAW, 0, 0), 12),
        Err(AllocError::Threshold)
    );
    h.set_threshold(NO_THRESHOLD);
    assert!(h.alloc(Header::new(K_RAW, 0, 0), 12).is_ok());
    h.verify().unwrap();
}

#[test]
fn lock_fails_allocation_except_the_allowed_kind() {
    let mut h = heap(4096);
    let a = node(&mut h, 0, 3);
    h.lock(Some(K_RAW));
    assert!(h.is_locked());
    assert_eq!(
        h.alloc(Header::new(K_NODE, 0, 0), 4),
        Err(AllocError::Locked)
    );
    assert_eq!(h.grow(a, 100), Err(AllocError::Locked));
    let f = h.alloc(Header::new(K_RAW, 0, 0), 4).unwrap();
    assert!(h.free(f), "freeing works while locked");
    h.lock(None);
    assert_eq!(
        h.alloc(Header::new(K_RAW, 0, 0), 4),
        Err(AllocError::Locked)
    );
    h.unlock();
    assert!(h.alloc(Header::new(K_NODE, 0, 0), 4).is_ok());
    h.verify().unwrap();
}

#[test]
fn free_list_reuse_is_lifo_for_frames() {
    // The interpreter frees frames on return: a call loop reuses one
    // frame's blocks through the list without a search.
    let mut h = heap(64 * 1024);
    let _base = node(&mut h, 0, 20);
    let f = node(&mut h, 0, 10);
    h.set_alloc_clock(None);
    for _ in 0..100 {
        assert!(h.free(f));
        assert_eq!(node(&mut h, 0, 10), f);
    }
    assert_eq!(h.stats().alloc_search_words_max, 0, "all from the list");
}

// ---- benchmark-ish -----------------------------------------------------------

/// Allocation-heavy workload on an MCU-sized heap; prints the counters the
/// budgets track (run with `--nocapture` to see them).
#[test]
fn bench_counts() {
    let mut h = Heap::new(400 * 1024);
    h.set_limit(64 * 1024);
    let mut rng = Rng(2024);
    let mut window: Vec<u32> = vec![0; 32];
    let mut total_freed = 0usize;
    let mut max_overflows = 0u32;
    for i in 0..100_000 {
        let scan = 1 + rng.below(3) as u16;
        let bytes = (scan as usize + rng.below(8)) * 4;
        let r = match h.alloc(Header::new(1, 0, scan), bytes) {
            Ok(r) => r,
            Err(_) => {
                let s = h.collect(window.iter().copied());
                total_freed += s.freed_bytes;
                max_overflows = max_overflows.max(s.mark_overflows);
                h.alloc(Header::new(1, 0, scan), bytes)
                    .expect("window fits after collection")
            }
        };
        // Link to a window entry that links nowhere, so chains stay short.
        let t = window[rng.below(window.len())];
        if is_heap_ref(t) && !is_heap_ref(h.word(ref_of(t), 0)) {
            h.set_word(r, 0, t);
        }
        window[i % 32] = r.to_word();
    }
    let st = h.stats();
    println!(
        "gc bench: allocs={} collections={} peak={} used={} freed_total={} max_overflows={}",
        st.allocs, st.collections, st.peak, st.used, total_freed, max_overflows
    );
    assert_eq!(st.allocs, 100_000);
    assert!(st.collections > 10);
    assert!(st.peak <= 64 * 1024);
    h.verify().unwrap();
}

#[test]
fn fit_hint_keeps_first_fit_and_skips_small_holes() {
    // node(_, _, 3) is one block, node(_, _, 7) two blocks.
    let mut h = heap(4096);
    let small = node(&mut h, 0, 3);
    let pad = node(&mut h, 0, 3);
    let mut keep = Vec::new();
    for _ in 0..50 {
        keep.push(node(&mut h, 0, 7));
    }
    // A one-block hole at the lowest free position: two-block requests
    // skip it (using the fit hint) and still land in the lowest fitting
    // hole.
    assert!(h.free(small));
    let x = node(&mut h, 0, 7);
    let y = node(&mut h, 0, 7);
    assert_eq!(y.offset(), x.offset() + 32);
    // Freeing a two-block object below them makes it the first fit again.
    assert!(h.free(keep[3]));
    let z = node(&mut h, 0, 7);
    assert_eq!(z, keep[3], "a release lowers the fit hint");
    // A one-block request still fills the one-block hole first.
    let w = node(&mut h, 0, 3);
    assert_eq!(w, small);
    // Freeing next to a free run: the merged run is found from either side.
    assert!(h.free(pad));
    assert!(h.free(w));
    let v = node(&mut h, 0, 7);
    assert_eq!(v, small, "two adjacent one-block holes merge into a fit");
    h.verify().unwrap();
}

#[test]
#[ignore]
fn bench_lazy_vs_eager_sweep() {
    use std::time::{Duration, Instant};
    for lazy in [false, true, false, true] {
        let mut h = heap(320 * 1024);
        let mut keep = Vec::new();
        let mut i = 0;
        while let Ok(r) = h.alloc(Header::new(K_RAW, 0, 0), (i % 5) * 16 + 4) {
            if i % 7 == 0 {
                keep.push(r.to_word());
            }
            i += 1;
        }
        let mut total = Duration::ZERO;
        let mut n = 0;
        for _ in 0..200 {
            let t = Instant::now();
            let mut c = h.begin_collection();
            c.mark_all(keep.iter().copied());
            if lazy {
                c.finish_lazy();
                while h.sweep_pending() {
                    h.sweep_chunk();
                    n += 1;
                }
            } else {
                c.finish();
            }
            total += t.elapsed();
            // Refill with garbage of mixed sizes.
            let mut j = 0;
            while h.alloc(Header::new(K_RAW, 0, 0), (j % 5) * 16 + 4).is_ok() {
                j += 1;
            }
        }
        println!("lazy={lazy}: {:?} per collection ({n} chunks)", total / 200);
    }
}

// ---- the immortal boot prefix (ADR 0015 D7) ----------------------------------

const K_FRAME: u8 = 3;

/// A sealed heap: `n` boot objects (scan 1, linked in a list from the
/// first), garbage between them that the seal's collection frees (holes
/// below `boot_top`), and a frame `f` that stays live (never sealed). The
/// list's head is returned with the boot objects.
fn sealed_heap(n: usize) -> (Heap, Vec<Ref>, Ref) {
    let mut h = heap(64 * 1024);
    h.set_frame_kind(K_FRAME);
    let mut boot = Vec::new();
    let mut prev = 0u32;
    for i in 0..n {
        let r = node(&mut h, 1, 2);
        h.set_word(r, 0, prev);
        h.set_word(r, 1, ((i as u32) << 1) | 1);
        prev = r.to_word();
        boot.push(r);
        // Garbage: a hole after every boot object.
        node(&mut h, 0, 3 + i % 4);
    }
    let f = h.alloc(Header::new(K_FRAME, 0, 1), 8).unwrap();
    let last = *boot.last().unwrap();
    let used = h.used();
    // The VM's path: a marking from the roots, sealed instead of swept.
    let mut c = h.begin_collection();
    c.mark(last.to_word());
    c.mark(f.to_word());
    let st = c.seal().unwrap();
    assert_eq!(
        h.used(),
        used,
        "the seal sweeps nothing: the holes are garbage"
    );
    assert_eq!(h.stats().collections, 0, "and is not counted");
    assert_eq!(st.objects, n, "every live object but the frame");
    assert_eq!(st.dirty, 0);
    assert!(st.boot_top > 0 && st.bitmap_bytes >= 8);
    h.verify().unwrap();
    (h, boot, f)
}

#[test]
fn seal_makes_boot_objects_immortal_and_untraced() {
    let (mut h, boot, f) = sealed_heap(50);
    for &r in &boot {
        assert!(h.is_sealed(r) && !h.is_dirty(r));
    }
    assert!(!h.is_sealed(f), "frames are never sealed");
    // No roots at all: the boot set survives, the frame and the garbage
    // left by boot do not.
    let s = h.collect([]);
    assert_eq!(s.freed_objects, 1 + 50);
    assert!(boot.iter().all(|&r| h.is_object(r) && h.is_sealed(r)));
    assert!(!h.is_object(f));
    h.verify().unwrap();
    // Lazily too, chunk by chunk: immortal objects keep their MARK.
    let x = node(&mut h, 0, 1);
    lazy_after(&mut h, &[]);
    sweep_out(&mut h);
    assert!(!h.is_object(x));
    assert!(boot.iter().all(|&r| h.is_sealed(r)));
    // The mark never enters the prefix: a reference into it ends there.
    let y = node(&mut h, 1, 1);
    h.set_word(y, 0, boot[49].to_word());
    let s = h.collect([y.to_word()]);
    assert_eq!((s.live_objects, s.freed_objects), (51, 0));
}

#[test]
fn a_frame_referenced_from_the_boot_set_starts_dirty() {
    let mut h = heap(8 * 1024);
    h.set_frame_kind(K_FRAME);
    let a = node(&mut h, 1, 1);
    let f = h.alloc(Header::new(K_FRAME, 0, 1), 8).unwrap();
    h.set_word(a, 0, f.to_word());
    h.collect([a.to_word()]);
    let st = h.seal_boot().unwrap();
    assert_eq!((st.objects, st.dirty), (1, 1));
    assert!(h.is_dirty(a) && !h.is_sealed(f));
    h.verify().unwrap();
    // The frame lives as long as the boot object refers to it.
    h.collect([]);
    assert!(h.is_object(f) && h.is_dirty(a));
    h.set_word(a, 0, 1);
    h.collect([]);
    assert!(!h.is_object(f));
    assert!(
        !h.is_dirty(a),
        "a dirty object without newer references is cleared"
    );
    h.verify().unwrap();
}

#[test]
fn a_store_into_a_sealed_object_keeps_the_newer_object_alive() {
    let (mut h, boot, _) = sealed_heap(20);
    let a = boot[3];
    let n = node(&mut h, 1, 1);
    let m = node(&mut h, 0, 0);
    h.set_word(n, 0, m.to_word());
    // Storing a sealed reference or a non-reference changes nothing.
    h.set_word(a, 0, boot[2].to_word());
    h.set_word(a, 1, 7);
    assert!(!h.is_dirty(a));
    h.set_word(a, 0, n.to_word() | 4); // with the U flag
    assert!(h.is_dirty(a));
    h.verify().unwrap();
    for _ in 0..3 {
        h.collect([]);
        assert!(h.is_object(n) && h.is_object(m));
        h.verify().unwrap();
    }
    // try_set_word checks too.
    assert!(h.try_set_word(a, 0, boot[2].to_word()));
    h.collect([]);
    assert!(!h.is_object(n) && !h.is_dirty(a));
    let n2 = node(&mut h, 0, 0);
    assert!(h.try_set_word(boot[7], 0, n2.to_word()));
    assert!(h.is_dirty(boot[7]));
    h.collect([]);
    assert!(h.is_object(n2));
    h.verify().unwrap();
}

/// A store that bypasses the check is what `verify` (and the stress
/// runs' check after every collection) must catch, even when the newer
/// object is also reachable another way.
#[test]
fn verify_catches_a_store_that_missed_the_check() {
    let (mut h, boot, _) = sealed_heap(10);
    h.collect([]);
    let n = node(&mut h, 0, 0);
    let i = boot[4].word_index() + 1;
    h.mem[i] = n.to_word(); // a raw store: no store check
    assert_eq!(
        h.verify(),
        Err(VerifyError::MissedStore {
            object: boot[4],
            index: 0,
            word: n.to_word()
        })
    );
    assert!(h.verify_seal().is_err());
    // Reachable from a root as well: still reported.
    h.collect([n.to_word()]);
    assert!(h.verify_seal().is_err());
    h.mem[i] = boot[3].to_word();
    h.verify().unwrap();
    // A dirty bit off the immortal set (a hole), an immortal bit on a
    // block that is not a marked head.
    let b = (1..h.boot_top()).find(|&b| h.atb_get(b) == FREE).unwrap();
    h.seal[((b >> 5) << 1) + 1] |= 1 << (b & 31);
    assert_eq!(h.verify_seal(), Err(VerifyError::StrayDirty(b as u32)));
    h.seal[((b >> 5) << 1) + 1] &= !(1 << (b & 31));
    h.seal[(b >> 5) << 1] |= 1 << (b & 31);
    assert_eq!(h.verify_seal(), Err(VerifyError::BadImmortal(b as u32)));
}

/// An overflow whose range spans the prefix does not re-trace it: here a
/// sealed object refers to a newer one through a raw (unchecked) store, so
/// re-tracing it would keep that object alive.
#[test]
fn an_overflow_below_boot_top_does_not_retrace_the_prefix() {
    let n = 3000;
    let mut h = heap(n * 2 * 16 * 3 + 64 * 1024);
    // Boot: a big hole, one sealed object, another big hole, a sealed tail.
    let hole1 = node(&mut h, 0, n * 2);
    let a = node(&mut h, 1, 1);
    let hole2 = node(&mut h, 0, n * 4 * 3);
    let tail = node(&mut h, 0, 0);
    h.collect([a.to_word(), tail.to_word()]);
    assert!(!h.is_object(hole1) && !h.is_object(hole2));
    h.seal_boot().unwrap();
    // A deep chain that fills the holes on both sides of `a`.
    let list = deep_list(&mut h, n);
    assert!(list.block() < h.boot_top());
    let x = node(&mut h, 0, 0);
    h.mem[a.word_index() + 1] = x.to_word();
    assert!(list.block() > a.block() && h.objects().next().unwrap().r.block() < a.block());
    let s = h.collect([list.to_word()]);
    assert!(s.mark_overflows > 0, "expected the overflow path");
    assert_eq!(s.live_objects, 2 * n + 2, "the chain and the boot set");
    assert!(!h.is_object(x), "the sealed object was re-traced");
    assert!(h.is_sealed(a));
}

/// A lazy-sweep chunk that starts inside a table word (after running on
/// to the end of a freed object, R2) at a sealed object sweeps that word
/// field by field: the sealed object keeps its MARK there too.
#[test]
fn a_chunk_starting_at_a_sealed_object_keeps_it() {
    let mut h = heap(64 * 1024);
    let f1 = node(&mut h, 0, 199 * 4 - 1); // blocks 1..200
    let hole = node(&mut h, 0, 60 * 4 - 1); // 200..260
    let a = node(&mut h, 1, 1); // 260
    assert_eq!((f1.block(), hole.block(), a.block()), (1, 200, 260));
    h.collect([f1.to_word(), a.to_word()]);
    h.seal_boot().unwrap();
    let g = node(&mut h, 0, 60 * 4 - 1);
    assert_eq!(g.block(), 200, "the hole, across the first chunk's end");
    lazy_after(&mut h, &[]);
    assert_eq!(
        h.sweep_chunk(),
        260,
        "the first chunk runs on to the end of g"
    );
    h.verify().unwrap();
    sweep_out(&mut h);
    assert!(h.is_sealed(a) && h.is_object(a) && !h.is_object(g));
}

#[test]
fn an_abort_keeps_the_seal() {
    let (mut h, boot, _) = sealed_heap(30);
    let n = node(&mut h, 0, 0);
    h.set_word(boot[5], 0, n.to_word());
    {
        let mut c = h.begin_collection();
        c.mark(boot[29].to_word());
        // dropped: aborted
    }
    h.verify().unwrap();
    assert!(boot.iter().all(|&r| h.is_sealed(r)));
    assert!(h.is_dirty(boot[5]));
    let c = h.begin_collection();
    c.abort();
    h.verify().unwrap();
    let mut c = h.begin_collection();
    c.mark(1);
    core::mem::forget(c); // leaked: the next collection starts clean
    h.collect([]);
    assert!(boot.iter().all(|&r| h.is_sealed(r) && h.is_object(r)));
    assert!(h.is_object(n));
    h.verify().unwrap();
}

#[test]
fn a_relocated_or_freed_sealed_object_loses_its_bits() {
    let mut h = heap(8 * 1024);
    let a = node(&mut h, 1, 3);
    let wall = node(&mut h, 0, 0); // after `a`: growth must relocate
    let b = node(&mut h, 1, 3);
    h.collect([a.to_word(), wall.to_word(), b.to_word()]);
    h.seal_boot().unwrap();
    let newer = node(&mut h, 0, 0);
    h.set_word(a, 0, newer.to_word());
    assert!(h.is_sealed(a) && h.is_dirty(a));
    let a2 = h.grow(a, 64).unwrap();
    assert_ne!(a2, a);
    assert!(!h.is_sealed(a2), "a new object is never immortal");
    assert!(!h.is_sealed(a) && !h.is_dirty(a));
    // The old blocks are ordinary free space: what reuses them is swept.
    let c = node(&mut h, 0, 2);
    assert_eq!(c, a, "first fit reuses the old blocks");
    assert!(!h.is_sealed(c));
    h.verify().unwrap();
    h.collect([a2.to_word()]);
    assert!(!h.is_object(c) && h.is_object(newer) && h.is_object(a2));
    // Freed outright, too.
    assert!(h.free(b));
    assert!(!h.is_sealed(b));
    h.verify().unwrap();
    // Shrinking keeps the seal; growing in place too.
    h.collect([]);
    assert!(h.is_sealed(wall));
}

/// A `grow` to the same number of blocks frees nothing, and must not
/// clear the seal of the object right after it (an empty release starts
/// at that object's head).
#[test]
fn a_grow_that_frees_nothing_keeps_the_next_objects_seal() {
    let mut h = heap(8 * 1024);
    let a = node(&mut h, 1, 3); // 1 block
    let b = node(&mut h, 1, 1);
    h.collect([a.to_word(), b.to_word()]);
    h.seal_boot().unwrap();
    assert_eq!(b.block(), a.block() + 1);
    assert_eq!(h.grow(a, 8).unwrap(), a);
    assert!(h.is_sealed(b));
    h.verify().unwrap();
}

#[test]
fn sealing_again_replaces_the_seal() {
    let (mut h, boot, _) = sealed_heap(10);
    let n = node(&mut h, 0, 0);
    h.set_word(boot[1], 0, n.to_word());
    h.collect([]);
    let st = h.seal_boot().unwrap();
    assert_eq!(
        (st.objects, st.dirty),
        (11, 0),
        "the newer object is sealed now"
    );
    assert!(h.is_sealed(n) && !h.is_dirty(boot[1]));
    h.verify().unwrap();
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "set_reg on an object that is not a frame")]
fn set_reg_debug_asserts_a_frame() {
    let mut h = heap(1024);
    h.set_frame_kind(K_FRAME);
    let f = h.alloc(Header::new(K_FRAME, 0, 1), 8).unwrap();
    h.set_reg(f, 0, 1);
    let r = node(&mut h, 1, 1);
    h.set_reg(r, 0, 1);
}

/// The randomized workload of `stress_run`, sealed after a third of the
/// steps: every later collection must keep exactly what is reachable from
/// the roots and the sealed objects (minus those freed or relocated),
/// with `verify` (and so the exact remembered-set check) after every step.
#[test]
fn randomized_stress_after_a_seal() {
    for (seed, lazy) in [
        (3u32, false),
        (0xBEEF, true),
        (777, true),
        (4242, false),
        (91, true),
        (12, false),
    ] {
        sealed_stress_run(seed, 2400, 24 * 1024, lazy);
    }
}

fn sealed_stress_run(seed: u32, steps: usize, cap: usize, lazy: bool) {
    let mut rng = Rng(seed);
    let mut h = heap(cap);
    h.set_frame_kind(K_FRAME);
    h.set_root_capacity(64);
    let mut roots: Vec<u32> = Vec::new();
    let mut sealed: BTreeSet<u32> = BTreeSet::new();
    let mut tag = 0u32;
    let mut dirtied = 0;
    let alloc_obj = |h: &mut Heap, rng: &mut Rng, tag: &mut u32| -> Option<Ref> {
        let scan = rng.below(6) as u16;
        let kind = if rng.below(5) == 0 { K_FRAME } else { K_NODE };
        let span = if rng.below(10) == 0 { 40 } else { 4 };
        let words = scan as usize + 1 + rng.below(span);
        let r = h.alloc(Header::new(kind, 0, scan), words * 4).ok()?;
        *tag += 1;
        let last = h.payload_words(r) - 1;
        h.set_word(r, last, (*tag << 1) | 1);
        Some(r)
    };
    let check = |h: &Heap, roots: &[u32], sealed: &BTreeSet<u32>| {
        h.verify().unwrap();
        let mut start: Vec<u32> = roots.to_vec();
        start.extend(sealed.iter().copied());
        let expect = reachable(h, &start);
        let got: BTreeSet<u32> = h.objects().map(|o| o.r.to_word()).collect();
        if got != expect {
            for &w in got.symmetric_difference(&expect) {
                let r = ref_of(w);
                let holders: Vec<(u32, bool, bool)> = h
                    .objects()
                    .filter(|o| traced_refs(h, o.r).contains(&w))
                    .map(|o| (o.r.to_word(), h.is_sealed(o.r), h.is_dirty(o.r)))
                    .collect();
                println!(
                    "diff {w}: kind {} sealed {} in_sealed {} holders {holders:?}",
                    h.header(r).kind(),
                    h.is_sealed(r),
                    sealed.contains(&w)
                );
            }
        }
        assert_eq!(got, expect, "live set == reachable from roots and the seal");
        for &w in sealed {
            assert!(h.is_sealed(ref_of(w)));
        }
    };
    for step in 0..steps {
        if step == steps / 3 {
            // Half the seeds seal a marking (the VM's path, garbage left
            // for the next collection), half a collected heap.
            let st = if !seed.is_multiple_of(2) {
                let mut c = h.begin_collection();
                c.mark_all(roots.iter().copied());
                c.seal().unwrap()
            } else {
                h.collect(roots.iter().copied());
                h.seal_boot().unwrap()
            };
            sealed = h
                .objects()
                .filter(|o| h.is_sealed(o.r))
                .map(|o| o.r.to_word())
                .collect();
            assert_eq!(st.objects, sealed.len());
            assert!(h.objects().all(|o| h.is_sealed(o.r)
                || o.header.kind() == K_FRAME
                || !seed.is_multiple_of(2)));
            if seed.is_multiple_of(2) {
                check(&h, &roots, &sealed);
            }
            // Drop some roots: their sealed objects stay.
            roots.retain(|_| rng.below(2) == 0);
        }
        // Objects a store may target: rooted ones and sealed ones.
        let mut targets: Vec<u32> = roots.clone();
        targets.extend(sealed.iter().copied());
        match rng.below(100) {
            0..=44 => {
                let Some(r) = alloc_obj(&mut h, &mut rng, &mut tag) else {
                    gc(&mut h, &roots, lazy);
                    check(&h, &roots, &sealed);
                    continue;
                };
                let p = if targets.is_empty() {
                    None
                } else {
                    Some(ref_of(targets[rng.below(targets.len())]))
                };
                match p {
                    Some(p) if h.header(p).scan() > 0 && rng.below(3) != 0 => {
                        let scan = h.header(p).scan() as usize;
                        let was = h.is_dirty(p);
                        if h.header(p).kind() == K_FRAME {
                            h.set_reg(p, rng.below(scan), r.to_word());
                        } else {
                            h.set_word(p, rng.below(scan), r.to_word());
                        }
                        if h.is_sealed(p) {
                            assert!(h.is_dirty(p));
                            dirtied += usize::from(!was);
                        }
                    }
                    _ => roots.push(r.to_word()),
                }
            }
            45..=59 => {
                // A link between objects that are kept alive anyway.
                if targets.is_empty() {
                    continue;
                }
                let p = ref_of(targets[rng.below(targets.len())]);
                let scan = h.header(p).scan() as usize;
                let mut start = roots.clone();
                start.extend(sealed.iter().copied());
                let reach: Vec<u32> = reachable(&h, &start).into_iter().collect();
                if scan > 0 && !reach.is_empty() {
                    let t = reach[rng.below(reach.len())];
                    h.set_word(p, rng.below(scan), t);
                }
            }
            60..=74 => {
                if !roots.is_empty() {
                    roots.swap_remove(rng.below(roots.len()));
                }
            }
            75..=79 if lazy => {
                h.sweep_chunk();
            }
            80..=86 => {
                // Grow (maybe relocate) or free an object with one reference.
                if targets.is_empty() {
                    continue;
                }
                let w = targets[rng.below(targets.len())];
                let r = ref_of(w);
                let mut start = roots.clone();
                start.extend(sealed.iter().copied());
                let refs = count_refs(&h, &roots, r) + usize::from(sealed.contains(&w));
                if refs != 1 {
                    continue;
                }
                let in_roots = roots.iter().position(|&x| ref_of(x) == r);
                if rng.below(3) == 0 {
                    assert!(h.free(r));
                    assert!(!h.is_sealed(r));
                    sealed.remove(&w);
                    if let Some(i) = in_roots {
                        roots.swap_remove(i);
                    }
                    continue;
                }
                let old_tag = h.word(r, h.payload_words(r) - 1);
                let new_bytes = (h.payload_words(r) + rng.below(20)) * 4;
                if let Ok(nr) = h.grow(r, new_bytes) {
                    let last = h.payload_words(nr) - 1;
                    h.set_word(nr, last, old_tag);
                    if nr != r {
                        assert!(!h.is_sealed(r) && !h.is_sealed(nr));
                        if sealed.remove(&w) {
                            // The relocated copy is an ordinary object now:
                            // keep it as a root, as its owner would.
                            roots.push(nr.to_word());
                        } else if let Some(i) = in_roots {
                            roots[i] = nr.to_word();
                        }
                    }
                }
            }
            _ => {
                gc(&mut h, &roots, lazy);
                check(&h, &roots, &sealed);
            }
        }
        h.verify().unwrap();
    }
    gc(&mut h, &roots, false);
    check(&h, &roots, &sealed);
    assert!(dirtied > 0, "seed {seed}: no store into a sealed object");
}
