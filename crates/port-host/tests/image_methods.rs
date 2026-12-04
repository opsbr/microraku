//! The method-table test of ADR 0016 D10: every Rust native registered in
//! the method tables of `List`, `Seq`, `Map`, `Hash`, `Pair` and `Any` is
//! called with image receivers (a `LIST`, a `MAP`, a `PAIR` in a loaded
//! image) and with the equivalent heap receivers (a List, an immutable heap
//! Map, a Pair), with a fixed set of arguments, and the results' `.raku`
//! (or the exception message) must agree. Exhaustive by construction: the
//! natives are read from the method tables, so a new one is covered
//! without editing this file, including the methods the stress mode
//! (`MICRORAKU_IMAGE_LISTS=1`) cannot reach (`push`, `append`, `DELETE-KEY`,
//! `keys` and `kv` on a Map, ...).
//!
//! The same generated program is compiled twice: normally (heap receivers)
//! and with `CompileOptions::image_lists` (its literal receivers become
//! image constants), and run on fresh VMs.

use compiler::{CompileOptions, Env, UnitKind};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal};
use vm_core::class::cw;
use vm_core::object::kind;
use vm_core::{Bt, Status, Vm, VmConfig};

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

/// A VM with the builtins and the prelude, each native of the method
/// tables under test bound to a global `&__mt<i>`, the compile
/// environment, and the natives' labels (`Class.method`).
fn boot() -> (Vm, FakeHal, Env, Vec<String>) {
    let mut vm = Vm::new(VmConfig {
        heap_bytes: 1024 * 1024,
        gc_stress: false,
        root_capacity: 4096,
        builtin_names: Some(builtins::NAMES),
    });
    builtins::install(&mut vm);
    let mut hal = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Capture,
        trace: false,
        ..FakeConfig::default()
    });
    let mut env = Env::new();
    for n in vm.global_names() {
        env.add(n);
    }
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
        assert!(run(&mut vm, &mut hal, idx), "prelude {} runs", s.name);
    }
    let mut labels = Vec::new();
    let mut natives = Vec::new();
    for bt in [Bt::List, Bt::Seq, Bt::Map, Bt::Hash, Bt::Pair, Bt::Any] {
        let cls = vm.class_ref(bt);
        let methods = vm.field(cls, cw::METHODS);
        for i in 0..vm.hash_used(methods) {
            let (k, v) = vm.hash_slot(methods, i);
            if k.is_empty() || vm.kind_of(v) != kind::NATIVE {
                continue;
            }
            labels.push(format!("{}.{}", bt.name(), vm.str_of(k)));
            natives.push(v);
        }
    }
    for (i, v) in natives.into_iter().enumerate() {
        let name = format!("&__mt{i}");
        vm.define_global(&name, v);
        env.add(&name);
    }
    (vm, hal, env, labels)
}

/// Runs image `idx` to completion (a generous step budget).
fn run(vm: &mut Vm, hal: &mut FakeHal, idx: usize) -> bool {
    if vm.start_main(idx).is_err() {
        return false;
    }
    for _ in 0..2_000_000 {
        match vm.run(hal, 10_000) {
            Status::Yielded | Status::NeedsEvent => continue,
            Status::Done(_) => return true,
            Status::Error(_) => return false,
        }
    }
    false
}

/// The receivers: literals, so the stress mode makes them image objects.
/// Also a `SEQ`-flagged list, an itemized element (`$(...)` read out of a
/// list: an I-bit image word) and empty containers.
const RECEIVERS: &[(&str, &str)] = &[
    ("List", "(3, 1, 2, \"b\", (4, 5), 2.5e0, b => 1)"),
    ("Seq", "(3, 1, (4, 5), \"b\").Seq"),
    ("Item", "(0, $(3, 1, 2))[1]"),
    ("Empty", "()"),
    ("Map", "(a => 1, b => (2, 3), c => \"x\").Map"),
    ("EmptyMap", "().Map"),
    ("Pair", "(k => (1, 2))"),
];

