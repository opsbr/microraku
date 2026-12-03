//! The GC root stack at a board's size (ADR 0014, D3): boards have 256
//! roots instead of the host's 4,096, so deeply nested data must behave the
//! same there, and a full root stack must be an exception the program can
//! see, never a panic.

use compiler::{CompileOptions, Env, UnitKind};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal};
use vm_core::{Status, Vm, VmConfig};

/// A board's root stack (`board_runtime::ROOT_CAPACITY`).
const BOARD_ROOTS: usize = 256;

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

struct World {
    vm: Vm,
    hal: FakeHal,
    env: Env,
}

fn world(roots: usize) -> World {
    let mut vm = Vm::new(VmConfig {
        heap_bytes: 512 * 1024,
        gc_stress: false,
        root_capacity: roots,
        builtin_names: Some(builtins::NAMES),
    });
    builtins::install(&mut vm);
    let mut env = Env::new();
    for n in vm.global_names() {
        env.add(n);
    }
    let hal = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Capture,
        trace: false,
        ..FakeConfig::default()
    });
    let mut w = World { vm, hal, env };
    for s in prelude::SOURCES {
        let opts = CompileOptions {
            source_name: s.name.into(),
            kind: UnitKind::Library,
            ..Default::default()
        };
        let img = compiler::compile_str(s.text, &w.env, &opts, None)
            .ok()
            .expect("prelude compiles");
        w.env.add_exports(&img);
        let idx = w.vm.load_image(leak(img)).ok().expect("prelude loads");
        w.vm.start_main(idx).unwrap();
        assert_eq!(w.finish(), None, "prelude");
    }
    w
}

impl World {
    /// Runs `src` to the end: `(output, uncaught error message)`.
    fn run(&mut self, src: &str) -> (String, Option<String>) {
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
        let err = self.finish();
        let out = String::from_utf8(self.hal.take_console_output()).unwrap();
        (out, err)
    }

    fn finish(&mut self) -> Option<String> {
        loop {
            match self.vm.run(&mut self.hal, 10_000) {
                Status::Yielded => continue,
                Status::Done(_) => return None,
                Status::NeedsEvent => return Some(String::from("needs an event")),
                Status::Error(e) => return Some(self.vm.builtin_message(e)),
            }
        }
    }
}

/// 300 levels of nested Arrays, Hashes and Pairs, built and then printed,
/// compared and flattened (the 64-level limits of `fmt` and `ops` apply).
const DEEP: &str = r#"
sub nest($n) { my $a = [1]; $a = [$a, 2] for ^$n; $a }
sub hnest($n) { my $h = {x => 1}; $h = {x => $h} for ^$n; $h }
sub pnest($n) { my $p = 1; $p = $p => 1 for ^$n; $p }
for 60, 300 -> $n {
    my $a = nest($n);
    say "$n gist ", $a.gist.chars, ' ', $a.raku.chars, ' ', $a.Str.chars;
    say "$n hash ", hnest($n).gist.chars, ' pair ', pnest($n).gist.chars;
    say "$n eqv ", (try $a eqv nest($n)) // $!.message;
    say "$n cmp ", (try $a cmp nest($n)) // $!.message;
    say "$n flat ", $a.flat.elems, ' ', $a.join(',').chars;
    say "$n sort ", (try (nest($n), nest($n)).sort.elems) // $!.message;
}
"#;

#[test]
fn deep_data_runs_alike_with_a_boards_root_stack() {
    let (host, err) = world(4096).run(DEEP);
    assert_eq!(err, None);
    let (board, err) = world(BOARD_ROOTS).run(DEEP);
    assert_eq!(err, None);
    assert_eq!(board, host);
    assert!(host.contains("300 gist 265 330 135\n"), "{host}");
    assert!(
        host.contains("300 eqv Data structure nested too deeply"),
        "{host}"
    );
}

#[test]
fn a_full_root_stack_throws_and_the_vm_goes_on() {
    let mut w = world(BOARD_ROOTS);
    // The port holds roots up to where `try_push` stops, as if a native
    // recursed that deep: whatever the program then roots throws.
    let mark = w.vm.heap.save();
    while w.vm.heap.try_push(vm_core::Value::NIL.0).is_ok() {}
    let held = w.vm.heap.root_depth();
    assert_eq!(held, BOARD_ROOTS - gc::ROOT_RESERVE);
    let (out, err) = w.run("say (1, (2, (3, 4))).flat.elems; say 'not reached'");
    assert_eq!(out, "");
    let err = err.expect("an uncaught exception");
    assert!(
        err.starts_with("Out of GC roots (256): data nested too deeply"),
        "{err}"
    );
    // The throw dropped what the failed operation had rooted.
    assert_eq!(w.vm.heap.root_depth(), held);
    w.vm.heap.restore(mark);
    let (out, err) = w.run("say (1, (2, (3, 4))).flat.elems");
    assert_eq!((out.as_str(), err), ("4\n", None));
}

// The VM's stack check (ADR 0014 D3.4): a hook that says "low" after a
// number of polls, standing in for a board's stack floor.
thread_local! {
    static POLLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Low after 40 polls since the last reset (a recursion 40 levels deep
/// within one operation, or 40 shallow ones).
fn low_after_40() -> bool {
    POLLS.with(|p| {
        p.set(p.get() + 1);
        p.get() > 40
    })
}

#[test]
fn the_stack_check_stops_the_vms_own_recursions() {
    let mut w = world(BOARD_ROOTS);
    w.vm.stack_check = Some(low_after_40);
    let prog = |op: &str| {
        format!(
            "sub nest($n) {{ my $a = [1]; $a = [$a, 2] for ^$n; $a }}\n\
             sub lists($n) {{ $n == 0 ?? (1,) !! (lists($n - 1), 2) }}\n\
             my $a = nest(50); my $b = nest(50);\n\
             say 'start';\n\
             {op};\n\
             say 'not reached';"
        )
    };
    for op in [
        "say $a",
        "say $a.raku",
        "say $a.Str",
        "say $a eqv $b",
        "say $a cmp $b",
        "say lists(50).flat.elems",
    ] {
        POLLS.with(|p| p.set(0));
        let (out, err) = w.run(&prog(op));
        // `say 'start'` does not poll (formatting a Str does not recurse).
        assert_eq!(out, "start\n", "{op}");
        assert_eq!(
            err.as_deref(),
            Some("Nesting too deep for the board's stack"),
            "{op}"
        );
    }
    // Shallow data stays under the limit; the VM goes on.
    POLLS.with(|p| p.set(0));
    let (out, err) = w.run("say [[1, 2], [3, [4]]]; say (1, (2, 3)) eqv (1, (2, 3))");
    assert_eq!((out.as_str(), err), ("[[1 2] [3 [4]]]\nTrue\n", None));
    // A thrown check is an exception the program can catch.
    POLLS.with(|p| p.set(0));
    let (out, err) = w.run(
        "sub nest($n) { my $a = [1]; $a = [$a, 2] for ^$n; $a }\n\
         say (try nest(50).raku) // $!.message",
    );
    assert_eq!(
        (out.as_str(), err),
        ("Nesting too deep for the board's stack\n", None)
    );
}
