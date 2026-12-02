//! VM unit tests over hand-assembled images (the compiler is tested
//! end-to-end in `port-host`).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use bytecode::image::{code, global};
use bytecode::op::{abc, abx, asbx, sax, Op};
use bytecode::{CodeDesc, ExcEntry, ImageBuilder};

use crate::numfmt;
use crate::{Status, Value, Vm, VmConfig};

/// A console-only HAL for tests.
struct TestHal {
    out: Vec<u8>,
}

impl hal::Clock for TestHal {
    fn now_us(&self) -> u64 {
        0
    }
}
impl hal::Pins for TestHal {}
impl hal::Timers for TestHal {}
impl hal::Uart for TestHal {}
impl hal::Mmio for TestHal {}
impl hal::Console for TestHal {
    fn console_write(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
}
impl hal::Events for TestHal {
    fn poll_event(&mut self) -> Option<hal::Event> {
        None
    }
    fn wait_for_event(&mut self, _deadline: Option<u64>) -> hal::Wake {
        hal::Wake::Exhausted
    }
    fn events_dropped(&self, _s: hal::SourceId) -> u32 {
        0
    }
}

fn new_vm(stress: bool) -> Vm {
    Vm::new(VmConfig {
        heap_bytes: 256 * 1024,
        gc_stress: stress,
        root_capacity: 1024,
    })
}

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

/// Runs the main code of `img` to completion.
fn run(vm: &mut Vm, img: Vec<u8>) -> Result<Value, Value> {
    let idx = match vm.load_image(leak(img)) {
        Ok(i) => i,
        Err(e) => panic!("load: {}", e.render()),
    };
    vm.start_main(idx).unwrap();
    let mut h = TestHal { out: Vec::new() };
    loop {
        match vm.run(&mut h, 1000) {
            Status::Yielded => continue,
            Status::Done(v) => return Ok(v),
            Status::Error(e) => return Err(e),
            Status::NeedsEvent => continue,
        }
    }
}

fn main_desc(nregs: u8, code: Vec<u32>) -> CodeDesc {
    CodeDesc {
        nregs,
        flags: code::F_SIMPLE | code::F_MAIN | code::F_ROUTINE,
        code,
        ..Default::default()
    }
}

fn image(f: impl FnOnce(&mut ImageBuilder) -> CodeDesc) -> Vec<u8> {
    let mut b = ImageBuilder::new();
    let main = f(&mut b);
    let m = b.add_code(&main).ok().unwrap();
    b.set_main(m);
    b.finish().ok().unwrap()
}

#[test]
fn value_tags_follow_adr_0002() {
    assert_eq!(Value::int(5).bits(), 11);
    assert_eq!(Value::int(-1).as_int(), -1);
    assert!(Value::try_int(1 << 30).is_none());
    assert!(Value::try_int((1 << 30) - 1).is_some());
    assert!(Value::NIL.is_imm() && !Value::NIL.is_heap());
    assert!(!Value::EMPTY.is_heap());
    let r = Value(0x40);
    assert!(r.is_heap());
    assert!(r.itemized().is_itemized());
    assert!(r.itemized().same(r));
    let im = Value::image(3, 0x1234);
    assert!(im.is_image());
    assert_eq!(im.image_seg(), 3);
    assert_eq!(im.image_off(), 0x1234);
}

#[test]
fn arithmetic_and_overflow() {
    let img = image(|_| {
        main_desc(
            3,
            vec![
                asbx(Op::LoadI, 0, 20),
                asbx(Op::LoadI, 1, 22),
                abc(Op::Add, 2, 0, 1),
                abc(Op::Ret, 2, 0, 0),
            ],
        )
    });
    let mut vm = new_vm(false);
    assert_eq!(run(&mut vm, img).ok(), Some(Value::int(42)));
    // (2^29) * 4 overflows the 31-bit Int and throws.
    let img = image(|b| {
        let k = b
            .add_const(bytecode::image::small_int(1 << 29))
            .ok()
            .unwrap();
        main_desc(
            3,
            vec![
                abx(Op::LoadK, 0, k),
                asbx(Op::LoadI, 1, 4),
                abc(Op::Mul, 2, 0, 1),
                abc(Op::Ret, 2, 0, 0),
            ],
        )
    });
    let mut vm = new_vm(false);
    let e = run(&mut vm, img).err().unwrap();
    let cls = vm.class_of(e);
    assert_eq!(vm.class_name(cls), "X::Numeric::Overflow");
}

#[test]
fn exception_handler_catches() {
    // try { throw "boom" } -> handler returns the exception's message.
    let img = image(|b| {
        let s = b.add_str("boom");
        let k = b.add_const(s).ok().unwrap();
        let mut d = main_desc(
            2,
            vec![
                abx(Op::LoadK, 0, k),    // 0
                abc(Op::Throw, 0, 0, 0), // 1
                abc(Op::Ret, 0, 0, 0),   // 2 (handler)
            ],
        );
        d.exc = vec![ExcEntry {
            start: 0,
            end: 2,
            handler: 2,
            reg: 0,
        }];
        d
    });
    let mut vm = new_vm(false);
    let e = run(&mut vm, img).ok().unwrap();
    assert_eq!(vm.builtin_message(e), "boom");
}

/// `sub r($n) { $n == 0 ?? 0 !! 1 + r($n - 1) }; r(N)` assembled by hand.
fn recursion_image(n: i16) -> Vec<u8> {
    image(|b| {
        let g = b.add_global("&r", global::DEFINE).ok().unwrap();
        let r = CodeDesc {
            name: Some("r".into()),
            nregs: 4,
            nreq: 1,
            flags: code::F_SIMPLE | code::F_ROUTINE,
            code: vec![
                abc(Op::NumEqI, 2, 0, 0),
                asbx(Op::JmpFalse, 2, 2),
                asbx(Op::LoadI, 1, 0),
                abc(Op::Ret, 1, 0, 0),
                abx(Op::GetGlobal, 2, g),
                abc(Op::AddI, 3, 0, (-1i8) as u8),
                abc(Op::Call, 2, 1, 0),
                abc(Op::AddI, 1, 2, 1),
                abc(Op::Ret, 1, 0, 0),
            ],
            ..Default::default()
        };
        let rc = b.add_code(&r).ok().unwrap();
        let k = b.add_const(rc).ok().unwrap();
        main_desc(
            3,
            vec![
                abx(Op::LoadK, 0, k),
                abx(Op::SetGlobal, 0, g),
                asbx(Op::LoadI, 1, n),
                abc(Op::Call, 0, 1, 0),
                abc(Op::Ret, 0, 0, 0),
            ],
        )
    })
}

#[test]
fn deep_recursion_uses_heap_frames() {
    // Runs on a small thread stack: Raku recursion must not recurse in
    // Rust.
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut vm = Vm::new(VmConfig {
                heap_bytes: 512 * 1024,
                gc_stress: false,
                root_capacity: 1024,
            });
            run(&mut vm, recursion_image(10_000)).ok()
        })
        .unwrap();
    assert_eq!(h.join().unwrap(), Some(Value::int(10_000)));
}