/// The argument sets every native is called with (after the invocant).
const ARGS: &[&str] = &["", ", 1", ", \"b\"", ", 1, 2", ", -1"];

/// Whether the natives of `class` take the receiver `rname`: a method of
/// List or Seq (a Seq is a list flagged so) a list, of Map or Hash a Map,
/// of Pair a Pair, of Any each of them.
fn receives(class: &str, rname: &str) -> bool {
    match class {
        "List" | "Seq" => matches!(rname, "List" | "Seq" | "Item" | "Empty"),
        "Map" | "Hash" => matches!(rname, "Map" | "EmptyMap"),
        "Pair" => rname == "Pair",
        _ => true,
    }
}

/// Natives whose answer depends on the object's identity or on chance.
const SKIP: &[&str] = &["WHICH", "WHERE", "pick", "roll"];

fn program(labels: &[String]) -> String {
    let mut p = String::new();
    for (ri, (rname, recv)) in RECEIVERS.iter().enumerate() {
        // One routine per receiver: a routine holds at most 65,535
        // instructions.
        p.push_str(&format!("sub receiver{ri}() {{\n"));
        for (i, label) in labels.iter().enumerate() {
            let (class, method) = label.split_once('.').unwrap_or(("", ""));
            if SKIP.contains(&method) || !receives(class, rname) {
                continue;
            }
            // Internal builders (`__push-slip`, ...) only ever get a fresh
            // heap list from compiled code: on an image List they must
            // fail cleanly (no panic), their answer is not compared.
            if method.starts_with("__") {
                if *rname != "List" {
                    continue;
                }
                p.push_str(&format!(
                    "try {{ &__mt{i}({recv}) }}; say \"{rname} {label}: (internal)\";\n"
                ));
                continue;
            }
            for (ai, args) in ARGS.iter().enumerate() {
                p.push_str(&format!(
                    "say \"{rname} {label} {ai}: \" ~ (try {{ my $r = &__mt{i}({recv}{args}); $r.raku }} // \"died: \" ~ $!.message);\n"
                ));
            }
        }
        p.push_str(&format!("}}\nreceiver{ri}();\n"));
    }
    p
}

fn run_program(src: &str, image_lists: bool) -> String {
    let (mut vm, mut hal, env, _) = boot();
    let opts = CompileOptions {
        source_name: "image-methods".into(),
        image_lists,
        ..Default::default()
    };
    let img = compiler::compile_str(src, &env, &opts, None).unwrap_or_else(|e| {
        let line = src.lines().nth(e.line.saturating_sub(1) as usize).unwrap_or("");
        panic!("the generated program compiles: {} at line {}: {line}", e.message, e.line)
    });
    let idx = vm.load_image(leak(img)).ok().expect("loads");
    let done = run(&mut vm, &mut hal, idx);
    let out = String::from_utf8_lossy(hal.console_output()).into_owned();
    assert!(
        done,
        "the program did not finish (image_lists {image_lists}); last lines:\n{}",
        out.lines().rev().take(3).collect::<Vec<_>>().join("\n")
    );
    out
}

#[test]
fn every_native_agrees_on_image_and_heap_receivers() {
    let (_, _, _, labels) = boot();
    assert!(labels.len() > 50, "natives found: {}", labels.len());
    let src = program(&labels);
    let heap = run_program(&src, false);
    let image = run_program(&src, true);
    let (h, i): (Vec<&str>, Vec<&str>) = (heap.lines().collect(), image.lines().collect());
    assert_eq!(h.len(), i.len(), "both runs print a line per call");
    eprintln!("{} natives, {} calls", labels.len(), h.len());
    if std::env::var_os("MICRORAKU_SHOW_CALLS").is_some() {
        eprintln!("{image}");
    }
    let diffs: Vec<String> = h
        .iter()
        .zip(&i)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| format!("heap:  {a}\nimage: {b}"))
        .collect();
    assert!(
        diffs.is_empty(),
        "{} of {} calls differ:\n{}",
        diffs.len(),
        h.len(),
        diffs.join("\n")
    );
}
