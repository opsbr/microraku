//! Mutated images of real programs: whatever the verifier accepts must run
//! (step-budgeted) on the full VM with the builtins and prelude without
//! panicking; whatever it rejects must be rejected cleanly.

use compiler::{CompileOptions, Env, UnitKind};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal};
use vm_core::{Status, Vm, VmConfig};

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

struct World {
    prelude: Vec<Vec<u8>>,
    env: Env,
}

fn base_vm() -> Vm {
    let mut vm = Vm::new(VmConfig {
        heap_bytes: 256 * 1024,
        gc_stress: false,
        root_capacity: 4096,
        builtin_names: Some(builtins::NAMES),
    });
    builtins::install(&mut vm);
    vm
}

fn world() -> World {
    let vm = base_vm();
    let mut env = Env::new();
    for n in vm.global_names() {
        env.add(n);
    }
    let mut prelude = Vec::new();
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
        prelude.push(img);
    }
    World { prelude, env }
}

fn run_main(vm: &mut Vm, hal: &mut FakeHal, idx: usize, slices: usize) {
    if vm.start_main(idx).is_err() {
        return;
    }
    for _ in 0..slices {
        match vm.run(hal, 500) {
            Status::Yielded => continue,
            _ => break,
        }
    }
    vm.reset();
}

const PROGRAMS: &[&str] = &[
    "my @a = 1..10; my %h; %h{$_} = $_ * 2 for @a; say %h.values.sort.join(',')",
    "sub fib($n) { $n < 2 ?? $n !! fib($n - 1) + fib($n - 2) }; say fib(12)",
    "class P { has $.x = 1; method m { $!x * 2 } }; say P.new(x => 4).m",
    "my $s = ''; for ^20 { $s ~= $_ } ; say $s.chars; say $s.flip",
    "my $r = try { die 'x' }; say $!.message; say (1..5).map(* + 1).grep(* %% 2)",
];

#[test]
fn mutated_program_images_never_panic() {
    let w = world();
    let mut x: u32 = 0xDEAD_BEEF;
    let mut accepted = 0;
    let mut rejected = 0;
    for (pi, src) in PROGRAMS.iter().enumerate() {
        let opts = CompileOptions::default();
        let good = compiler::compile_str(src, &w.env, &opts, None)
            .ok()
            .expect("compiles");
        for i in 0..300 {
            let mut b = good.clone();
            for _ in 0..1 + (i % 3) {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let pos = 64 + (x as usize) % (b.len() - 64);
                b[pos] ^= 1 << (x % 8);
            }
            bytecode::image::reseal(&mut b);
            let mut vm = base_vm();
            let mut hal = FakeHal::with_config(FakeConfig {
                console: ConsoleMode::Capture,
                trace: false,
                ..FakeConfig::default()
            });
            for p in &w.prelude {
                let idx = vm.load_image(leak(p.clone())).ok().expect("prelude loads");
                run_main(&mut vm, &mut hal, idx, 10_000);
            }
            match vm.load_image(leak(b)) {
                Ok(idx) => {
                    accepted += 1;
                    run_main(&mut vm, &mut hal, idx, 200);
                }
                Err(_) => rejected += 1,
            }
            let _ = pi;
        }
    }
    assert!(
        accepted > 0 && rejected > 0,
        "accepted {accepted}, rejected {rejected}"
    );
}

/// Programs exercising calls, flat calls, method calls, attributes and
/// closures, for the targeted mutations below.
const TARGET_PROGRAMS: &[&str] = &[
    "class P { has $.x; method d { $!x * 2 } }; my $p = P.new(x => 3); say $p.d; say $p.x; my @a = 1, 2; say max(|@a)",
    "sub f(*@a, :$k = 1) { @a.elems + $k }; my @l = 1..3; say f(|@l, k => 2); say [1, 2].map(* + 1)",
    "my %h = a => 1; for %h.kv -> $k, $v { say \"$k $v\" }; my $c = { $_ * 2 }; say $c(4); say (1..5).grep(* %% 2)",
];

