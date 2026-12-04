//! Tests of the incremental SATB marking prototype (ADR 0015 D8, the
//! `incremental` feature).

extern crate std;

use std::collections::BTreeSet;
use std::vec::Vec;

use crate::*;

const K_NODE: u8 = 1;
const K_FRAME: u8 = 9;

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

fn traced(h: &Heap, r: Ref) -> usize {
    let scan = h.header(r).scan() as usize;
    if scan == SCAN_ALL as usize {
        h.payload_words(r)
    } else {
        scan.min(h.payload_words(r))
    }
}

fn reachable(h: &Heap, roots: &[u32]) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<u32> = roots
        .iter()
        .filter(|&&w| is_heap_ref(w))
        .map(|&w| ref_of(w).to_word())
        .collect();
    while let Some(w) = todo.pop() {
        if seen.insert(w) {
            let r = ref_of(w);
            for i in 0..traced(h, r) {
                let x = h.word(r, i);
                if is_heap_ref(x) {
                    todo.push(ref_of(x).to_word());
                }
            }
        }
    }
    seen
}

fn refs_to(h: &Heap, roots: &[u32], t: u32) -> usize {
    let mut n = roots.iter().filter(|&&w| ref_of(w).to_word() == t).count();
    for o in h.objects() {
        for i in 0..traced(h, o.r) {
            let x = h.word(o.r, i);
            if is_heap_ref(x) && ref_of(x).to_word() == t {
                n += 1;
            }
        }
    }
    n
}

/// Every object reachable from `roots` is live and keeps its tag.
fn check_reachable_live(h: &Heap, roots: &[u32]) {
    h.verify().unwrap();
    for w in reachable(h, roots) {
        let r = ref_of(w);
        assert!(h.is_object(r), "reachable object freed");
        let tag = h.word(r, h.payload_words(r) - 1);
        assert_eq!(tag & 1, 1, "tag word intact");
    }
}

/// An object (frame or node) with `scan` traced words and a tag in its
/// last word.
fn obj(h: &mut Heap, rng: &mut Rng, tag: &mut u32, frame: bool) -> Result<Ref, AllocError> {
    let scan = 1 + rng.below(5) as u16;
    let big = rng.below(12) == 0;
    let words = scan as usize + 1 + rng.below(if big { 50 } else { 4 });
    let kind = if frame { K_FRAME } else { K_NODE };
    let r = h.alloc(Header::new(kind, 0, scan), words * 4)?;
    *tag += 1;
    let last = h.payload_words(r) - 1;
    if frame {
        h.set_reg(r, last, (*tag << 1) | 1);
    } else {
        h.set_word(r, last, (*tag << 1) | 1);
    }
    Ok(r)
}

fn store(h: &mut Heap, p: Ref, i: usize, w: u32) {
    if h.kind(p) == K_FRAME {
        h.set_reg(p, i, w);
    } else {
        h.set_word(p, i, w);
    }
}

/// One step of marking driven by the test; at the end of marking the
/// gate's check (everything reachable is marked), then the end.
fn step(h: &mut Heap, roots: &[u32], budget: usize, cycles: &mut usize) {
    if h.inc_step(budget) {
        h.inc_verify_marking(roots).unwrap();
        h.inc_finish();
        *cycles += 1;
        h.verify().unwrap();
    }
}

fn start(h: &mut Heap, roots: &[u32]) {
    h.inc_start();
    for &w in roots {
        h.inc_shade_root(w);
    }
}

