//! Out of memory and out of stack while the board compiles are errors,
//! never crashes (ADR 0012): the standalone REPL of a simulated board
//! whose Rust heap is the board runtime's [`GuardedHeap`] around the
//! system allocator, limited to a board-sized budget.
//!
//! An allocation that fails outside a fallible path aborts this test
//! binary (`handle_alloc_error`), which is the failure this guards
//! against. Its own binary: the guard is the process's global allocator.

use std::alloc::System;
use std::time::{Duration, Instant};

use board_runtime::heap::{self, GuardedHeap};
use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use tether::FrontEnd;

#[global_allocator]
static ALLOC: GuardedHeap<System> = GuardedHeap::new(System);

fn read_until(h: &HostEnd, got: &mut String, needle: &str, within: Duration) -> bool {
    let end = Instant::now() + within;
    while Instant::now() < end {
        if got.contains(needle) {
            return true;
        }
        let mut buf = [0u8; 4096];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        got.push_str(&String::from_utf8_lossy(&buf[..n]).replace("\r\n", "\n"));
    }
    got.contains(needle)
}

/// Types `lines` as one input, a line at a time, and returns what the
/// board printed. An input that fails before its last line (an error
/// prints the primary prompt) stops there.
fn input(h: &HostEnd, lines: &[String]) -> String {
    let mut got = String::new();
    for (i, l) in lines.iter().enumerate() {
        h.write(l.as_bytes());
        h.write(b"\r");
        let mut part = String::new();
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end && !(part.ends_with("> ") || part.ends_with("* ")) {
            let mut buf = [0u8; 4096];
            let n = h.read_timeout(&mut buf, Duration::from_millis(20));
            part.push_str(&String::from_utf8_lossy(&buf[..n]).replace("\r\n", "\n"));
        }
        got.push_str(&part);
        assert!(
            part.ends_with("> ") || part.ends_with("* "),
            "no prompt after line {i}: {got:?}"
        );
        if part.ends_with("> ") {
            break;
        }
    }
    assert!(got.ends_with("> "), "the input did not end: {got:?}");
    got
}

/// `unit` repeated to about `bytes` of source, in a block over lines of at
/// most 250 bytes.
fn flood(open: &str, unit: &str, close: &str, bytes: usize) -> Vec<String> {
    let mut lines = vec![String::from(open)];
    let mut line = String::new();
    let mut total = open.len() + close.len();
    while total + unit.len() < bytes {
        if line.len() + unit.len() > 250 {
            lines.push(std::mem::take(&mut line));
        }
        line.push_str(unit);
        total += unit.len() + 1;
    }
    lines.push(line);
    lines.push(String::from(close));
    lines
}

/// One test: the guard counts the whole process's heap, so nothing may run
/// next to it.
#[test]
fn compiles_that_run_out_of_heap_or_stack_fail_cleanly() {
    heap_guard();
    stack_guard();
    sessions_give_back_their_heap();
}

fn heap_guard() {
    let front = FrontEnd::new().expect("front end");
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    // A small reserve: the guard, not the REPL's "session full" check,
    // must catch the compiles at the lowest budgets.
    let config = Config {
        max_input: 2048,
        repl_heap_reserve: 4 * 1024,
        ..Config::default()
    };
    let board = SimBoard::spawn(flash, SimTransport::Loop(b), config);
    let mut got = String::new();
    assert!(read_until(&h, &mut got, "> ", Duration::from_secs(20)), "{got}");
    // Warm up: the console's buffers and the history settle.
    for i in 0..10 {
        let out = input(&h, &[format!("my $w{i} = {i}")]);
        assert!(out.contains(&format!("{i}\n")), "{out}");
    }
    let generators: Vec<(&str, Vec<String>)> = vec![
        ("statements", flood("{", "1;", "}", 2000)),
        ("method calls", flood("{", "1.a;", "}", 2000)),
        ("list elements", flood("my @l = (", "1,", ");", 2000)),
        ("closures", flood("my @c = (", "->{},", ");", 2000)),
        ("arrays", flood("my @n = (", "[1],", ");", 2000)),
        ("interpolation", flood("my $s = \"", "{1}", "\";", 2000)),
        ("regex atoms", flood("my $r = /", "ab", "/;", 2000)),
        ("subs", flood("{", "sub s{1};", "}", 2000)),
        ("statement modifiers", flood("{", "1 if 1;", "}", 2000)),
    ];
    let baseline = heap::usage().used;
    let mut outcomes = Vec::new();
    // Free heap for the compile, from plenty down to very little.
    for free in [160 * 1024, 64 * 1024, 32 * 1024, 16 * 1024, 10 * 1024] {
        heap::init(heap::usage().used + free);
        for (name, lines) in &generators {
            let before = heap::usage().used;
            let out = input(&h, lines);
            let oom = out.contains("Out of memory while compiling");
            let what = if oom {
                "out of memory"
            } else if out.contains("has filled the board's RAM") {
                "session full"
            } else if let Some(i) = out.find("===SORRY!===") {
                out[i..].lines().nth(1).unwrap_or("error")
            } else {
                "compiled"
            };
            outcomes.push(format!("{name} with {} KiB: {what}", free / 1024));

            assert!(!out.contains("panic"), "{name}: {out}");
            if oom {
                assert!(out.contains("Split it, or run it with `microraku --board`"), "{out}");
                // Nothing of a failed compile is left on the heap. The
                // guard counts the whole process, the simulated link's
                // buffers too, so a repetition may raise a high-water mark
                // (the console's queues and history, a buffer that grew
                // while this process was slow to read: seen under load,
                // +363 B once): a leak grows the heap on every repetition,
                // a high-water mark once. So of three more failed
                // compiles, at most one may grow it.
                drop(out);
                let mut used = vec![settled_heap()];
                for _ in 0..3 {
                    let again = input(&h, lines);
                    assert!(again.contains("Out of memory while compiling"), "{name}: {again}");
                    drop(again);
                    used.push(settled_heap());
                }
                let grew = used.windows(2).filter(|w| w[1] > w[0] + 256).count();
                assert!(
                    grew <= 1,
                    "{name} with {free} free: the heap went from {before} to {used:?}"
                );
            }
            // The session goes on.
            heap::init(heap::usage().used + 160 * 1024);
            let out = input(&h, &[String::from("say \"alive\"")]);
            assert!(out.contains("alive\n"), "{name}: {out}");
            heap::init(heap::usage().used + free);
        }
    }
    heap::init(0);
    // Plenty of heap: every generator compiles (or is refused for what it
    // is: a regex), so the out-of-memory errors above were real.
    for (name, lines) in &generators {
        let out = input(&h, lines);
        assert!(!out.contains("Out of memory"), "{name}: {out}");
    }
    eprintln!("{}", outcomes.join("\n"));
    assert!(
        outcomes.iter().any(|o| o.ends_with("out of memory")),
        "nothing ran out of memory"
    );

    let _ = baseline;
    board.power_off();
}

