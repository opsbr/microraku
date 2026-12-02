//! Port smoke tests: does the firmware boot, and does the global allocator work?
//!
//! Each check is a plain `fn() -> bool` so a port can mix the shared checks
//! with its own (RAM-placed code, flash layout, ...) in one [`Case`] list and
//! hand it to [`run`]. The checks use only `alloc`, so they also run as host
//! unit tests against the system allocator.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::hint::black_box;

use crate::tap::{Sink, Tap};

/// One named smoke test.
#[derive(Clone, Copy)]
pub struct Case {
    /// TAP test name (`ok N - name`).
    pub name: &'static str,
    /// The check; returns true on success. It must not panic on failure.
    pub run: fn() -> bool,
}

impl Case {
    /// Creates a case.
    pub const fn new(name: &'static str, run: fn() -> bool) -> Self {
        Self { name, run }
    }
}

/// Runs `cases` in order and writes a complete TAP stream (plan first).
/// Returns true when every case passed.
pub fn run<S: Sink>(tap: &mut Tap<S>, cases: &[Case]) -> bool {
    // A port never has anywhere near u32::MAX cases; saturate rather than panic.
    let n = u32::try_from(cases.len()).unwrap_or(u32::MAX);
    tap.plan(n);
    for case in cases {
        tap.ok(case.name, (case.run)());
    }
    tap.finish()
}

/// Always passes: reaching it proves reset, `.data`/`.bss` init and the
/// console transport work.
pub fn boot() -> bool {
    true
}

/// Grows a `Vec` one push at a time (exercising `realloc`) and checks the
/// contents survive.
pub fn alloc_vec() -> bool {
    const N: u32 = 1000;
    let mut v: Vec<u32> = Vec::new();
    for i in 0..N {
        v.push(black_box(i));
    }
    let sum: u32 = v.iter().sum();
    v.len() == N as usize && sum == N * (N - 1) / 2
}

/// Allocates many small objects of mixed sizes, frees every other one, then
/// allocates again into the holes. Catches free-list corruption.
pub fn alloc_churn() -> bool {
    let mut boxes: Vec<Option<Box<[u8]>>> = Vec::with_capacity(64);
    for i in 0..64u8 {
        let len = 1 + usize::from(i % 7) * 9;
        boxes.push(Some(alloc::vec![i; len].into_boxed_slice()));
    }
    for slot in boxes.iter_mut().step_by(2) {
        *slot = None;
    }
    let mut text = String::new();
    for _ in 0..32 {
        text.push_str("microraku ");
    }
    boxes.iter().enumerate().all(|(i, slot)| match slot {
        None => i % 2 == 0,
        Some(b) => {
            // `i < 64`, so the cast cannot truncate.
            let tag = i as u8;
            b.len() == 1 + usize::from(tag % 7) * 9 && b.iter().all(|&x| x == tag)
        }
    }) && text.len() == 320
}

/// Allocates one block of `bytes`, writes a pattern over all of it and reads it
/// back. Ports call it with a size close to their heap capacity to prove the
/// whole heap region is real, writable RAM.
pub fn alloc_block(bytes: usize) -> bool {
    let mut block: Vec<u8> = Vec::new();
    if block.try_reserve_exact(bytes).is_err() {
        return false;
    }
    block.resize(bytes, 0);
    for (i, b) in block.iter_mut().enumerate() {
        // Truncation is the point: a repeating 0..=250 pattern.
        *b = (i % 251) as u8;
    }
    black_box(&mut block);
    block.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8)
}

/// Runs the small-allocation checks again and verifies that the allocator's
/// `used` byte count returns to where it started: nothing leaked and frees
/// really reach the allocator. Valid while other code holds allocations, as
/// long as nothing else allocates or frees during the call.
pub fn leak_free(used: fn() -> usize) -> bool {
    let before = used();
    let ok = alloc_vec() && alloc_churn();
    ok && used() == before
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tap::Tap;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::string::String;

    #[test]
    fn leak_free_compares_usage() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        assert!(leak_free(|| USED.load(Ordering::Relaxed)));
        // A counter that moves between the two reads looks like a leak.
        assert!(!leak_free(|| USED.fetch_add(1, Ordering::Relaxed)));
    }

    struct Buf(String);

    impl Sink for Buf {
        fn write_str(&mut self, s: &str) {
            self.0.push_str(s);
        }
    }

    #[test]
    fn shared_checks_pass_on_host() {
        assert!(boot());
        assert!(alloc_vec());
        assert!(alloc_churn());
        assert!(alloc_block(64 * 1024));
        assert!(alloc_block(0));
    }

    #[test]
    fn alloc_block_reports_failure_instead_of_aborting() {
        assert!(!alloc_block(usize::MAX));
    }

    #[test]
    fn run_emits_plan_and_results() {
        let cases = [
            Case::new("boot", boot),
            Case::new("fails", || false),
            Case::new("alloc", alloc_vec),
        ];
        let mut tap = Tap::new(Buf(String::new()));
        assert!(!run(&mut tap, &cases));
        assert_eq!(
            tap.into_sink().0,
            "1..3\nok 1 - boot\nnot ok 2 - fails\nok 3 - alloc\n"
        );
    }

    #[test]
    fn run_all_passing() {
        let cases = [Case::new("boot", boot)];
        let mut tap = Tap::new(Buf(String::new()));
        assert!(run(&mut tap, &cases));
    }
}