/// A random mutator interleaved with increments of random size: stores
/// (barriered), loads into roots followed by overwrites (the SATB case),
/// eager frees, relocating and shrinking grows, scan shrinks, root-stack
/// churn, frames written through `set_reg`; allocation's own pacing
/// (`AllocError::Incremental`) and stop-the-world fallbacks when memory
/// runs out. After every step `verify`, and at every end of marking the
/// end-of-mark check; after every completed cycle and at the end, every
/// reachable object is live.
fn run(seed: u32, steps: usize, cap: usize, seal_at: Option<usize>) {
    let mut rng = Rng(seed);
    let mut h = Heap::new(cap);
    h.set_frame_kind(K_FRAME);
    h.set_root_capacity(64);
    h.reserve_emergency(16).unwrap();
    h.set_incremental(true);
    let mut roots: Vec<u32> = Vec::new();
    let mut tag = 0u32;
    let mut cycles = 0;
    let mut fallbacks_seen = 0;
    for n in 0..steps {
        if seal_at == Some(n) && !h.inc_active() {
            h.collect(roots.iter().copied());
            h.seal_boot().unwrap();
        }
        match rng.below(100) {
            0..=39 => {
                let frame = rng.below(3) == 0;
                let r = match obj(&mut h, &mut rng, &mut tag, frame) {
                    Ok(r) => r,
                    Err(AllocError::Incremental) => {
                        if h.inc_active() {
                            let b = h.inc_assist_budget();
                            step(&mut h, &roots, b, &mut cycles);
                        } else {
                            start(&mut h, &roots);
                        }
                        continue;
                    }
                    Err(_) => {
                        // Out of memory: the collection finishes any marking
                        // stop-the-world.
                        h.collect(roots.iter().copied());
                        check_reachable_live(&h, &roots);
                        continue;
                    }
                };
                if rng.below(3) == 0 || roots.is_empty() {
                    roots.push(r.to_word());
                } else {
                    let p = ref_of(roots[rng.below(roots.len())]);
                    let i = rng.below(traced(&h, p));
                    store(&mut h, p, i, r.to_word());
                }
            }
            40..=54 => {
                // A link between reachable objects (cycles too), or a
                // non-reference over a reference.
                if roots.is_empty() {
                    continue;
                }
                let p = ref_of(roots[rng.below(roots.len())]);
                let i = rng.below(traced(&h, p));
                let reach: Vec<u32> = reachable(&h, &roots).into_iter().collect();
                let w = if rng.below(4) == 0 {
                    (rng.below(1000) as u32) << 1 | 1
                } else {
                    reach[rng.below(reach.len())]
                };
                store(&mut h, p, i, w);
            }
            55..=64 => {
                // Load a field into a root, then overwrite the field: the
                // object stays reachable only through the root (SATB).
                if roots.is_empty() {
                    continue;
                }
                let p = ref_of(roots[rng.below(roots.len())]);
                let i = rng.below(traced(&h, p));
                let w = h.word(p, i);
                if is_heap_ref(w) {
                    roots.push(w);
                }
                store(&mut h, p, i, 1);
            }
            65..=72 => {
                if !roots.is_empty() {
                    roots.swap_remove(rng.below(roots.len()));
                }
            }
            73..=76 => {
                // Free a singly referenced root eagerly (a frame's return).
                if roots.is_empty() {
                    continue;
                }
                let i = rng.below(roots.len());
                let r = ref_of(roots[i]);
                if refs_to(&h, &roots, r.to_word()) != 1 || h.emergency() == Some(r) {
                    continue;
                }
                roots.swap_remove(i);
                assert!(h.free(r));
            }
            77..=80 => {
                // Grow (relocating or in place) or shrink a singly
                // referenced root.
                if roots.is_empty() {
                    continue;
                }
                let i = rng.below(roots.len());
                let r = ref_of(roots[i]);
                if refs_to(&h, &roots, r.to_word()) != 1 || h.emergency() == Some(r) {
                    continue;
                }
                let old_tag = h.word(r, h.payload_words(r) - 1);
                let words = h.payload_words(r);
                let scan = traced(&h, r);
                let new_words = if rng.below(3) == 0 {
                    (scan + 1).max(words / 2)
                } else {
                    words + 1 + rng.below(20)
                };
                match h.grow(r, new_words * 4) {
                    Ok(nr) => {
                        let last = h.payload_words(nr) - 1;
                        store(&mut h, nr, last, old_tag);
                        roots[i] = nr.to_word();
                    }
                    Err(AllocError::Incremental) => {
                        if h.inc_active() {
                            let b = h.inc_assist_budget();
                            step(&mut h, &roots, b, &mut cycles);
                        } else {
                            start(&mut h, &roots);
                        }
                    }
                    Err(_) => {}
                }
            }
            81..=82 => {
                // Shrink an object's traced range: the words leaving it
                // were dropped (shaded while marking).
                if roots.is_empty() {
                    continue;
                }
                let p = ref_of(roots[rng.below(roots.len())]);
                let scan = h.header(p).scan();
                if scan > 1 && scan != SCAN_ALL {
                    // A list's pop: the dropped element goes to a register.
                    let w = h.word(p, scan as usize - 1);
                    if is_heap_ref(w) {
                        roots.push(w);
                    }
                    h.set_scan(p, scan - 1);
                }
            }
            83..=85 => {
                // Root-stack churn with a temporarily rooted object.
                let m = h.save();
                if let Ok(r) = obj(&mut h, &mut rng, &mut tag, false) {
                    h.push(r.to_word());
                    if h.inc_active() {
                        step(&mut h, &roots, 1 + rng.below(40), &mut cycles);
                    }
                    assert!(h.is_object(r));
                }
                h.restore(m);
            }
            86..=95 => {
                if h.inc_active() {
                    step(&mut h, &roots, 1 + rng.below(200), &mut cycles);
                } else if rng.below(4) == 0 {
                    start(&mut h, &roots);
                } else {
                    h.sweep_chunk();
                }
            }
            _ => {
                if rng.below(4) == 0 {
                    // A collection asked for while marking: finished
                    // stop-the-world, its marks kept.
                    let mut c = h.begin_collection();
                    c.mark_all(roots.iter().copied());
                    if rng.below(2) == 0 {
                        c.finish();
                    } else {
                        c.finish_lazy();
                    }
                    check_reachable_live(&h, &roots);
                }
            }
        }
        h.verify().unwrap();
        fallbacks_seen = h.inc_stats().fallbacks;
    }
    while h.inc_active() {
        step(&mut h, &roots, 100, &mut cycles);
    }
    h.finish_sweep();
    check_reachable_live(&h, &roots);
    // Floating garbage goes at the next full collection: the live set is
    // then exactly what the roots reach.
    h.collect(roots.iter().copied());
    // Sealed objects are immortal: what they refer to stays too.
    let mut from: Vec<u32> = roots.clone();
    from.extend(
        h.objects()
            .filter(|o| h.is_sealed(o.r))
            .map(|o| o.r.to_word()),
    );
    let mut expect = reachable(&h, &from);
    if let Some(e) = h.emergency() {
        expect.insert(e.to_word());
    }
    let got: BTreeSet<u32> = h
        .objects()
        .filter(|o| !h.is_sealed(o.r))
        .map(|o| o.r.to_word())
        .collect();
    let expect: BTreeSet<u32> = expect
        .into_iter()
        .filter(|&w| !h.is_sealed(ref_of(w)))
        .collect();
    assert_eq!(got, expect, "seed {seed}: live set == reachable set");
    assert!(cycles > 5, "seed {seed}: {cycles} incremental cycles");
    let _ = fallbacks_seen;
}

