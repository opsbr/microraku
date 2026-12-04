//! The port's logic on the host (ADR 0017 D9): the `Port` the wasm
//! module's exports drive, with the JS imports stubbed (`js`): boot, the
//! REPL, Run and Install with exit statuses, sleeping without blocking in
//! real time and in virtual time, Stop (Ctrl-C), the panel's duty from a
//! toggle loop, panel buttons, the flash mirror across a power cycle, and
//! `:reset`.
//!
//! The board needs the prelude blob the host builds:
//! `MICRORAKU_PRELUDE_BLOB=FILE` (`microraku --compile-prelude --blob -o
//! FILE`; the justfile's `unit` recipe does this).

use std::time::{Duration, Instant};

use microraku_wasm::flash::{MemFlash, FLASH_SIZE, LOG_HEADER, SECTOR};
use microraku_wasm::js;
use microraku_wasm::panel::{self, PINS, RECORD};
use microraku_wasm::platform::ClockMode;
use microraku_wasm::port::{Port, Settings, StepState, GC_HEAP};
use port_common::proto::outcome;

fn prelude() -> Vec<u8> {
    let path = std::env::var("MICRORAKU_PRELUDE_BLOB").expect(
        "MICRORAKU_PRELUDE_BLOB=FILE: the prelude blob (`microraku --compile-prelude --blob -o FILE`)",
    );
    std::fs::read(&path).expect("read the prelude blob")
}

fn leak(n: usize) -> &'static mut [u8] {
    Box::leak(vec![0u8; n].into_boxed_slice())
}

fn boot_with(flash: MemFlash, autorun: bool) -> Port {
    Port::boot(leak(GC_HEAP), flash, autorun, Settings::default())
}

/// A fresh board; the banner and the first prompt are read.
fn boot() -> Port {
    let mut p = boot_with(MemFlash::erased(leak(FLASH_SIZE), &prelude()), true);
    let banner = out();
    assert!(
        banner.contains("microraku 0.1.0 on playground"),
        "{banner:?}"
    );
    assert!(banner.ends_with("> "), "{banner:?}");
    p.set_clock(ClockMode::Real);
    p
}

/// What the board wrote to the page since the last call (`\r\n` as `\n`).
fn out() -> String {
    String::from_utf8_lossy(&js::take_written(1)).replace("\r\n", "\n")
}