/// Targeted mutations (an opcode replaced by another of the same operand
/// format, an operand register rewritten within range, whole random
/// instructions with in-range registers): the kinds of images a plain
/// bit-flip rarely produces. Whatever the verifier accepts must run
/// without a Rust panic, and the heap must stay consistent.
#[test]
fn targeted_mutations_never_panic() {
    use bytecode::image::{code, kind};
    use bytecode::op::Op;
    let w = world();
    let all_ops: Vec<Op> = (0..=255u8).filter_map(Op::from_u8).collect();
    let goods: Vec<Vec<u8>> = TARGET_PROGRAMS
        .iter()
        .map(|p| {
            compiler::compile_str(p, &w.env, &CompileOptions::default(), None)
                .ok()
                .expect("compiles")
        })
        .collect();
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) as u32
    };
    let mut accepted = 0;
    for _ in 0..1500 {
        let gi = next() as usize % goods.len();
        let mut b = goods[gi].clone();
        let view = bytecode::Image::from_bytes(&goods[gi]).ok().expect("valid");
        let codes: Vec<(usize, usize, usize)> = view
            .objects()
            .filter(|&(_, k)| k == kind::CODE)
            .map(|(o, _)| {
                let c = view.code_at(o);
                (o, c.ncode(), c.nregs())
            })
            .collect();
        for _ in 0..1 + next() % 3 {
            let (o, ncode, nregs) = codes[next() as usize % codes.len()];
            let pos = o + (code::CODE + next() as usize % ncode) * 4;
            let mut word = u32::from_le_bytes(b[pos..pos + 4].try_into().unwrap());
            let r = |v: u32| v % nregs as u32;
            match next() % 5 {
                0 => {
                    if let Some(old) = Op::from_u8(word as u8) {
                        let same: Vec<&Op> = all_ops
                            .iter()
                            .filter(|o| o.format() == old.format())
                            .collect();
                        word = (word & !0xFF) | *same[next() as usize % same.len()] as u32;
                    }
                }
                1 => word = (word & !0xFF00) | (r(next()) << 8),
                2 => word = (word & !0xFF_0000) | (r(next()) << 16),
                3 => word = (word & !0xFF00_0000) | (r(next()) << 24),
                _ => {
                    let o = all_ops[next() as usize % all_ops.len()];
                    word = o as u32 | r(next()) << 8 | r(next()) << 16 | r(next()) << 24;
                }
            }
            b[pos..pos + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytecode::image::reseal(&mut b);
        if bytecode::Image::from_bytes(&b).is_err() {
            continue;
        }
        accepted += 1;
        let mut vm = base_vm();
        let mut hal = FakeHal::with_config(FakeConfig {
            console: ConsoleMode::Capture,
            trace: false,
            ..FakeConfig::default()
        });
        for p in &w.prelude {
            let idx = vm.load_image(leak(p.clone())).ok().expect("prelude loads");
            run_main(&mut vm, &mut hal, idx, 10_000);
        }
        if let Ok(idx) = vm.load_image(leak(b)) {
            run_main(&mut vm, &mut hal, idx, 200);
        }
        vm.collect_garbage();
        assert!(
            vm.heap.verify().is_ok(),
            "heap inconsistent after a mutated image"
        );
    }
    assert!(accepted > 100, "accepted {accepted}");
}

/// The two image classes a reviewer crafted to crash the VM.
#[test]
fn crafted_images_are_rejected_or_fail_cleanly() {
    use bytecode::image::{code, kind};
    use bytecode::op::{self, Op};
    let w = world();
    // 1: a GETATTR sharing the inline-cache slot of another site.
    let src =
        "class P { has $.x; method d { $!x * 2 } }; my $p = P.new(x => 3); say $p.d; say $p.d;";
    let good = compiler::compile_str(src, &w.env, &CompileOptions::default(), None)
        .ok()
        .expect("compiles");
    let view = bytecode::Image::from_bytes(&good).ok().expect("valid");
    let mut attr_ext = None;
    for (o, k) in view.objects() {
        if k != kind::CODE {
            continue;
        }
        let c = view.code_at(o);
        let mut pc = 0;
        while pc < c.ncode() {
            let op = Op::from_u8(op::op_byte(c.insn(pc))).expect("op");
            if op == Op::GetAttr {
                attr_ext = Some(o + (code::CODE + pc + 1) * 4);
            }
            pc += op.format().len();
        }
    }
    let p = attr_ext.expect("a GETATTR");
    let own = op::ext_c(u32::from_le_bytes(good[p..p + 4].try_into().unwrap()));
    for slot in 0..view.ncache() {
        if slot == own {
            continue;
        }
        let mut b = good.clone();
        let e = u32::from_le_bytes(b[p..p + 4].try_into().unwrap());
        b[p..p + 4].copy_from_slice(&((e & 0xFFFF) | (slot as u32) << 16).to_le_bytes());
        bytecode::image::reseal(&mut b);
        assert!(
            bytecode::Image::from_bytes(&b).is_err(),
            "shared cache slot {slot} accepted"
        );
    }
    // 2: CALLV whose positional-list register holds an Int: a catchable
    // error at run time, not a panic.
    let mut b = compiler::compile_str(
        "my $n = 5; say 1;",
        &w.env,
        &CompileOptions::default(),
        None,
    )
    .ok()
    .expect("compiles");
    let view = bytecode::Image::from_bytes(&b.clone())
        .ok()
        .expect("valid")
        .main();
    let main_off = view.expect("main");
    let copy = b.clone();
    let c = bytecode::Image::from_bytes(&copy)
        .ok()
        .expect("valid")
        .code_at(main_off);
    let mut pc = 0;
    while pc < c.ncode() {
        let wd = c.insn(pc);
        let op = Op::from_u8(op::op_byte(wd)).expect("op");
        if op == Op::Call {
            let nw = op::abc(Op::CallFlat, op::a(wd) as u8, 0, 0);
            let pos = main_off + (code::CODE + pc) * 4;
            b[pos..pos + 4].copy_from_slice(&nw.to_le_bytes());
            break;
        }
        pc += op.format().len();
    }
    bytecode::image::reseal(&mut b);
    let mut vm = base_vm();
    let mut hal = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Capture,
        trace: false,
        ..FakeConfig::default()
    });
    for p in &w.prelude {
        let idx = vm.load_image(leak(p.clone())).ok().expect("prelude loads");
        run_main(&mut vm, &mut hal, idx, 10_000);
    }
    if let Ok(idx) = vm.load_image(leak(b)) {
        vm.start_main(idx).expect("start");
        let mut st = vm.run(&mut hal, 10_000);
        while matches!(st, Status::Yielded) {
            st = vm.run(&mut hal, 10_000);
        }
        assert!(
            matches!(st, Status::Error(_)),
            "CALLV with an Int list must fail"
        );
    }
}