#[test]
fn randomized_incremental_marking_keeps_everything_reachable() {
    for seed in [1u32, 0xC0FFEE, 0xDEAD_BEEF, 12345, 99, 7] {
        run(seed, 4000, 24 * 1024, None);
    }
}

#[test]
fn randomized_incremental_marking_after_a_seal() {
    for seed in [3u32, 0xBEEF, 4242] {
        run(seed, 4000, 24 * 1024, Some(400));
    }
}

#[test]
fn a_store_while_marking_shades_the_old_value() {
    let mut h = Heap::new(4096);
    let a = h.alloc(Header::new(K_NODE, 0, 1), 4).unwrap();
    let b = h.alloc(Header::new(K_NODE, 0, 1), 4).unwrap();
    h.set_word(a, 0, b.to_word());
    h.inc_start();
    h.inc_shade_root(a.to_word());
    // The mutator takes `b` (a root the snapshot did not see) and deletes
    // the only heap reference before the marker reaches `a`.
    let held = b.to_word();
    h.set_word(a, 0, 1);
    while !h.inc_step(1) {}
    h.inc_verify_marking(&[a.to_word(), held]).unwrap();
    h.inc_finish();
    h.finish_sweep();
    assert!(h.is_object(b), "the barrier kept b");
    assert!(h.inc_stats().barrier_shades >= 1);
}