/// Steps (sleeping in real time as the Worker would) until `done(text)`.
fn run_until(p: &mut Port, text: &mut String, done: impl Fn(&str) -> bool) -> StepState {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let s = p.step(8_000);
        text.push_str(&out());
        if done(text) {
            return s;
        }
        assert!(Instant::now() < end, "timed out; the board said {text:?}");
        if s == StepState::Idle {
            let w = p.wake_in_us();
            if w > 0.0 {
                std::thread::sleep(Duration::from_micros(w.min(20_000.0) as u64));
            } else if w < 0.0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn line(p: &mut Port, l: &str) -> String {
    p.input(l.as_bytes());
    p.input(b"\r");
    let mut t = String::new();
    run_until(p, &mut t, |s| s.ends_with("\n> "));
    t
}

#[test]
fn the_repl_answers_and_keeps_its_lexicals() {
    let mut p = boot();
    assert!(line(&mut p, "my $x = 41").contains("41"));
    assert!(line(&mut p, "say $x + 1").contains("42\n"));
    assert!(!p.busy());
    assert_eq!(p.outcome(), -1, "REPL lines are not programs");
    assert!(line(&mut p, "use Board; say Board::name()").contains("playground\n"));
}

#[test]
fn run_reports_the_exit_status_and_starts_a_fresh_session() {
    let mut p = boot();
    line(&mut p, "my $kept = 1");
    assert_eq!(p.run("t.raku", "say 'hi'; exit 3"), 0);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.ends_with("> "));
    assert!(t.contains("hi\n"), "{t:?}");
    assert!(t.contains("[program ended: exit status 3]"), "{t:?}");
    assert_eq!(p.outcome(), 3 << 8 | i32::from(outcome::EXIT));
    assert_eq!(p.outcome(), -1, "taken");
    // A fresh session: the REPL's lexicals are gone.
    assert!(line(&mut p, "$kept").contains("not declared"));
    // A compile error: status 1, the host's report.
    assert_eq!(p.run("bad.raku", "say (1"), 1);
    // What `run` printed reaches the page with the next step.
    p.step(8_000);
    let t = out();
    assert!(
        t.contains("===SORRY!=== Error while compiling bad.raku"),
        "{t:?}"
    );
    assert_eq!(p.outcome(), 1 << 8 | i32::from(outcome::DIED));
}

#[test]
fn sleep_does_not_block_in_real_time() {
    let mut p = boot();
    js::set_now_us(Some(1e9));
    assert_eq!(p.run("s.raku", "say 'a'; sleep 0.5; say 'b'"), 0);
    let mut t = String::new();
    assert_eq!(
        run_until(&mut p, &mut t, |s| s.contains("a\n")),
        StepState::Idle
    );
    let w = p.wake_in_us();
    assert!((499_000.0..=500_000.0).contains(&w), "wakes in {w} µs");
    // Nothing happens before the time.
    js::set_now_us(Some(1e9 + 400_000.0));
    assert_eq!(p.step(8_000), StepState::Idle);
    assert!(!out().contains('b'));
    js::set_now_us(Some(1e9 + 500_000.0));
    run_until(&mut p, &mut t, |s| s.contains("b\n") && s.ends_with("> "));
    assert!(p.outcome() == i32::from(outcome::OK));
    // Only input wakes an idle board.
    assert_eq!(p.step(8_000), StepState::Idle);
    assert_eq!(p.wake_in_us(), -1.0);
    js::set_now_us(None);
}

#[test]
fn a_starved_worker_catches_up_at_most_a_second() {
    let mut p = boot();
    js::set_now_us(Some(5e9));
    assert_eq!(
        p.run("s.raku", "my $t = now; sleep 0.1; say now - $t > 0.05"),
        0
    );
    // The first step compiles, starts and parks the program in its sleep.
    assert_eq!(p.step(8_000), StepState::Idle);
    let mut t = out();
    let before = p.hal_now_us();
    // An hour passes in the page (a sleeping laptop).
    js::set_now_us(Some(5e9 + 3.6e9));
    run_until(&mut p, &mut t, |s| s.contains("True\n"));
    assert!(
        p.hal_now_us() - before <= 1_000_000 + 10,
        "{}",
        p.hal_now_us() - before
    );
    assert!(p.skipped_us() >= 3_599_000_000 - 10);
    js::set_now_us(None);
}

#[test]
fn virtual_time_jumps_and_reports_deadlocks() {
    let mut p = boot();
    p.set_clock(ClockMode::Virtual);
    let start = Instant::now();
    assert_eq!(p.run("v.raku", "sleep 100; say 'woke'"), 0);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.contains("woke\n"));
    assert!(start.elapsed() < Duration::from_secs(5));
    // A wait nothing can end is a deadlock, as on the host.
    assert_eq!(p.run("d.raku", "await Promise.new"), 0);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.contains("deadlock"));
    run_until(&mut p, &mut t, |s| s.ends_with("> "));
    assert_eq!(p.outcome(), 1 << 8 | i32::from(outcome::DEADLOCK));
}

#[test]
fn ctrl_c_stops_a_busy_loop() {
    let mut p = boot();
    assert_eq!(p.run("l.raku", "loop { }"), 0);
    assert_eq!(p.step(5_000), StepState::More);
    assert!(p.busy());
    assert_eq!(p.run("again.raku", "say 1"), 2, "busy");
    p.input(&[3]);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.ends_with("> "));
    assert!(t.contains("Interrupted\n"), "{t:?}");
    assert!(!p.busy());
    assert_eq!(p.outcome(), 130 << 8 | i32::from(outcome::INTERRUPTED));
}

#[test]
fn a_toggle_loop_shows_about_half_duty() {
    let mut p = boot();
    let mut snap = [0u8; PINS * RECORD];
    assert_eq!(
        p.run(
            "t.raku",
            "use Board; my $p = Pin.new(25, :out); loop { $p.high; $p.low }"
        ),
        0
    );
    p.step(5_000);
    p.pins(&mut snap); // a new frame from here
    let end = Instant::now() + Duration::from_millis(100);
    while Instant::now() < end {
        p.step(8_000);
        out();
    }
    assert_eq!(p.pins(&mut snap), PINS);
    let d = panel::duty_of(&snap, 25);
    assert!((4_000..=6_000).contains(&d), "duty {d}");
    assert_eq!(snap[25 * RECORD], 2, "an output");
    p.input(&[3]);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.ends_with("> "));
}

