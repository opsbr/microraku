//! The coroutine mechanism and scheduler through the VM's port-facing API
//! (`docs/adr/0008-coroutines-and-scheduler.md`): `Status::NeedsEvent` with
//! `Vm::next_deadline`, the port's wait loop on hal-fake's virtual clock,
//! budgets across coroutine switches, GC reachability of suspended
//! coroutines, and tasks that outlive the code that started them.

use compiler::{CompileOptions, Env, UnitKind};
use hal::{Clock, Events, Wake};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal};
use vm_core::{Status, Vm, VmConfig};

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

struct World {
    vm: Vm,
    hal: FakeHal,
    env: Env,
}

fn world(stress: bool) -> World {
    world_with(256 * 1024, stress)
}

fn world_with(heap_bytes: usize, stress: bool) -> World {
    let mut vm = Vm::new(VmConfig {
        heap_bytes,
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
        trace: false,
        ..FakeConfig::default()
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

impl World {
    /// Compiles `src` and starts its main code.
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

    /// Like [`run_port`](Self::run_port), but an uncaught exception ends
    /// the run: `(output, Some(message))`.
    fn run_to_end(&mut self, budget: u32) -> (String, Option<String>) {
        let err = loop {
            match self.vm.run(&mut self.hal, budget) {
                Status::Yielded => continue,
                Status::Done(_) => break None,
                Status::NeedsEvent => {
                    let d = self.vm.next_deadline();
                    if let Wake::Exhausted = self.hal.wait_for_event(d) {
                        break Some(String::from("deadlock"));
                    }
                }
                Status::Error(e) => break Some(self.vm.builtin_message(e)),
            }
        };
        let out = String::from_utf8(self.hal.take_console_output()).unwrap();
        (out, err)
    }

    /// Runs like a port: waits on the HAL whenever the VM needs an event.
    /// Returns the output and how many times the VM asked to wait.
    fn run_port(&mut self, budget: u32) -> (String, usize) {
        let mut waits = 0;
        loop {
            match self.vm.run(&mut self.hal, budget) {
                Status::Yielded => continue,
                Status::Done(_) => break,
                Status::NeedsEvent => {
                    waits += 1;
                    let d = self.vm.next_deadline();
                    assert!(d.is_some(), "NeedsEvent without a deadline");
                    assert!(d.unwrap() > self.hal.now_us());
                    match self.hal.wait_for_event(d) {
                        Wake::Exhausted => panic!("exhausted"),
                        _ => continue,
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
}

#[test]
fn needs_event_reports_the_next_deadline_and_virtual_time_advances() {
    let mut w = world(false);
    w.start("my $t = now; sleep 0.25; say now - $t; say await Promise.in(1.5)");
    assert!(w.vm.next_deadline().is_none());
    let (out, waits) = w.run_port(1000);
    assert_eq!(out, "0.25\nTrue\n");
    assert_eq!(waits, 2);
    assert_eq!(w.hal.now_us(), 1_750_000);
    assert!(w.vm.next_deadline().is_none());
    assert!(w.vm.is_idle());
}

#[test]
fn timers_wake_tasks_in_deadline_order() {
    let mut w = world(false);
    w.start(
        "my @t = (30, 10, 20).map: -> $ms { start { sleep $ms / 1000; say $ms } };\n\
         await @t; say 'done'",
    );
    let (out, waits) = w.run_port(50);
    assert_eq!(out, "10\n20\n30\ndone\n");
    assert_eq!(waits, 3);
}

#[test]
fn tiny_budgets_interleave_with_switches() {
    // Budget 1: every instruction is its own slice, across every switch.
    let mut w = world(false);
    w.start(
        "my $g = gather { for 1..5 { take $_ * $_ } };\n\
         my $p = start { [+] $g.list };\n\
         say $g[2]; say await $p",
    );
    let (out, _) = w.run_port(1);
    assert_eq!(out, "9\n55\n");
}

#[test]
fn deadlock_surfaces_as_needs_event_without_deadline() {
    let mut w = world(false);
    w.start("my $p = Promise.new; say 'before'; await $p; say 'never'");
    let st = loop {
        match w.vm.run(&mut w.hal, 1000) {
            Status::Yielded => continue,
            st => break st,
        }
    };
    assert!(matches!(st, Status::NeedsEvent));
    assert_eq!(w.vm.next_deadline(), None);
    assert!(w.vm.is_busy());
    assert!(matches!(w.hal.wait_for_event(None), Wake::Exhausted));
    // The port gives up: the VM can be reset and used again.
    w.vm.reset();
    assert!(w.vm.is_idle());
    w.start("say 'again'");
    assert_eq!(w.run_port(1000).0, "before\nagain\n");
}

#[test]
fn abandoned_generators_are_collected() {
    let mut w = world(false);
    w.start("my $s = 0; for ^50 { my $g = gather { my $i = 0; loop { take $i++ } }; $s += $g[3] }; say $s");
    assert_eq!(w.run_port(100_000).0, "150\n");
    w.vm.collect_garbage();
    let base = w.vm.stats().used_bytes;
    w.start("my $s = 0; for ^2000 { my $g = gather { my $i = 0; loop { take $i++ } }; $s += $g[3] }; say $s");
    assert_eq!(w.run_port(100_000).0, "6000\n");
    w.vm.collect_garbage();
    let after = w.vm.stats().used_bytes;
    // Only the new image's globals and caches may remain.
    assert!(after < base + 4096, "leak: {base} -> {after}");
}

#[test]
fn coroutines_survive_gc_stress() {
    let mut w = world(true);
    w.start(
        "my $fib = (1, 1, * + * ... *);\n\
         my @p = (^3).map: -> $i { start { sleep 0.001 * $i; $fib[10 + $i] } };\n\
         my $g = gather { for @p -> $p { take await $p } };\n\
         say $g.List; say (gather { take 1; die 'x' }).List // 'n'",
    );
    let mut out = String::new();
    loop {
        match w.vm.run(&mut w.hal, 1000) {
            Status::Yielded => continue,
            Status::NeedsEvent => {
                let d = w.vm.next_deadline();
                w.hal.wait_for_event(d);
            }
            Status::Done(_) => break,
            Status::Error(e) => {
                out = w.vm.builtin_message(e);
                break;
            }
        }
    }
    let printed = String::from_utf8(w.hal.take_console_output()).unwrap();
    assert_eq!(printed, "(89 144 233)\n");
    assert_eq!(out, "x");
}

#[test]
fn tasks_outlive_the_code_that_started_them() {
    // As in a REPL: a task started by one run finishes during a later one.
    let mut w = world(false);
    w.start("our $bg = start { sleep 0.5; say 'background done'; 7 }; say 'line 1'");
    assert_eq!(w.run_port(1000).0, "line 1\n");
    w.start("say 'line 2'; say await $bg");
    assert_eq!(w.run_port(1000).0, "line 2\nbackground done\n7\n");
}

#[test]
fn for_streams_lazy_seqs_in_constant_memory() {
    // 64 KiB of heap: keeping every element would need several times that.
    let mut w = world_with(64 * 1024, false);
    w.start(
        "my $n = 0;\n\
         for gather { my $i = 0; loop { take $i++ } } { $n++; last if $_ >= 200_000 }\n\
         say $n; $n = 0;\n\
         for (1..*).map(* * 2).grep(* %% 3) { $n++; last if $_ >= 300_000 }\n\
         say $n; $n = 0;\n\
         for 1, 2 ... * { $n++; last if $_ >= 100_000 }\n\
         say $n; $n = 0;\n\
         for (gather { my $i = 0; loop { take $i++ } }).map(* + 1) { $n++; last if $n >= 100_000 }\n\
         say $n;\n\
         my $sunk = 0; (1..100_000).lazy.map({ $sunk++ }); say $sunk",
    );
    assert_eq!(
        w.run_to_end(100_000),
        ("200001\n50000\n100000\n100000\n100000\n".into(), None)
    );
}

#[test]
fn a_sunk_start_reports_its_exception() {
    for src in [
        "start { sleep 0.05; die 'late' }; sleep 0.1; say 'end'",
        "sub f { start { die 'late' } }; f(); sleep 0.1; say 'end'",
        "for ^2 { start { die 'late' } }; sleep 0.1; say 'end'",
        "start { react { whenever Supply.interval(0.05) { die 'late' } } }; sleep 0.3; say 'end'",
    ] {
        let mut w = world(false);
        w.start(src);
        assert_eq!(
            w.run_to_end(1000),
            (String::new(), Some("late".into())),
            "{src}"
        );
    }
    // A Promise that is used (or one made by .then) keeps its exception.
    let mut w = world(false);
    w.start(
        "my $p = start { die 'kept' }; Promise.kept(1).then({ die 'then' });\n\
         sleep 0.1; say $p.status",
    );
    assert_eq!(w.run_to_end(1000), ("Broken\n".into(), None));
}

#[test]
fn reassigning_a_lazy_array_cancels_its_busy_generator() {
    let mut w = world(false);
    w.start(
        "my @a = lazy gather { for ^5 { sleep 1; take $_ } };\n\
         my $t = start { sleep 1.5; @a = (7, 8); say 'reassigned' };\n\
         say @a[2]; say @a; await $t",
    );
    assert_eq!(
        w.run_to_end(1000),
        ("reassigned\n(Any)\n[7 8]\n".into(), None)
    );
}

#[test]
fn a_generator_dropped_by_a_reset_throws_instead_of_deadlocking() {
    let mut w = world(false);
    w.start(
        "our $g = gather { take 1; sleep 0.5; take 2 };\n\
         start { say 't: ', $g[1] }; sleep 0.1; die 'x'",
    );
    assert_eq!(w.run_to_end(1000), (String::new(), Some("x".into())));
    w.vm.reset();
    w.start("say $g[0]; say $g[1]");
    let (out, err) = w.run_to_end(1000);
    assert_eq!(out, "1\n");
    assert!(err.unwrap().contains("interrupted"));
}

#[test]
fn reacts_ending_at_once_leave_no_pumps_behind() {
    let mut w = world_with(200 * 1024, false);
    w.start(
        "for ^3000 {\n\
           react {\n\
             whenever Supply.interval(1000) { }\n\
             whenever Supply.from-list(1, 2, 3) { done if $_ == 2 }\n\
           }\n\
         }\n\
         say 'ok'",
    );
    assert_eq!(w.run_to_end(100_000), ("ok\n".into(), None));
}