#[test]
fn a_frame_store_while_marking_shades_the_old_value() {
    let mut h = Heap::new(4096);
    h.set_frame_kind(K_FRAME);
    let f = h.alloc(Header::new(K_FRAME, 0, 2), 8).unwrap();
    let b = h.alloc(Header::new(K_NODE, 0, 0), 4).unwrap();
    h.set_reg(f, 0, b.to_word());
    h.inc_start();
    h.inc_shade_root(f.to_word());
    let held = b.to_word();
    h.set_reg(f, 0, 1);
    while !h.inc_step(1) {}
    h.inc_verify_marking(&[f.to_word(), held]).unwrap();
    h.inc_finish();
    h.finish_sweep();
    assert!(h.is_object(b));
}

#[test]
fn freeing_while_marking_shades_and_drops_the_entry() {
    let mut h = Heap::new(8192);
    let f = h.alloc(Header::new(K_NODE, 0, 3), 12).unwrap();
    let kids: Vec<Ref> = (0..3)
        .map(|_| h.alloc(Header::new(K_NODE, 0, 0), 4).unwrap())
        .collect();
    for (i, k) in kids.iter().enumerate() {
        h.set_word(f, i, k.to_word());
    }
    h.inc_start();
    h.inc_shade_root(f.to_word());
    // One word of `f` traced, then `f` is freed (a frame's return) with its
    // entry on the mark stack; the kids are held elsewhere.
    assert!(!h.inc_step(2));
    let held: Vec<u32> = kids.iter().map(|k| k.to_word()).collect();
    assert!(h.free(f));
    // Its entry on the mark stack is emptied, not left to trace the
    // blocks' next owner.
    assert!(h.mark_stack[..h.msp].iter().all(|e| e[0] >= e[1]));
    // Its blocks are reused by a new (black) object.
    let n = h.alloc(Header::new(K_NODE, 0, 3), 12).unwrap();
    assert_eq!(n, f);
    while !h.inc_step(4) {}
    h.inc_verify_marking(&held).unwrap();
    h.inc_finish();
    h.finish_sweep();
    for k in kids {
        assert!(h.is_object(k));
    }
}

#[test]
fn allocation_paces_the_marking() {
    // Live data, then garbage until marking starts by itself; the assists
    // finish it before memory runs out (no fallback).
    let mut h = Heap::new(64 * 1024);
    h.set_incremental(true);
    let keep = h.alloc(Header::new(K_NODE, 0, SCAN_ALL), 2000 * 4).unwrap();
    for i in 0..400 {
        let x = h.alloc(Header::new(K_NODE, 0, 1), 12).unwrap();
        h.set_word(keep, i, x.to_word());
    }
    let mut starts = 0;
    let mut assists = 0;
    for _ in 0..20_000 {
        match h.alloc(Header::new(K_NODE, 0, 1), 28) {
            Ok(_) => {}
            Err(AllocError::Incremental) if h.inc_active() => {
                assists += 1;
                let b = h.inc_assist_budget();
                if h.inc_step(b) {
                    h.inc_verify_marking(&[keep.to_word()]).unwrap();
                    h.inc_finish();
                }
            }
            Err(AllocError::Incremental) => {
                starts += 1;
                h.inc_start();
                h.inc_shade_root(keep.to_word());
            }
            Err(e) => panic!("{e:?}"),
        }
        h.verify().unwrap();
    }
    let s = h.inc_stats();
    assert!(starts > 3 && assists > starts, "{starts} {assists}");
    assert_eq!(s.fallbacks, 0);
    assert!(s.cycles >= 3);
    assert!(s.steps > s.cycles, "{s:?}");
}

#[test]
fn the_root_stack_is_part_of_the_snapshot() {
    let mut h = Heap::new(4096);
    let x = h.alloc(Header::new(K_NODE, 0, 1), 4).unwrap();
    let y = h.alloc(Header::new(K_NODE, 0, 0), 4).unwrap();
    h.set_word(x, 0, y.to_word());
    let m = h.save();
    h.push(x.to_word());
    h.inc_start();
    while !h.inc_step(1) {}
    h.inc_verify_marking(&[]).unwrap();
    h.inc_finish();
    h.finish_sweep();
    assert!(h.is_object(x) && h.is_object(y));
    h.restore(m);
}