#[test]
fn a_panel_button_wakes_a_react() {
    let mut p = boot();
    let src = "use Board; my $b = Pin.new(15, :in, :pull-up); \
               react { whenever $b.falling { say 'pressed'; done } }";
    assert_eq!(p.run("b.raku", src), 0);
    let mut t = String::new();
    assert_eq!(run_until(&mut p, &mut t, |_| true), StepState::Idle);
    let mut snap = [0u8; PINS * RECORD];
    p.pins(&mut snap);
    assert_eq!(
        &snap[15 * RECORD..15 * RECORD + 3],
        &[1, 1, 1],
        "input, pull-up, high"
    );
    assert_eq!(p.wake_in_us(), -1.0, "only input wakes it");
    assert_eq!(p.pin_input(15, false), 0);
    run_until(&mut p, &mut t, |s| s.contains("pressed\n"));
    assert_eq!(p.pin_input(99, false), 1, "no such pin");
}

#[test]
fn an_installed_program_survives_a_power_cycle_through_the_mirror() {
    let mut p = boot();
    let mut mirror = MemFlash::erased(leak(FLASH_SIZE), &prelude())
        .contents()
        .to_vec();
    assert_eq!(p.install("hello.raku", "say 'hello from flash'"), 0);
    p.step(8_000);
    let t = out();
    assert!(t.contains("installed hello.raku ("), "{t:?}");
    let mut buf = vec![0u8; 4 * (LOG_HEADER + SECTOR)];
    loop {
        let n = p.flash_log(&mut buf);
        if n == 0 {
            break;
        }
        let mut i = 0;
        while i < n {
            let off = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(buf[i + 4..i + 8].try_into().unwrap()) as usize;
            mirror[off..off + len].copy_from_slice(&buf[i + 8..i + 8 + len]);
            i += LOG_HEADER + len;
        }
    }
    drop(p);
    // A power cycle (safe boot: no autorun), then `:run`.
    let mem = leak(FLASH_SIZE);
    mem.copy_from_slice(&mirror);
    let mut p = boot_with(MemFlash::new(mem), false);
    let t = out();
    assert!(!t.contains("hello from flash"), "{t:?}");
    p.set_clock(ClockMode::Real);
    assert!(line(&mut p, ":run").contains("hello from flash\n"));
    // With autorun, it runs at power-up.
    let mem = leak(FLASH_SIZE);
    mem.copy_from_slice(&mirror);
    let mut p = boot_with(MemFlash::new(mem), true);
    let mut t = out();
    run_until(&mut p, &mut t, |s| s.contains("hello from flash\n"));
}

#[test]
fn reset_rebuilds_the_board() {
    let mut p = boot();
    line(&mut p, "my $x = 5");
    p.input(b":reset\r");
    let mut t = String::new();
    let end = Instant::now() + Duration::from_secs(10);
    let s = loop {
        let s = p.step(8_000);
        t.push_str(&out());
        if s == StepState::Reset || Instant::now() > end {
            break s;
        }
    };
    assert_eq!(s, StepState::Reset);
    t.push_str(&out());
    run_until(&mut p, &mut t, |s| s.contains("on playground"));
    assert!(line(&mut p, "$x").contains("not declared"));
}

#[test]
fn event_scripts_apply_to_the_next_program() {
    let mut p = boot();
    assert!(p.load_events("at 5s pin 99 falling").is_err());
    assert!(p.load_events("at 5 pin 15 falling").is_err());
    p.load_events("at 200ms pin 15 falling").unwrap();
    p.set_clock(ClockMode::Virtual);
    let src = "use Board; my $b = Pin.new(15, :in, :pull-up); \
               react { whenever $b.falling -> $at { say \"pressed at $at\"; done } }";
    assert_eq!(p.run("e.raku", src), 0);
    let mut t = String::new();
    run_until(&mut p, &mut t, |s| s.contains("pressed at Instant:0.2\n"));
}

#[test]
fn name_and_source_split_at_the_first_nul() {
    use microraku_wasm::name_and_source;
    assert_eq!(
        name_and_source(b"a.raku\0say 1"),
        ("a.raku".to_string(), "say 1".to_string())
    );
    assert_eq!(
        name_and_source(b"say 1"),
        (
            microraku_wasm::DEFAULT_NAME.to_string(),
            "say 1".to_string()
        )
    );
}