/// `:new` cycles with REPL state (a `use`, a declared class) leave the
/// Rust heap as it was: each such session leaked ~33 bytes on a Pico 2
/// until `Session::close` dropped the REPL's state. (The simulated HAL
/// records a trace of every call by default, which grows; it is off
/// here.)
fn sessions_give_back_their_heap() {
    let front = FrontEnd::new().expect("front end");
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    let mut hal = hal_fake::FakeHal::new();
    hal.set_tracing(false);
    let board = SimBoard::spawn_with(
        flash,
        SimTransport::Loop(b),
        Config::default(),
        port_common::layout::SIM,
        hal,
    );
    let mut got = String::new();
    assert!(read_until(&h, &mut got, "> ", Duration::from_secs(20)), "{got}");
    let cycle = || {
        input(&h, &[String::from(":new")]);
        let out = input(&h, &[String::from("use Test; class C { has $.a }; C.new(a => 1).a")]);
        assert!(out.contains("\n1\n"), "{out}");
    };
    // Warm up (high-water marks of the console and the allocator).
    for _ in 0..3 {
        cycle();
    }
    input(&h, &[String::from(":new")]);
    let before = settled_heap();
    for _ in 0..20 {
        cycle();
    }
    input(&h, &[String::from(":new")]);
    let after = settled_heap();
    assert!(
        after <= before + 128,
        "20 sessions took {} bytes of Rust heap and kept them",
        after.saturating_sub(before)
    );
    board.power_off();
}

fn stack_guard() {
    let front = FrontEnd::new().expect("front end");
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    // No nesting limit to speak of: only the stack guard stops the parser
    // (the simulated board's stack is 8 MiB; an unoptimised parser takes a
    // few KiB per level).
    let config = Config {
        max_depth: 1_000_000,
        max_input: 1 << 20,
        ..Config::default()
    };
    let board = SimBoard::spawn(flash, SimTransport::Loop(b), config);
    let mut got = String::new();
    assert!(read_until(&h, &mut got, "> ", Duration::from_secs(20)), "{got}");
    // One long physical line would be refused (256 bytes): open the
    // brackets over many lines.
    let mut out = String::new();
    let mut lines = 0;
    for _ in 0..400 {
        h.write("(".repeat(250).as_bytes());
        h.write(b"\r");
        lines += 1;
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end && !(out.ends_with("> ") || out.ends_with("* ")) {
            let mut buf = [0u8; 4096];
            let n = h.read_timeout(&mut buf, Duration::from_millis(20));
            out.push_str(&String::from_utf8_lossy(&buf[..n]).replace("\r\n", "\n"));
        }
        if out.contains("Nesting too deep for the board's stack") {
            break;
        }
        out.clear();
    }
    eprintln!("stack guard after {lines} lines of 250 brackets");

    assert!(
        out.contains("Nesting too deep for the board's stack"),
        "{}",
        &out[out.len().saturating_sub(400)..]
    );
    // Ctrl-C ends whatever input is left.
    h.write(b"\x03");
    let mut prompt = String::new();
    assert!(read_until(&h, &mut prompt, "^C\n> ", Duration::from_secs(20)), "{prompt}");
    let out = input(&h, &[String::from("say \"alive\"")]);


    assert!(out.contains("alive\n"), "{out}");
    board.power_off();
}

/// The guard's count once the simulated board's thread has gone quiet: the
/// board prints its prompt before it has dropped everything of the input
/// (the console's buffers, the compile's last allocations), so a reading
/// taken right after the prompt can catch a few hundred bytes in flight on
/// a loaded machine. Polls until two readings 20 ms apart agree (at most
/// 2 s, then the last reading).
fn settled_heap() -> usize {
    let end = Instant::now() + Duration::from_secs(2);
    let mut last = heap::usage().used;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let now = heap::usage().used;
        if now == last || Instant::now() >= end {
            return now;
        }
        last = now;
    }
}
