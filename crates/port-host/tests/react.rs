//! react/whenever and Supplies wired to the HAL's event queue
//! (`docs/adr/0009-supplies-react-and-hal-events.md`), through the VM's
//! port-facing API on hal-fake: the README example's pin timeline,
//! interval on HAL timers and on the scheduler's own timers (a HAL without
//! timers), waiting for pin events without a deadline, ring overflow,
//! releasing HAL resources when a react ends, GC, and the `microraku`
//! binary's `--events` / `--trace-pins` / `--event-queue` options.

use std::process::Command;

use compiler::{CompileOptions, Env, UnitKind};
use hal::{Clock, Edges, Events, Wake};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal, Script};
use vm_core::{Status, Vm, VmConfig};

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

struct World {
    vm: Vm,
    hal: FakeHal,
    env: Env,
}

fn world(config: FakeConfig, stress: bool) -> World {
    let mut vm = Vm::new(VmConfig {
        heap_bytes: 256 * 1024,
        gc_stress: false,
        root_capacity: 4096,
        builtin_names: Some(builtins::NAMES),
    });
    builtins::install(&mut vm);
    let mut env = Env::new();
    for n in vm.global_names() {
        env.add(n);
    }
    let mut hal = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Capture,
        ..config
    });
    for s in prelude::SOURCES {
        let opts = CompileOptions {
            source_name: s.name.into(),
            kind: UnitKind::Library,
            ..Default::default()
        };
        let img = compiler::compile_str(s.text, &env, &opts, None)
            .ok()
            .expect("prelude compiles");
        env.add_exports(&img);
        let idx = vm.load_image(leak(img)).ok().expect("prelude loads");
        vm.start_main(idx).unwrap();
        loop {
            match vm.run(&mut hal, 100_000) {
                Status::Yielded => continue,
                Status::Done(_) => break,
                _ => panic!("prelude failed"),
            }
        }
    }
    vm.heap.set_stress(stress);
    World { vm, hal, env }
}

fn default_world() -> World {
    world(
        FakeConfig {
            trace: false,
            ..FakeConfig::default()
        },
        false,
    )
}

impl World {
    fn script(&mut self, s: &str) {
        let script = Script::parse(s).expect("script parses");
        self.hal.load_script(script).expect("script loads");
    }

    fn start(&mut self, src: &str) {
        let opts = CompileOptions {
            source_name: "test".into(),
            kind: UnitKind::Program,
            ..Default::default()
        };
        let img = compiler::compile_str(src, &self.env, &opts, None)
            .ok()
            .expect("compiles");
        self.env.add_exports(&img);
        let idx = self.vm.load_image(leak(img)).ok().expect("loads");
        self.vm.start_main(idx).unwrap();
    }

    /// Runs like a port. Returns the output, and the deadlines the VM
    /// waited with.
    fn run_port(&mut self) -> (String, Vec<Option<u64>>) {
        let mut waits = Vec::new();
        loop {
            match self.vm.run(&mut self.hal, 10_000) {
                Status::Yielded => continue,
                Status::Done(_) => break,
                Status::NeedsEvent => {
                    let d = self.vm.next_deadline();
                    waits.push(d);
                    if let Wake::Exhausted = self.hal.wait_for_event(d) {
                        panic!("deadlock");
                    }
                }
                Status::Error(e) => panic!("uncaught: {}", self.vm.builtin_message(e)),
            }
        }
        (
            String::from_utf8(self.hal.take_console_output()).unwrap(),
            waits,
        )
    }

    /// The pin write log as `(µs, level)` for one pin.
    fn timeline(&self, pin: u16) -> Vec<(u64, bool)> {
        self.hal.pin_history(pin)
    }
}