/// Programs whose literal Lists, Pairs and Maps are image constants (ADR
/// 0016's stress mode): mutated images with `LIST`, `MAP` and `PAIR`
/// objects must be rejected or run without a Rust panic.
const CONTAINER_PROGRAMS: &[&str] = &[
    "my @t = (1, (2, 3), $(4, 5), \"x\", 2.5e0); say @t.flat.elems; for (1, 2, 3) { .say }; say (1, 2)[1]",
    "my $m = (b => 2, a => (1, 2)).Map; say $m<a>; say $m.keys.sort; say (k => (1, 2)).value.elems; try { $m<c> = 1 }; say $!.message",
];

#[test]
fn mutated_container_images_never_panic() {
    let w = world();
    let mut x: u32 = 0x1234_5678;
    let (mut accepted, mut rejected) = (0, 0);
    for src in CONTAINER_PROGRAMS {
        let opts = CompileOptions {
            image_lists: true,
            ..Default::default()
        };
        let good = compiler::compile_str(src, &w.env, &opts, None)
            .ok()
            .expect("compiles");
        for i in 0..400 {
            let mut b = good.clone();
            for _ in 0..1 + (i % 3) {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let pos = 64 + (x as usize) % (b.len() - 64);
                b[pos] ^= 1 << (x % 8);
            }
            bytecode::image::reseal(&mut b);
            let mut vm = base_vm();
            let mut hal = FakeHal::with_config(FakeConfig {
                console: ConsoleMode::Capture,
                trace: false,
                ..FakeConfig::default()
            });
            for p in &w.prelude {
                let idx = vm.load_image(leak(p.clone())).ok().expect("prelude loads");
                run_main(&mut vm, &mut hal, idx, 10_000);
            }
            match vm.load_image(leak(b)) {
                Ok(idx) => {
                    accepted += 1;
                    run_main(&mut vm, &mut hal, idx, 200);
                }
                Err(_) => rejected += 1,
            }
        }
    }
    assert!(
        accepted > 0 && rejected > 0,
        "accepted {accepted}, rejected {rejected}"
    );
}