#[test]
fn recursion_survives_gc_stress() {
    let mut vm = new_vm(true);
    assert_eq!(
        run(&mut vm, recursion_image(300)).ok(),
        Some(Value::int(300))
    );
    vm.heap.verify().unwrap();
}

#[test]
fn closures_capture_by_value_and_by_box() {
    // main: r0 = 5; r1 = box(10); r2 = closure(child capturing r0, r1);
    //       r3 = r2(); return r3      child: up0 + up1.box
    let img = image(|b| {
        let child = CodeDesc {
            nregs: 3,
            flags: code::F_SIMPLE,
            upvals: vec![0, 1],
            code: vec![
                abc(Op::GetUpval, 0, 0, 0),
                abc(Op::GetUpBox, 1, 1, 0),
                abc(Op::Add, 2, 0, 1),
                abc(Op::Ret, 2, 0, 0),
            ],
            ..Default::default()
        };
        let c = b.add_code(&child).ok().unwrap();
        let k = b.add_const(c).ok().unwrap();
        main_desc(
            5,
            vec![
                asbx(Op::LoadI, 0, 5),
                asbx(Op::LoadI, 4, 10),
                abc(Op::NewBox, 1, 4, 0),
                abx(Op::Closure, 2, k),
                // Mutate the boxed variable after capture: the closure sees it.
                asbx(Op::LoadI, 4, 30),
                abc(Op::SetBox, 1, 4, 0),
                abc(Op::Move, 3, 2, 0),
                abc(Op::Call, 3, 0, 0),
                abc(Op::Ret, 3, 0, 0),
            ],
        )
    });
    let mut vm = new_vm(true);
    assert_eq!(run(&mut vm, img).ok(), Some(Value::int(35)));
}