const README: &str = "use Board;
my $led    = Pin.new(25, :out);
my $button = Pin.new(15, :in, :pull-up);
react {
    whenever Supply.interval(0.5) { $led.toggle }
    whenever $button.falling       { say \"pressed at {now}\" }
    whenever Promise.in(3.2)       { done }
}
say 'dropped ', $button.dropped;
";

fn blink_timeline(n: u64) -> Vec<(u64, bool)> {
    (0..n).map(|i| (i * 500_000, i % 2 == 0)).collect()
}

#[test]
fn readme_example_runs_on_the_virtual_clock() {
    let mut w = default_world();
    w.script("at 1.2s pin 15 falling\nat 1.3s pin 15 rising\nat 2.6s pin 15 falling\n");
    w.start(README);
    let (out, waits) = w.run_port();
    assert_eq!(
        out,
        "pressed at Instant:1.2\npressed at Instant:2.6\ndropped 0\n"
    );
    assert_eq!(w.timeline(25), blink_timeline(7));
    assert_eq!(w.hal.now_us(), 3_200_000);
    // Only the Promise.in timer is the VM's; the interval is a HAL timer.
    assert!(waits.iter().all(|d| *d == Some(3_200_000)));
    // The react released its HAL resources.
    assert_eq!(w.hal.pin_edges(15), Edges::NONE);
    assert_eq!(w.hal.timer_deadline(0), None);
    assert!(!w.vm.has_subscriptions());
    assert!(w.vm.is_idle());
}

#[test]
fn interval_without_hal_timers_uses_the_scheduler() {
    let mut w = world(
        FakeConfig {
            timers: 0,
            trace: false,
            ..FakeConfig::default()
        },
        false,
    );
    w.script("at 1.2s pin 15 falling\n");
    w.start(README);
    let (out, waits) = w.run_port();
    assert_eq!(out, "pressed at Instant:1.2\ndropped 0\n");
    // The same absolute schedule.
    assert_eq!(w.timeline(25), blink_timeline(7));
    assert!(waits.contains(&Some(1_500_000)));
}

#[test]
fn a_react_on_pins_alone_waits_without_a_deadline() {
    let mut w = default_world();
    w.script("at 5s pin 15 falling\n");
    w.start(
        "use Board; my $b = Pin.new(15, :in, :pull-up);
         react { whenever $b.falling -> $t { say \"edge at {$t.Num}\"; done } }",
    );
    let (out, waits) = w.run_port();
    assert_eq!(out, "edge at 5\n");
    assert_eq!(waits, vec![None]);
}

#[test]
fn a_react_nothing_can_wake_is_a_deadlock() {
    let mut w = default_world();
    w.start("use Board; my $b = Pin.new(15, :in); react { whenever $b.rising { } }");
    let st = loop {
        match w.vm.run(&mut w.hal, 10_000) {
            Status::Yielded => continue,
            st => break st,
        }
    };
    assert!(matches!(st, Status::NeedsEvent));
    assert_eq!(w.vm.next_deadline(), None);
    assert!(matches!(w.hal.wait_for_event(None), Wake::Exhausted));
    // A reset drops the subscription; its HAL side is released on the
    // next scheduler poll.
    w.vm.reset();
    assert_eq!(w.hal.pin_edges(15), Edges::RISING);
    w.start("say 'again'");
    assert_eq!(w.run_port().0, "again\n");
    assert_eq!(w.hal.pin_edges(15), Edges::NONE);
}

#[test]
fn overflow_drops_new_events_and_counts_them() {
    let mut w = world(
        FakeConfig {
            queue_capacity: 4,
            trace: false,
            ..FakeConfig::default()
        },
        false,
    );
    let burst: String = (0..10).map(|_| "at 1s pin 15 falling\n").collect();
    w.script(&burst);
    w.start(
        "use Board; my $b = Pin.new(15, :in, :pull-up); my $n = 0;
         react { whenever $b.falling { $n++ }; whenever Promise.in(2) { done } }
         say \"$n {$b.dropped}\"",
    );
    assert_eq!(w.run_port().0, "4 6\n");
}

#[test]
fn ticks_wait_in_the_ring_while_a_consumer_catches_up() {
    // 20 edges at once fit the ring (32) but not a subscription's buffer
    // (8): the drain stops while the consumer is ready, so none is lost.
    let mut w = default_world();
    let burst: String = (0..20).map(|_| "at 1s pin 15 falling\n").collect();
    w.script(&burst);
    w.start(
        "use Board; my $b = Pin.new(15, :in, :pull-up); my $n = 0;
         react { whenever $b.falling { $n++ }; whenever Promise.in(2) { done } }
         say \"$n {$b.dropped}\"",
    );
    assert_eq!(w.run_port().0, "20 0\n");
}

#[test]
fn closed_taps_free_their_subscriptions() {
    let mut w = default_world();
    w.start(
        "for ^30 { Supply.interval(0.01).head(2).wait }
         use Board; my $b = Pin.new(15, :in);
         for ^30 { my $t = $b.edges.tap(-> $ { }); $t.close }
         say 'ok'",
    );
    assert_eq!(w.run_port().0, "ok\n");
    assert!(!w.vm.has_subscriptions());
    assert_eq!(w.hal.pin_edges(15), Edges::NONE);
    w.vm.collect_garbage();
    let base = w.vm.stats().used_bytes;
    w.start("for ^200 { Supply.interval(0.01).head(2).wait }; say 'ok'");
    assert_eq!(w.run_port().0, "ok\n");
    w.vm.collect_garbage();
    let after = w.vm.stats().used_bytes;
    assert!(after < base + 4096, "leak: {base} -> {after}");
}

#[test]
fn react_survives_gc_stress() {
    let mut w = world(
        FakeConfig {
            trace: false,
            ..FakeConfig::default()
        },
        true,
    );
    w.script("at 1.2s pin 15 falling\nat 2.6s pin 15 falling\n");
    w.start(README);
    let (out, _) = w.run_port();
    assert_eq!(
        out,
        "pressed at Instant:1.2\npressed at Instant:2.6\ndropped 0\n"
    );
    assert_eq!(w.timeline(25), blink_timeline(7));
}

/// Net heap bytes per event in the runtime's own event path (ADR 0015
/// D3): bytes claimed minus bytes released eagerly over 1,000 events after
/// 100 of warm-up, so the pump's and the body's frames (freed on return)
/// do not count, and garbage does. The body only counts.
fn net_bytes_per_event(tap: &str, script: impl Fn(u64) -> String) -> f64 {
    const WARM: u64 = 100;
    const EVENTS: u64 = 1_000;
    let mut w = default_world();
    let lines: String = (1..=WARM + EVENTS + 1).map(&script).collect();
    w.script(&lines);
    w.start(&format!(
        "use Board; my $b = Pin.new(15, :in); my $n = 0;
         react {{ whenever {tap} {{ $n++; done if $n == {} }} }}
         say $n",
        WARM + EVENTS + 1
    ));
    let net = |w: &World| {
        let s = w.vm.heap.stats();
        s.bytes_claimed as i64 - s.bytes_released_eager as i64
    };
    // At each wait every event so far has been handled; event k (from 1)
    // arrives at k ms.
    let (mut at_warm, mut at_end) = (None, None);
    loop {
        match w.vm.run(&mut w.hal, 10_000) {
            Status::Yielded => continue,
            Status::Done(_) => break,
            Status::NeedsEvent => {
                let t = w.hal.now_us();
                if t == WARM * 1000 {
                    at_warm = Some(net(&w));
                }
                if t == (WARM + EVENTS) * 1000 {
                    at_end = Some(net(&w));
                }
                let d = w.vm.next_deadline();
                if let Wake::Exhausted = w.hal.wait_for_event(d) {
                    panic!("deadlock");
                }
            }
            Status::Error(e) => panic!("uncaught: {}", w.vm.builtin_message(e)),
        }
    }
    assert_eq!(
        String::from_utf8(w.hal.take_console_output()).unwrap(),
        format!("{}\n", WARM + EVENTS + 1)
    );
    let (a, b) = (at_warm.expect("warm-up wait"), at_end.expect("end wait"));
    (b - a) as f64 / EVENTS as f64
}

#[test]
fn the_event_path_allocates_at_most_its_event() {
    let rising = net_bytes_per_event("$b.rising", |k| format!("at {k}ms pin 15 rising\n"));
    let edges = net_bytes_per_event("$b.edges", |k| {
        let e = if k % 2 == 1 { "rising" } else { "falling" };
        format!("at {k}ms pin 15 {e}\n")
    });
    let ticks = net_bytes_per_event("Supply.interval(0.001, 0.001)", |_| String::new());
    println!("net bytes per event: rising {rising}, edges {edges}, interval {ticks}");
    assert!(rising <= 16.0, "rising: {rising} B per event");
    assert!(edges <= 48.0, "edges: {edges} B per event");
    assert!(ticks <= 0.0, "interval: {ticks} B per tick");
}

#[test]
fn an_exception_in_a_tap_on_a_timer_is_uncaught() {
    let mut w = default_world();
    w.start("Supply.interval(0.1).tap({ die 'boom' }); sleep 1; say 'never'");
    let st = loop {
        match w.vm.run(&mut w.hal, 10_000) {
            Status::Yielded => continue,
            Status::NeedsEvent => {
                let d = w.vm.next_deadline();
                w.hal.wait_for_event(d);
            }
            st => break st,
        }
    };
    let Status::Error(e) = st else {
        panic!("expected an uncaught exception")
    };
    assert_eq!(w.vm.builtin_message(e), "boom");
    assert_eq!(w.hal.take_console_output(), b"");
    assert!(w.vm.is_idle());
}

// ---- the binary -------------------------------------------------------------------------

fn microraku(args: &[&str]) -> std::process::Output {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    Command::new(env!("CARGO_BIN_EXE_microraku"))
        .current_dir(root)
        .env_remove("MICRORAKU_GC_STRESS")
        .env_remove("MICRORAKU_PRELUDE_DIR")
        .args(args)
        .output()
        .expect("run microraku")
}

#[test]
fn button_example_is_deterministic() {
    let args = [
        "--trace-pins",
        "--events",
        "examples/button.events",
        "examples/button.raku",
    ];
    let o = microraku(&args);
    assert!(o.status.success());
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "pressed at Instant:1.2\npressed at Instant:2.4\npresses lost to a full event queue: 0\n"
    );
    let expected: String = blink_timeline(7)
        .iter()
        .map(|(t, h)| format!("{t} pin.set pin=25 level={}\n", *h as u8))
        .collect();
    assert_eq!(String::from_utf8_lossy(&o.stderr), expected);
    // Same again.
    let again = microraku(&args);
    assert_eq!(again.stdout, o.stdout);
    assert_eq!(again.stderr, o.stderr);
}

#[test]
fn blink_example_toggles_ten_times() {
    let o = microraku(&["--trace-pins", "examples/blink.raku"]);
    assert!(o.status.success());
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "blinked 5 times; the LED is off\n"
    );
    assert_eq!(String::from_utf8_lossy(&o.stderr).lines().count(), 10);
}

#[test]
fn event_queue_option_sets_the_ring_size() {
    let dir = std::env::temp_dir().join(format!("microraku-react-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ev = dir.join("burst.events");
    let burst: String = (0..10).map(|_| "at 1s pin 15 falling\n").collect();
    std::fs::write(&ev, burst).unwrap();
    let prog = "use Board; my $b = Pin.new(15, :in); my $n = 0;
        react { whenever $b.falling { $n++ }; whenever Promise.in(2) { done } }
        say \"$n {$b.dropped}\"";
    let ev = ev.to_str().unwrap();
    let o = microraku(&["--event-queue", "3", "--events", ev, "-e", prog]);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "3 7\n");
    let o = microraku(&["--events", ev, "-e", prog]);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "10 0\n");
    let o = microraku(&["--event-queue", "0", "-e", "say 1"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn hal_trace_option_writes_the_trace() {
    let dir = std::env::temp_dir().join(format!("microraku-react-t-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let t = dir.join("trace.txt");
    let o = microraku(&["--hal-trace", t.to_str().unwrap(), "examples/blink.raku"]);
    assert!(o.status.success());
    let trace = std::fs::read_to_string(&t).unwrap();
    assert!(trace.contains("0 timer.start id=0 delay_us=0 period_us=500000\n"));
    assert!(trace.contains("4500000 pin.set pin=25 level=0\n"));
    assert!(trace.contains("4500000 timer.cancel id=0 was_running=1\n"));
}