#[test]
fn budget_yields_and_resumes() {
    let img = image(|_| {
        main_desc(
            2,
            vec![
                asbx(Op::LoadI, 0, 0),      // 0
                abc(Op::AddI, 0, 0, 1),     // 1
                abc(Op::NumLtI, 1, 0, 100), // 2
                asbx(Op::JmpTrue, 1, -3),   // 3 -> 1
                abc(Op::Ret, 0, 0, 0),      // 4
            ],
        )
    });
    let mut vm = new_vm(false);
    let idx = vm.load_image(leak(img)).ok().unwrap();
    vm.start_main(idx).unwrap();
    let mut h = TestHal { out: Vec::new() };
    let mut yields = 0;
    let v = loop {
        match vm.run(&mut h, 7) {
            Status::Yielded => yields += 1,
            Status::Done(v) => break v,
            _ => panic!("unexpected status"),
        }
    };
    assert_eq!(v, Value::int(100));
    assert!(yields > 10);
}

#[test]
fn unresolved_import_fails_cleanly() {
    let img = image(|b| {
        let g = b.add_global("&nope", 0).ok().unwrap();
        main_desc(1, vec![abx(Op::GetGlobal, 0, g), abc(Op::Ret, 0, 0, 0)])
    });
    let mut vm = new_vm(false);
    let e = vm.load_image(leak(img)).err().unwrap();
    assert!(e.render().contains("&nope"));
}

#[test]
fn many_images_share_the_last_segment() {
    let mut vm = new_vm(false);
    for i in 0..20 {
        let img = image(|b| {
            let s = b.add_str(if i % 2 == 0 { "even" } else { "odd" });
            let k = b.add_const(s).ok().unwrap();
            main_desc(1, vec![abx(Op::LoadK, 0, k), abc(Op::Ret, 0, 0, 0)])
        });
        let v = run(&mut vm, img).ok().unwrap();
        assert_eq!(vm.str_of(v), if i % 2 == 0 { "even" } else { "odd" });
    }
}

#[test]
fn hashes_grow_and_delete() {
    let mut vm = new_vm(false);
    let h = vm.new_hash(2).ok().unwrap();
    vm.define_global("%t", h);
    for i in 0..200 {
        let mut s = String::from("k");
        numfmt::push_i64(&mut s, i);
        let k = vm.new_str(&s).ok().unwrap();
        vm.req_roots.push(k);
        vm.hash_set(h, k, Value::int(i as i32)).ok().unwrap();
        vm.req_roots.pop();
    }
    assert_eq!(vm.hash_len(h), 200);
    assert_eq!(vm.hash_get(h, b"k123"), Some(Value::int(123)));
    assert_eq!(vm.hash_delete(h, b"k5"), Some(Value::int(5)));
    assert_eq!(vm.hash_get(h, b"k5"), None);
    assert_eq!(vm.hash_len(h), 199);
    vm.collect_garbage();
    assert_eq!(vm.hash_get(h, b"k199"), Some(Value::int(199)));
    vm.heap.verify().unwrap();
}

#[test]
fn gist_and_raku_formatting() {
    let mut vm = new_vm(false);
    let a = vm.new_str("a").ok().unwrap();
    vm.req_roots.push(a);
    let l = vm
        .new_list_from(crate::object::LF_ARRAY, &[Value::int(1), a])
        .ok()
        .unwrap();
    vm.req_roots.push(l);
    assert_eq!(vm.format(l, crate::fmt::Mode::Gist).ok().unwrap(), "[1 a]");
    assert_eq!(
        vm.format(l, crate::fmt::Mode::Raku).ok().unwrap(),
        "[1, \"a\"]"
    );
    assert_eq!(vm.format(l, crate::fmt::Mode::Str).ok().unwrap(), "1 a");
    let n = vm.new_num(0.1 + 0.2).ok().unwrap();
    assert_eq!(
        vm.format(n, crate::fmt::Mode::Gist).ok().unwrap(),
        "0.30000000000000004"
    );
    let t = vm.type_object(crate::Bt::Int);
    assert_eq!(vm.format(t, crate::fmt::Mode::Gist).ok().unwrap(), "(Int)");
}

#[test]
fn string_parsing_follows_raku() {
    use crate::ops::{parse_numeric, ParsedNum};
    assert!(matches!(parse_numeric(" 42 "), ParsedNum::Int(42)));
    assert!(matches!(parse_numeric("-0x1F"), ParsedNum::Int(-31)));
    assert!(matches!(parse_numeric("1_000"), ParsedNum::Int(1000)));
    assert!(matches!(parse_numeric("2.5"), ParsedNum::Num(f) if f == 2.5));
    assert!(matches!(parse_numeric("1e3"), ParsedNum::Num(f) if f == 1000.0));
    assert!(matches!(parse_numeric(""), ParsedNum::Int(0)));
    assert!(matches!(parse_numeric("abc"), ParsedNum::Bad(0)));
    assert!(matches!(parse_numeric("12x"), ParsedNum::Bad(2)));
    assert_eq!(crate::ops::str_succ("az"), "ba");
    assert_eq!(crate::ops::str_succ("zz"), "aaa");
    assert_eq!(crate::ops::str_succ("a9"), "b0");
    assert_eq!(crate::ops::str_succ("Zz"), "AAa");
}

#[test]
fn mutated_images_never_panic_the_vm() {
    // Mutate a valid image; whatever the verifier accepts must run (with a
    // step budget) without panicking.
    let base = recursion_image(20);
    let mut x: u32 = 0x1234_5678;
    let mut accepted = 0;
    for i in 0..3000 {
        let mut b = base.clone();
        for _ in 0..1 + (i % 3) {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let pos = 64 + (x as usize) % (b.len() - 64);
            b[pos] ^= 1 << (x % 8);
        }
        bytecode::image::reseal(&mut b);
        let mut vm = new_vm(i % 7 == 0);
        let Ok(idx) = vm.load_image(leak(b)) else {
            continue;
        };
        accepted += 1;
        if vm.start_main(idx).is_err() {
            continue;
        }
        let mut h = TestHal { out: Vec::new() };
        for _ in 0..50 {
            match vm.run(&mut h, 200) {
                Status::Yielded => continue,
                _ => break,
            }
        }
    }
    assert!(accepted > 0);
}

#[test]
fn jumps_stay_in_code() {
    // A backward jump over a whole loop and an exception table: checked by
    // the verifier, executed here.
    let img = image(|_| {
        main_desc(
            2,
            vec![
                asbx(Op::LoadI, 0, 3),
                abc(Op::AddI, 0, 0, (-1i8) as u8),
                abc(Op::NumGtI, 1, 0, 0),
                asbx(Op::JmpTrue, 1, -3),
                sax(Op::Jmp, 0),
                abc(Op::Ret, 0, 0, 0),
            ],
        )
    });
    let mut vm = new_vm(false);
    assert_eq!(run(&mut vm, img).ok(), Some(Value::int(0)));
}
