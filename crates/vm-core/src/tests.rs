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
        builtin_names: None,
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
    // (2^29) * 4 leaves the small range: a boxed Int (ADR 0011).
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
    let v = run(&mut vm, img).ok().unwrap();
    assert!(!v.is_small_int());
    assert_eq!(vm.int_of(v), Some(1 << 31));
    // (2^62) * 2 leaves i64 and throws.
    let img = image(|b| {
        let w = b.add_int(1 << 62);
        let k = b.add_const(w).ok().unwrap();
        main_desc(
            3,
            vec![
                abx(Op::LoadK, 0, k),
                asbx(Op::LoadI, 1, 2),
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
                builtin_names: None,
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
    // The i64 edges, decimal and radix (ADR 0011): -2**63 parses in both;
    // one past it is an overflow, never a rounded or saturated value.
    assert!(matches!(
        parse_numeric("-9223372036854775808"),
        ParsedNum::Int(i64::MIN)
    ));
    assert!(matches!(
        parse_numeric("-0x8000_0000_0000_0000"),
        ParsedNum::Int(i64::MIN)
    ));
    assert!(matches!(
        parse_numeric("0x7FFFFFFFFFFFFFFF"),
        ParsedNum::Int(i64::MAX)
    ));
    assert!(matches!(parse_numeric("-9223372036854775809"), ParsedNum::IntOverflow(f) if f < 0.0));
    assert!(matches!(parse_numeric("-0x8000000000000001"), ParsedNum::IntOverflow(f) if f < 0.0));
    assert!(matches!(parse_numeric("0x8000000000000000"), ParsedNum::IntOverflow(f) if f > 0.0));
    assert!(
        matches!(parse_numeric("0x1_0000_0000_0000_0000_0"), ParsedNum::IntOverflow(f) if f > 1e20)
    );
    assert!(
        matches!(parse_numeric("12345678901234567890"), ParsedNum::IntOverflow(f) if f > 1.2e19)
    );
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

// ---- coroutines and the scheduler (ADR 0008) ------------------------------------

#[test]
fn timers_fire_in_deadline_order_and_keep_promises() {
    use crate::coro::{ckind, state, KEPT, PLANNED};
    let mut vm = new_vm(true);
    let mut cs = Vec::new();
    for _ in 0..3 {
        let c = vm
            .new_coro(ckind::TASK, Value::EMPTY, Value::EMPTY, Value::EMPTY)
            .ok()
            .unwrap();
        vm.define_global("$keep", c);
        vm.set_coro_state(c, state::PARKED);
        cs.push(c);
    }
    let p = vm.new_promise(true).ok().unwrap();
    vm.define_global("$p", p);
    // Equal deadlines keep insertion order.
    assert!(vm.add_timer(300, cs[0]).is_ok());
    assert!(vm.add_timer(100, cs[1]).is_ok());
    assert!(vm.add_timer(300, cs[2]).is_ok());
    assert!(vm.add_timer(200, p).is_ok());
    assert_eq!(vm.next_deadline(), Some(100));
    vm.fire_timers(99);
    assert!(vm.dequeue().is_none());
    vm.fire_timers(250);
    assert_eq!(vm.promise_status(p), KEPT);
    assert_eq!(vm.promise_value(p), Value::TRUE);
    assert!(vm.dequeue().unwrap().same(cs[1]));
    assert!(vm.dequeue().is_none());
    assert_eq!(vm.next_deadline(), Some(300));
    vm.fire_timers(1000);
    assert!(vm.dequeue().unwrap().same(cs[0]));
    assert!(vm.dequeue().unwrap().same(cs[2]));
    assert_eq!(vm.next_deadline(), None);
    // Waiters wake in the order they started waiting.
    let q = vm.new_promise(false).ok().unwrap();
    vm.define_global("$q", q);
    vm.add_waiter(q, crate::coro::pw::WAITERS, cs[2]);
    vm.add_waiter(q, crate::coro::pw::WAITERS, cs[0]);
    assert_eq!(vm.promise_status(q), PLANNED);
    assert!(vm.promise_resolve(q, false, Value::int(5)).is_ok());
    assert!(vm.promise_resolve(q, false, Value::int(6)).is_err());
    assert!(vm.dequeue().unwrap().same(cs[2]));
    assert!(vm.dequeue().unwrap().same(cs[0]));
    assert!(vm.dequeue().is_none());
}

#[test]
fn lazy_lists_keep_their_capacity_in_the_buffer() {
    let mut vm = new_vm(true);
    let l = vm.new_list_cap(0, 4).ok().unwrap();
    vm.define_global("$l", l);
    for i in 0..3 {
        assert!(vm.list_push(l, Value::int(i)).is_ok());
    }
    let g = vm
        .new_coro(crate::coro::ckind::GEN, Value::EMPTY, Value::EMPTY, l)
        .ok()
        .unwrap();
    vm.make_list_lazy(l, g, false);
    assert!(vm.lazy_pending(l));
    assert_eq!(vm.list_cap(l), 4);
    assert!(vm.need_elems(l, 3).is_ok());
    assert!(matches!(vm.need_elems(l, 4), Err(crate::Ctl::Reify(_, 4))));
    // Growing a lazy list keeps the generator in word 2 (and alive).
    for i in 3..40 {
        assert!(vm.list_push(l, Value::int(i)).is_ok());
    }
    vm.collect_garbage();
    assert!(vm.lazy_gen(l).same(g));
    assert!(vm.list_cap(l) >= 40);
    vm.finish_lazy(l);
    assert!(!vm.lazy_pending(l));
    assert!(vm.list_cap(l) >= 40);
    assert_eq!(vm.list_len(l), 40);
    assert_eq!(vm.list_get(l, 39), Value::int(39));
}

#[test]
fn stealing_a_lazy_seq_leaves_it_consumed() {
    use crate::coro::{ckind, cw, state};
    use crate::object::{LF_SEQ, LF_STREAM};
    let mut vm = new_vm(true);
    let l = vm.new_list_cap(LF_SEQ, 4).ok().unwrap();
    vm.define_global("$l", l);
    let g = vm
        .new_coro(ckind::GEN, Value::EMPTY, Value::EMPTY, l)
        .ok()
        .unwrap();
    vm.set_coro_state(g, state::SUSPENDED);
    vm.make_list_lazy(l, g, true);
    // A cached Seq keeps its elements.
    vm.mark_cached(l);
    assert!(vm.steal_lazy(l, LF_STREAM).ok().unwrap().is_none());
    let r = l.heap_ref();
    let f = vm.heap.header(r).flags() & !crate::object::LF_CACHED;
    vm.heap.set_flags(r, f);
    // A busy generator is not taken over.
    vm.set_coro_state(g, state::RUNNING);
    assert!(vm.steal_lazy(l, LF_STREAM).ok().unwrap().is_none());
    vm.set_coro_state(g, state::SUSPENDED);
    let p = vm.steal_lazy(l, LF_STREAM).ok().unwrap().unwrap();
    vm.define_global("$p", p);
    vm.collect_garbage();
    assert!(vm.field(g, cw::TARGET).same(p));
    assert!(vm.lazy_gen(p).same(g));
    assert!(vm.is_lazy_list(p), ".is-lazy carries over");
    assert!(vm.seq_consumed(l));
    assert!(!vm.seq_consumed(p));
    // Reading the consumed Seq asks for elements, which the interpreter
    // refuses with X::Seq::Consumed; it cannot be taken over again.
    assert!(matches!(vm.need_elems(l, 1), Err(crate::Ctl::Reify(..))));
    assert!(vm.steal_lazy(l, LF_STREAM).ok().unwrap().is_none());
}

#[test]
fn yield_now_requeues_once() {
    use crate::coro::{ckind, state};
    let mut vm = new_vm(false);
    // Nothing else is ready: no yield.
    assert!(vm.yield_now().is_ok());
    let other = vm
        .new_coro(ckind::TASK, Value::EMPTY, Value::EMPTY, Value::EMPTY)
        .ok()
        .unwrap();
    vm.define_global("$o", other);
    vm.enqueue(other);
    assert!(matches!(vm.yield_now(), Err(crate::Ctl::Block)));
    let me = vm.coro;
    assert_eq!(vm.coro_state(me), state::READY);
    assert!(vm.dequeue().unwrap().same(other));
    assert!(vm.dequeue().unwrap().same(me));
    // The retry after the wake goes on.
    assert!(vm.yield_now().is_ok());
}

// ---- HAL event subscriptions (ADR 0009) ----------------------------------------------

/// A HAL with an event queue, two timers and pin listening, for the
/// subscription tests.
#[derive(Default)]
struct QueueHal {
    queue: alloc::collections::VecDeque<hal::Event>,
    dropped: u32,
    listening: Vec<(u16, u8)>,
    timers_running: Vec<u16>,
}

impl hal::Clock for QueueHal {
    fn now_us(&self) -> u64 {
        0
    }
}
impl hal::Pins for QueueHal {
    fn pin_listen(&mut self, pin: u16, edges: hal::Edges) -> Result<(), hal::HalError> {
        self.listening.retain(|p| p.0 != pin);
        self.listening.push((pin, edges.bits()));
        Ok(())
    }
}
impl hal::Timers for QueueHal {
    fn timer_slots(&self) -> u16 {
        2
    }
    fn timer_start(&mut self, id: u16, _d: u64, _p: u64) -> Result<(), hal::HalError> {
        self.timers_running.push(id);
        Ok(())
    }
    fn timer_cancel(&mut self, id: u16) -> Result<bool, hal::HalError> {
        let was = self.timers_running.contains(&id);
        self.timers_running.retain(|&t| t != id);
        Ok(was)
    }
}
impl hal::Uart for QueueHal {}
impl hal::Mmio for QueueHal {}
impl hal::Console for QueueHal {
    fn console_write(&mut self, _bytes: &[u8]) {}
}
impl hal::Events for QueueHal {
    fn poll_event(&mut self) -> Option<hal::Event> {
        self.queue.pop_front()
    }
    fn wait_for_event(&mut self, _deadline: Option<u64>) -> hal::Wake {
        hal::Wake::Exhausted
    }
    fn events_dropped(&self, _s: hal::SourceId) -> u32 {
        self.dropped
    }
}

impl QueueHal {
    fn edge(&mut self, pin: u16, rising: bool, t: u64) {
        let kind = if rising {
            hal::EventKind::PinRising
        } else {
            hal::EventKind::PinFalling
        };
        self.queue
            .push_back(hal::Event::new(hal::SourceId::pin(pin), kind, t));
    }
}

#[test]
fn subscriptions_buffer_wake_and_count_drops() {
    use crate::coro::{ckind, state};
    use crate::events::{EV_FALLING, EV_RISING, QUEUE};
    use hal::Edges;
    let mut vm = new_vm(true);
    let mut h = QueueHal::default();
    let fall = vm.subscribe_pin(&mut h, 15, Edges::FALLING).ok().unwrap();
    let both = vm.subscribe_pin(&mut h, 15, Edges::BOTH).ok().unwrap();
    assert_eq!(h.listening, vec![(15, 3)]);
    // A consumer parked on `fall`, as `__event-next` leaves it.
    let c = vm
        .new_coro(ckind::TASK, Value::EMPTY, Value::EMPTY, Value::EMPTY)
        .ok()
        .unwrap();
    vm.define_global("$c", c);
    vm.coro = c;
    assert!(matches!(vm.next_event(fall), Err(crate::Ctl::Block)));
    vm.coro = Value::EMPTY;
    vm.set_coro_state(c, state::PARKED);
    // Edges reach the subscriptions that want them, in order, and wake
    // the waiting consumer once.
    h.edge(15, false, 10);
    h.edge(15, true, 20);
    h.edge(16, false, 30);
    vm.poll_hal(&mut h);
    vm.collect_garbage();
    assert!(vm.dequeue().unwrap().same(c));
    assert!(vm.dequeue().is_none());
    assert_eq!(vm.next_event(fall).ok().unwrap(), Some((10, EV_FALLING)));
    assert_eq!(vm.next_event(both).ok().unwrap(), Some((10, EV_FALLING)));
    assert_eq!(vm.next_event(both).ok().unwrap(), Some((20, EV_RISING)));
    // A full buffer whose consumer is not about to run drops new events.
    vm.set_coro_state(c, state::PARKED);
    vm.set_field(fall, crate::events::sw::CONSUMER, c);
    for t in 0..(QUEUE as u64 + 3) {
        h.edge(15, false, 100 + t);
    }
    vm.poll_hal(&mut h);
    assert_eq!(vm.source_dropped(&h, hal::SourceId::pin(15)), 3 + 3);
    // Narrowing: closing `both` leaves the falling edges only.
    vm.unsubscribe(&mut h, both);
    assert_eq!(h.listening, vec![(15, 2)]);
    assert_eq!(vm.next_event(both).ok().unwrap(), None);
    // Closed subscriptions keep counting for `.dropped`.
    vm.unsubscribe(&mut h, fall);
    assert_eq!(h.listening, vec![(15, 0)]);
    assert_eq!(vm.source_dropped(&h, hal::SourceId::pin(15)), 6);
    assert!(!vm.has_subscriptions());
}

#[test]
fn the_drain_waits_for_a_ready_consumer() {
    use crate::coro::{ckind, state};
    use crate::events::QUEUE;
    let mut vm = new_vm(false);
    let mut h = QueueHal::default();
    let s = vm
        .subscribe_pin(&mut h, 3, hal::Edges::RISING)
        .ok()
        .unwrap();
    vm.define_global("$s", s);
    let c = vm
        .new_coro(ckind::TASK, Value::EMPTY, Value::EMPTY, Value::EMPTY)
        .ok()
        .unwrap();
    vm.define_global("$c", c);
    vm.set_field(s, crate::events::sw::CONSUMER, c);
    vm.set_field(s, crate::events::sw::WAITER, c);
    vm.set_coro_state(c, state::PARKED);
    for t in 0..(QUEUE as u64 * 2) {
        h.edge(3, true, t);
    }
    vm.poll_hal(&mut h);
    // The consumer is READY with a full buffer: the rest stays queued.
    assert_eq!(vm.coro_state(c), state::READY);
    assert_eq!(h.queue.len(), QUEUE);
    assert_eq!(vm.source_dropped(&h, hal::SourceId::pin(3)), 0);
    for t in 0..QUEUE as u64 {
        assert_eq!(vm.next_event(s).ok().unwrap().unwrap().0, t);
    }
    vm.poll_hal(&mut h);
    assert!(h.queue.is_empty());
    assert_eq!(vm.next_event(s).ok().unwrap().unwrap().0, QUEUE as u64);
}

#[test]
fn hal_timers_are_handed_out_and_returned() {
    let mut vm = new_vm(true);
    let mut h = QueueHal::default();
    let a = vm.subscribe_timer(&mut h, 0, 10).ok().unwrap().unwrap();
    vm.define_global("$a", a);
    let b = vm.subscribe_timer(&mut h, 0, 10).ok().unwrap().unwrap();
    vm.define_global("$b", b);
    // Only two slots: the third falls back to the scheduler (None).
    assert!(vm.subscribe_timer(&mut h, 0, 10).ok().unwrap().is_none());
    assert_eq!(h.timers_running, vec![0, 1]);
    h.queue.push_back(hal::Event::new(
        hal::SourceId::timer(1),
        hal::EventKind::TimerFired,
        5,
    ));
    vm.poll_hal(&mut h);
    assert_eq!(
        vm.next_event(b).ok().unwrap(),
        Some((5, crate::events::EV_TIMER))
    );
    assert!(matches!(vm.next_event(a), Err(crate::Ctl::Block)));
    vm.unsubscribe(&mut h, a);
    assert_eq!(h.timers_running, vec![1]);
    let c = vm.subscribe_timer(&mut h, 0, 10).ok().unwrap().unwrap();
    vm.define_global("$c", c);
    assert_eq!(h.timers_running, vec![1, 0]);
    // A reset drops every subscription; the next run releases them.
    vm.reset();
    assert!(!vm.has_subscriptions());
    vm.release_dead_subs(&mut h);
    assert!(h.timers_running.is_empty());
}

#[test]
fn gc_pauses_are_kept_in_microseconds_and_in_clock_ticks() {
    use core::sync::atomic::{AtomicU64, Ordering};
    // A clock of 20 ticks per µs (the QEMU port's 50 ns timer counts) that
    // advances 1,234 ticks per reading. Load and store only: no CAS.
    static TICKS: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        let t = TICKS.load(Ordering::Relaxed) + 1_234;
        TICKS.store(t, Ordering::Relaxed);
        t
    }
    let mut vm = new_vm(false);
    assert_eq!(vm.stats().max_pause_ticks, 0);
    vm.pause_clock = Some(crate::PauseClock {
        now,
        ticks_per_us: 20,
    });
    vm.collect_garbage();
    let s = vm.stats();
    // Four readings per collection (start, after the roots, after the
    // rescan, after the sweep): three phases of 1,234 ticks each.
    assert_eq!(s.max_pause_ticks, 3 * 1_234);
    // 3,702 ticks of 50 ns: 185 µs, not 3,702.
    assert_eq!(s.max_pause_us, 185);
    let g = vm.gc_times();
    let p = g.worst;
    assert_eq!((p.mark_ticks, p.rescan_ticks, p.sweep_ticks), (1_234, 1_234, 1_234));
    assert_eq!(g.max_mark_ticks, 2 * 1_234);
    assert_eq!((g.max_sweep_ticks, g.last_pause_ticks), (1_234, 3 * 1_234));
    assert_eq!(vm.ticks_to_us(g.max_mark_ticks.into()), 123);
    // A microsecond clock keeps both equal.
    vm.pause_clock = Some(crate::PauseClock::micros(now));
    vm.collect_garbage();
    assert_eq!(vm.stats().max_pause_us, 3 * 1_234);
}

#[test]
fn gc_trace_logs_collections_in_a_capped_fallible_ring() {
    use crate::{GcKind, TraceError, GC_TRACE_MAX};
    use core::sync::atomic::{AtomicU64, Ordering};
    static TICKS: AtomicU64 = AtomicU64::new(1_000);
    fn now() -> u64 {
        let t = TICKS.load(Ordering::Relaxed) + 10;
        TICKS.store(t, Ordering::Relaxed);
        t
    }
    let mut vm = new_vm(false);
    // No clock: refused.
    assert_eq!(vm.gc_trace_start(4, false), Err(TraceError::NoClock));
    vm.pause_clock = Some(crate::PauseClock::micros(now));
    assert_eq!(
        vm.gc_trace_start(GC_TRACE_MAX + 1, false),
        Err(TraceError::TooLong)
    );
    assert!(vm.gc_trace().is_none());
    vm.gc_trace_start(3, true).unwrap();
    vm.collect_garbage();
    vm.collect_as(GcKind::Alloc);
    let t = vm.gc_trace().unwrap();
    let e: Vec<_> = t.iter().collect();
    assert_eq!(e.len(), 2);
    assert!(!t.wrapped);
    // Relative to the trace's start (one reading), 30 ticks each.
    assert_eq!((e[0].start, e[0].end), (10, 40));
    assert_eq!(GcKind::from_code(e[0].kind), Some(GcKind::Explicit));
    assert_eq!(GcKind::from_code(e[1].kind), Some(GcKind::Alloc));
    assert!(e[1].start >= e[0].end);
    // Two more: the ring wraps, oldest first afterwards.
    vm.collect_garbage();
    vm.collect_garbage();
    let t = vm.gc_trace().unwrap();
    let e: Vec<_> = t.iter().collect();
    assert!(t.wrapped);
    assert_eq!(e.len(), 3);
    assert_eq!(GcKind::from_code(e[0].kind), Some(GcKind::Alloc));
    assert!(e.windows(2).all(|w| w[0].end <= w[1].start));
    // Allocations off the free lists were timed while the trace asked
    // for it (a 6-block string takes the first-fit search).
    assert!(vm.new_str(&"timed".repeat(16)).is_ok());
    assert!(vm.heap.stats().alloc_max_ticks > 0);
    // 0 stops it.
    vm.gc_trace_start(0, false).unwrap();
    assert!(vm.gc_trace().is_none());
}

/// The 64-bit Int operators against an `i128` reference at the boundaries
/// of the small range, 32 bits and `i64` (ADR 0011): every result that fits
/// `i64` is exact and canonical (small when it fits), everything else
/// throws `X::Numeric::Overflow` (never a panic or a silent wrap).
#[test]
fn int64_arith_matches_i128_reference() {
    use crate::ops::Arith;
    const EDGES: &[i64] = &[
        0,
        1,
        -1,
        2,
        -2,
        3,
        -7,
        (1 << 30) - 1,
        1 << 30,
        -(1 << 30),
        -(1 << 30) - 1,
        (1 << 31) - 1,
        1 << 31,
        -(1 << 31),
        1 << 32,
        -(1 << 32),
        0xFFFF_FFFF,
        1 << 62,
        -(1 << 62),
        i64::MAX - 1,
        i64::MAX,
        i64::MIN + 1,
        i64::MIN,
    ];
    fn floor_div(a: i128, b: i128) -> i128 {
        let q = a / b;
        if a % b != 0 && ((a < 0) != (b < 0)) {
            q - 1
        } else {
            q
        }
    }
    let ops: &[(Arith, fn(i128, i128) -> Option<i128>)] = &[
        (Arith::Add, |a, b| Some(a + b)),
        (Arith::Sub, |a, b| Some(a - b)),
        (Arith::Mul, |a, b| Some(a * b)),
        (Arith::IntDiv, |a, b| (b != 0).then(|| floor_div(a, b))),
        (Arith::Mod, |a, b| (b != 0).then(|| a - floor_div(a, b) * b)),
        (Arith::BitAnd, |a, b| Some(a & b)),
        (Arith::BitOr, |a, b| Some(a | b)),
        (Arith::BitXor, |a, b| Some(a ^ b)),
    ];
    let mut vm = new_vm(false);
    for &(op, reference) in ops {
        for &a in EDGES {
            for &b in EDGES {
                let mark = vm.heap.save();
                let x = vm.int_result(a).ok().unwrap();
                vm.heap.push(x.0);
                let y = vm.int_result(b).ok().unwrap();
                vm.heap.push(y.0);
                let r = vm.arith(op, x, y);
                vm.heap.restore(mark);
                match reference(a as i128, b as i128) {
                    None => {
                        let e = r.err().map(|c| match c {
                            crate::Ctl::Throw(e) => e,
                            _ => Value::NIL,
                        });
                        let e = e.unwrap();
                        assert_eq!(vm.class_name(vm.class_of(e)), "X::Numeric::DivideByZero");
                    }
                    Some(want) => match i64::try_from(want) {
                        Ok(want) => {
                            let v = r.ok().unwrap_or(Value::NIL);
                            assert_eq!(vm.int_of(v), Some(want), "{a} op {b}");
                            // Canonical: small exactly when it fits.
                            assert_eq!(v.is_small_int(), Value::try_int(want).is_some());
                        }
                        Err(_) => {
                            let Err(crate::Ctl::Throw(e)) = r else {
                                panic!("{a} op {b} did not throw");
                            };
                            assert_eq!(vm.class_name(vm.class_of(e)), "X::Numeric::Overflow");
                        }
                    },
                }
            }
        }
    }
    // Shifts and powers against the same reference.
    for &a in EDGES {
        for s in [0i64, 1, 2, 30, 31, 32, 62, 63, 64, 100] {
            let x = vm.int_result(a).ok().unwrap();
            let mark = vm.heap.save();
            vm.heap.push(x.0);
            let shl = vm.arith(Arith::Shl, x, Value::int(s as i32));
            let want = if s > 64 { None } else { Some((a as i128) << s) };
            match want.and_then(|w| i64::try_from(w).ok()) {
                Some(w) => assert_eq!(shl.ok().and_then(|v| vm.int_of(v)), Some(w), "{a} +< {s}"),
                None if a == 0 => assert_eq!(shl.ok().and_then(|v| vm.int_of(v)), Some(0)),
                None => assert!(shl.is_err(), "{a} +< {s}"),
            }
            let shr = vm.arith(Arith::Shr, x, Value::int(s as i32));
            let w = (a as i128) >> s.min(127);
            assert_eq!(
                shr.ok().and_then(|v| vm.int_of(v)),
                Some(w as i64),
                "{a} +> {s}"
            );
            let pow = vm.arith(Arith::Pow, x, Value::int(s as i32));
            let mut want: Option<i128> = Some(1);
            for _ in 0..s {
                want = want
                    .and_then(|w| w.checked_mul(a as i128))
                    .filter(|w| i64::try_from(*w).is_ok());
            }
            match want.and_then(|w| i64::try_from(w).ok()) {
                Some(w) => assert_eq!(pow.ok().and_then(|v| vm.int_of(v)), Some(w), "{a} ** {s}"),
                None => assert!(pow.is_err(), "{a} ** {s}"),
            }
            vm.heap.restore(mark);
        }
        // Negation and succ/pred.
        let x = vm.int_result(a).ok().unwrap();
        let mark = vm.heap.save();
        vm.heap.push(x.0);
        let n = vm.negate(x);
        match a.checked_neg() {
            Some(w) => assert_eq!(n.ok().and_then(|v| vm.int_of(v)), Some(w)),
            None => assert!(n.is_err()),
        }
        let s = vm.succ(x);
        match a.checked_add(1) {
            Some(w) => assert_eq!(s.ok().and_then(|v| vm.int_of(v)), Some(w)),
            None => assert!(s.is_err()),
        }
        vm.heap.restore(mark);
    }
}

/// `NCOERCE` wraps in place and refuses what a native cannot hold;
/// `MMIOREAD` refuses invocants that are not MMIO objects and reports the
/// HAL's answer (the test HAL has no MMIO) as an `X::MMIO` (ADR 0011).
#[test]
fn ncoerce_and_mmio_opcodes() {
    use bytecode::op::{ext, native, MMIO_SIGNED};
    let coerce = |v: i16, code: u8| {
        image(|b| {
            let n = b.add_str("$x");
            let kn = b.add_const(n).ok().unwrap();
            main_desc(
                1,
                vec![
                    asbx(Op::LoadI, 0, v),
                    abc(Op::NCoerce, 0, code, 0),
                    ext(kn, 0),
                    abc(Op::Ret, 0, 0, 0),
                ],
            )
        })
    };
    let mut vm = new_vm(false);
    assert_eq!(
        run(&mut vm, coerce(300, native::UINT8)).ok(),
        Some(Value::int(44))
    );
    assert_eq!(
        run(&mut vm, coerce(-1, native::UINT16)).ok(),
        Some(Value::int(65535))
    );
    assert_eq!(
        run(&mut vm, coerce(200, native::INT8)).ok(),
        Some(Value::int(-56))
    );
    let v = run(&mut vm, coerce(-1, native::UINT32)).ok().unwrap();
    assert_eq!(vm.int_of(v), Some(0xFFFF_FFFF), "boxed");
    // An Int into a num native.
    let e = run(&mut vm, coerce(1, native::NUM32)).err().unwrap();
    assert_eq!(vm.class_name(vm.class_of(e)), "X::TypeCheck::Assignment");
    assert!(vm
        .builtin_message(e)
        .contains("to $x; expected num32 but got Int"));
    // Nil into an integer native: Rakudo's message.
    let img = image(|b| {
        let n = b.add_str("$x");
        let kn = b.add_const(n).ok().unwrap();
        main_desc(
            1,
            vec![
                abc(Op::LoadNil, 0, 0, 0),
                abc(Op::NCoerce, 0, native::UINT8, 0),
                ext(kn, 0),
                abc(Op::Ret, 0, 0, 0),
            ],
        )
    });
    let e = run(&mut vm, img).err().unwrap();
    assert_eq!(
        vm.builtin_message(e),
        "Cannot unbox a type object (Nil) to an unsigned int."
    );

    // MMIOREAD on an Int: not an MMIO object.
    let read = |load: u32| {
        image(|b| {
            let n = b.add_str("SIO.cpuid");
            let kn = b.add_const(n).ok().unwrap();
            main_desc(
                2,
                vec![
                    load,
                    abc(Op::MmioRead, 1, 0, MMIO_SIGNED),
                    ext(kn, 4),
                    abc(Op::Ret, 1, 0, 0),
                ],
            )
        })
    };
    let e = run(&mut vm, read(asbx(Op::LoadI, 0, 7))).err().unwrap();
    assert_eq!(vm.class_name(vm.class_of(e)), "X::MMIO");
    assert_eq!(
        vm.builtin_message(e),
        "Cannot read SIO.cpuid: the invocant is an Int, not an MMIO class or instance"
    );
}

/// ADR 0014 D7: a failed link names the image's `?abi` and the VM's; an
/// image without `?abi`, or compiled for exactly this VM, gets no note.
/// `?mmio` images load only on their chip (or a VM that knows none).
#[test]
fn abi_note_and_mmio_chip_at_load() {
    use bytecode::meta::Abi;
    let img = |meta: &[&str]| {
        image(|b| {
            for m in meta {
                b.add_global(m, bytecode::image::global::DEFINE)
                    .ok()
                    .unwrap();
            }
            let g = b.add_global("&nope", 0).ok().unwrap();
            main_desc(1, vec![abx(Op::GetGlobal, 0, g), abc(Op::Ret, 0, 0, 0)])
        })
    };
    let mut vm = new_vm(false);
    let plain = vm.load_image(leak(img(&[]))).err().unwrap().render();
    assert!(
        plain.ends_with("which no loaded image or builtin provides"),
        "{plain}"
    );
    let tagged = leak(img(&["?abi 5c491a8e 77aa0e13"]));
    let m = vm.load_image(tagged).err().unwrap().render();
    assert!(
        m.ends_with("provides (compiled for builtins 5c491a8e and prelude 77aa0e13: recompile it)"),
        "{m}"
    );
    let ours = Some(Abi {
        build_id: 0x0d1e_2f3a,
        prelude_crc: 0x77aa_0e13,
    });
    let m = vm
        .load_image(tagged)
        .err()
        .unwrap()
        .render_for(ours, "this firmware");
    assert!(
        m.ends_with("(compiled for builtins 5c491a8e and prelude 77aa0e13; this firmware has 0d1e2f3a and 77aa0e13: recompile it)"),
        "{m}"
    );
    let same = Some(Abi {
        build_id: 0x5c49_1a8e,
        prelude_crc: 0x77aa_0e13,
    });
    let m = vm
        .load_image(tagged)
        .err()
        .unwrap()
        .render_for(same, "this firmware");
    assert!(m.ends_with("provides"), "{m}");

    let chip = |c: &str| {
        let t = alloc::format!("?mmio {c}");
        leak(image(|b| {
            b.add_global(&t, bytecode::image::global::DEFINE)
                .ok()
                .unwrap();
            main_desc(1, vec![abc(Op::Ret, 0, 0, 0)])
        }))
    };
    // A VM that knows no chip loads it.
    assert!(vm.load_image(chip("rp2040")).is_ok());
    static PICO: crate::BoardIdentity = crate::BoardIdentity {
        chip: "rp2040",
        ..crate::BoardIdentity::UNKNOWN
    };
    vm.board = &PICO;
    assert!(vm.load_image(chip("rp2040")).is_ok());
    let m = vm.load_image(chip("rp2350")).err().unwrap().render();
    assert_eq!(
        m,
        "this program uses the registers of the rp2350 (compiled for it); this board is an rp2040"
    );
}

/// ADR 0015 D6: every opcode the `allocates` column calls `Never` runs
/// with the heap locked (frames allowed), for the operand types listed
/// here: Int, Num, Str, Bool, Nil, a box, an Array, a Hash, an instance
/// and a type object. The program is straight-line; it is stepped one
/// instruction at a time, and the heap is locked for the steps under test.
#[test]
fn never_opcodes_run_with_the_heap_locked() {
    use crate::class::cw;
    use crate::object::{kind, LF_ARRAY};
    use bytecode::op::{ext, sax, Allocates};

    let mut vm = new_vm(false);
    // An instance with one attribute, and a type object, as globals.
    let tname = vm.new_str("T").ok().unwrap();
    let cls = vm.new_class(tname, -1, 0).ok().unwrap();
    vm.define_global("T", cls);
    let an = vm.new_str("$!x").ok().unwrap();
    let d = vm.new_list_from(LF_ARRAY, &[an]).ok().unwrap();
    let attrs = vm.field(cls, cw::ATTRS);
    vm.list_push(attrs, d).ok().unwrap();
    vm.compose(cls).ok().unwrap();
    let obj = vm.new_instance(cls).ok().unwrap();
    vm.define_global("obj", obj);
    vm.define_global("x", Value::int(1));
    let int_type = vm.type_object(crate::Bt::Int);
    vm.define_global("Int", int_type);

    // (word(s), locked?, name)
    let mut steps: Vec<(Vec<u32>, bool, &'static str)> = Vec::new();
    let mut tested: Vec<Op> = Vec::new();
    let img = image(|b| {
        let k_num = {
            let v = b.add_num(2.5);
            b.add_const(v).ok().unwrap()
        };
        let k_neg = {
            let v = b.add_num(-1.0);
            b.add_const(v).ok().unwrap()
        };
        let k_s1 = {
            let v = b.add_str("abc");
            b.add_const(v).ok().unwrap()
        };
        let k_s2 = {
            let v = b.add_str("abd");
            b.add_const(v).ok().unwrap()
        };
        let k_attr = {
            let v = b.add_str("$!x");
            b.add_const(v).ok().unwrap()
        };
        let k_p = {
            let v = b.add_str("p");
            b.add_const(v).ok().unwrap()
        };
        let cache = b.add_caches(3).ok().unwrap();
        let g_obj = b.add_global("obj", 0).ok().unwrap();
        let g_int = b.add_global("Int", 0).ok().unwrap();
        let g_x = b.add_global("x", 0).ok().unwrap();
        let set = |steps: &mut Vec<(Vec<u32>, bool, &'static str)>, w: Vec<u32>| {
            steps.push((w, false, "setup"));
        };
        // r1, r2 Int; r3, r4 Num; r5, r6 Str; r7 True; r8 Nil; r9 box;
        // r10 Array; r11 instance; r12 Int type; r13 Hash; r14 Pair.
        set(&mut steps, vec![asbx(Op::LoadI, 1, 5)]);
        set(&mut steps, vec![asbx(Op::LoadI, 2, 7)]);
        set(&mut steps, vec![abx(Op::LoadK, 3, k_num)]);
        set(&mut steps, vec![abx(Op::LoadK, 4, k_neg)]);
        set(&mut steps, vec![abx(Op::LoadK, 5, k_s1)]);
        set(&mut steps, vec![abx(Op::LoadK, 6, k_s2)]);
        set(&mut steps, vec![abc(Op::LoadBool, 7, 1, 0)]);
        set(&mut steps, vec![abc(Op::LoadNil, 8, 0, 0)]);
        set(&mut steps, vec![abc(Op::NewBox, 9, 1, 0)]);
        set(&mut steps, vec![abc(Op::NewArray, 10, 1, 2)]);
        set(&mut steps, vec![abx(Op::GetGlobal, 11, g_obj)]);
        set(&mut steps, vec![abx(Op::GetGlobal, 12, g_int)]);
        set(&mut steps, vec![abc(Op::NewHash, 13, 5, 2)]);
        set(&mut steps, vec![abc(Op::NewPair, 14, 5, 1)]);
        let mut t = |steps: &mut Vec<(Vec<u32>, bool, &'static str)>, op: Op, w: Vec<u32>| {
            tested.push(op);
            steps.push((w, true, op.name()));
        };
        t(&mut steps, Op::Nop, vec![abc(Op::Nop, 0, 0, 0)]);
        t(&mut steps, Op::Move, vec![abc(Op::Move, 0, 10, 0)]);
        t(&mut steps, Op::LoadK, vec![abx(Op::LoadK, 0, k_num)]);
        t(&mut steps, Op::LoadK, vec![abx(Op::LoadK, 0, k_s1)]);
        t(&mut steps, Op::LoadI, vec![asbx(Op::LoadI, 0, -3)]);
        t(&mut steps, Op::LoadNil, vec![abc(Op::LoadNil, 0, 0, 0)]);
        t(&mut steps, Op::LoadBool, vec![abc(Op::LoadBool, 0, 0, 0)]);
        t(&mut steps, Op::LoadEmpty, vec![abc(Op::LoadEmpty, 0, 0, 0)]);
        t(&mut steps, Op::GetGlobal, vec![abx(Op::GetGlobal, 0, g_x)]);
        t(&mut steps, Op::SetGlobal, vec![abx(Op::SetGlobal, 1, g_x)]);
        t(&mut steps, Op::GetBox, vec![abc(Op::GetBox, 0, 9, 0)]);
        t(&mut steps, Op::SetBox, vec![abc(Op::SetBox, 9, 2, 0)]);
        // Binary operators on Int/Int, Num/Num, Int/Num, Str/Str.
        let pairs = [(1u8, 2u8), (3, 4), (1, 3), (5, 6)];
        let numeric = [
            Op::NumEq,
            Op::NumNe,
            Op::NumLt,
            Op::NumLe,
            Op::NumGt,
            Op::NumGe,
            Op::Min,
            Op::Max,
            Op::Cmp,
            Op::NumCmp,
            Op::Eqv,
            Op::Ident,
            Op::Before,
            Op::After,
        ];
        for op in numeric {
            for (x, y) in pairs.iter().take(3) {
                t(&mut steps, op, vec![abc(op, 0, *x, *y)]);
            }
        }
        let strings = [
            Op::StrEq,
            Op::StrNe,
            Op::StrLt,
            Op::StrLe,
            Op::StrGt,
            Op::StrGe,
            Op::Leg,
            Op::Cmp,
            Op::Eqv,
            Op::Ident,
            Op::Min,
            Op::Max,
            Op::Before,
            Op::After,
        ];
        for op in strings {
            t(&mut steps, op, vec![abc(op, 0, 5, 6)]);
        }
        // Smartmatch against a type object and a value.
        t(&mut steps, Op::Smatch, vec![abc(Op::Smatch, 0, 1, 12)]);
        t(&mut steps, Op::Smatch, vec![abc(Op::Smatch, 0, 1, 2)]);
        t(&mut steps, Op::Smatch, vec![abc(Op::Smatch, 0, 5, 6)]);
        for v in [1u8, 3, 5, 7, 8, 10, 13] {
            t(&mut steps, Op::Not, vec![abc(Op::Not, 0, v, 0)]);
            t(&mut steps, Op::ToBool, vec![abc(Op::ToBool, 0, v, 0)]);
            t(&mut steps, Op::Defined, vec![abc(Op::Defined, 0, v, 0)]);
            t(&mut steps, Op::Item, vec![abc(Op::Item, 0, v, 0)]);
        }
        for op in [
            Op::NumEqI,
            Op::NumNeI,
            Op::NumLtI,
            Op::NumLeI,
            Op::NumGtI,
            Op::NumGeI,
        ] {
            t(&mut steps, op, vec![abc(op, 0, 1, 3)]);
            t(&mut steps, op, vec![abc(op, 0, 3, 3)]);
        }
        // Jumps to the next instruction.
        t(&mut steps, Op::Jmp, vec![sax(Op::Jmp, 0)]);
        for op in [
            Op::JmpTrue,
            Op::JmpFalse,
            Op::JmpDef,
            Op::JmpNotDef,
            Op::JmpEmpty,
            Op::JmpNotEmpty,
        ] {
            t(&mut steps, op, vec![asbx(op, 7, 0)]);
            t(&mut steps, op, vec![asbx(op, 8, 0)]);
        }
        t(
            &mut steps,
            Op::TypeCheck,
            vec![abc(Op::TypeCheck, 1, 12, 0), ext(k_p, 0)],
        );
        t(
            &mut steps,
            Op::GetAttr,
            vec![abc(Op::GetAttr, 0, 11, 0), ext(k_attr, cache)],
        );
        t(
            &mut steps,
            Op::SetAttr,
            vec![abc(Op::SetAttr, 11, 1, 0), ext(k_attr, cache + 1)],
        );
        t(
            &mut steps,
            Op::GetAttr,
            vec![abc(Op::GetAttr, 0, 11, 0), ext(k_attr, cache + 2)],
        );
        t(
            &mut steps,
            Op::ItemAssign,
            vec![abc(Op::ItemAssign, 0, 1, 0)],
        );
        t(
            &mut steps,
            Op::ItemAssign,
            vec![abc(Op::ItemAssign, 0, 8, 0)],
        );
        t(
            &mut steps,
            Op::TypeAssign,
            vec![abc(Op::TypeAssign, 1, 12, 0), ext(k_p, 0)],
        );
        t(
            &mut steps,
            Op::RwParam,
            vec![abc(Op::RwParam, 9, 9, 0), ext(k_p, 0)],
        );
        // A closure (made unlocked) whose body reads its upvalues and
        // state: GETUPVAL, GETUPBOX, SETUPBOX, SETSTATE, GETSTATE, RET.
        let child = CodeDesc {
            nregs: 3,
            flags: code::F_SIMPLE,
            upvals: vec![1, 9],
            nstates: 1,
            code: vec![
                abc(Op::GetUpval, 0, 0, 0),
                abc(Op::GetUpBox, 1, 1, 0),
                abc(Op::SetUpBox, 0, 1, 0),
                abc(Op::SetState, 1, 0, 0),
                abc(Op::GetState, 2, 0, 0),
                abc(Op::Ret, 2, 0, 0),
            ],
            ..Default::default()
        };
        // A routine with an argument object (not F_SIMPLE), called with one
        // positional: the argument-binding prologue.
        let binder = CodeDesc {
            nregs: 4,
            flags: code::F_ROUTINE,
            code: vec![
                abc(Op::ArgCheck, 0, 255, 1),
                abc(Op::ArgPos, 1, 0, 0),
                abc(Op::ArgPos, 2, 3, 0),
                abx(Op::ArgNamed, 2, k_p),
                abx(Op::GetGlobal, 3, g_int),
                abc(Op::TypeCheck, 1, 3, 0),
                ext(k_p, 0),
                abc(Op::Ret, 1, 0, 0),
            ],
            ..Default::default()
        };
        let c = b.add_code(&child).ok().unwrap();
        let kc = b.add_const(c).ok().unwrap();
        let c2 = b.add_code(&binder).ok().unwrap();
        let kc2 = b.add_const(c2).ok().unwrap();
        let mut main_code: Vec<u32> = steps.iter().flat_map(|s| s.0.clone()).collect();
        let tail = [
            abx(Op::Closure, 15, kc),
            abc(Op::Call, 15, 0, 0),
            abx(Op::LoadK, 16, kc2),
            abc(Op::Move, 17, 1, 0),
            abc(Op::Call, 16, 1, 0),
            abc(Op::Ret, 1, 0, 0),
        ];
        main_code.extend_from_slice(&tail);
        set(&mut steps, vec![]); // CLOSURE
        set(&mut steps, vec![]); // CALL
        for w in &child.code {
            t(
                &mut steps,
                Op::from_u8(bytecode::op::op_byte(*w)).unwrap(),
                vec![],
            );
        }
        set(&mut steps, vec![]); // LOADK
        set(&mut steps, vec![]); // MOVE
        set(&mut steps, vec![]); // CALL
        for w in &binder.code {
            if let Some(op) = Op::from_u8(bytecode::op::op_byte(*w)) {
                if *w != ext(k_p, 0) {
                    t(&mut steps, op, vec![]);
                }
            }
        }
        t(&mut steps, Op::Ret, vec![]);
        CodeDesc {
            nregs: 20,
            flags: code::F_MAIN | code::F_ROUTINE,
            code: main_code,
            ..Default::default()
        }
    });
    // Every Never opcode is covered.
    for &op in Op::ALL {
        if op.allocates() == Allocates::Never {
            assert!(tested.contains(&op), "{} is not tested", op.name());
        } else {
            assert!(!tested.contains(&op), "{} is not Never", op.name());
        }
    }
    let idx = match vm.load_image(leak(img)) {
        Ok(i) => i,
        Err(e) => panic!("load: {}", e.render()),
    };
    vm.start_main(idx).ok().unwrap();
    let mut h = TestHal { out: Vec::new() };
    let n = steps.len();
    for (i, (_, locked, name)) in steps.iter().enumerate() {
        if *locked {
            vm.heap.lock(Some(kind::FRAME));
        }
        let allocs = vm.heap.stats().allocs;
        let st = vm.run(&mut h, 1);
        vm.heap.unlock();
        match st {
            Status::Yielded => {}
            Status::Done(v) if i + 1 == n => assert_eq!(v, Value::int(5)),
            Status::Error(e) => panic!("step {i} ({name}) failed: {}", vm.builtin_message(e)),
            _ => panic!("step {i} ({name}): unexpected status"),
        }
        if *locked {
            assert_eq!(
                vm.heap.stats().allocs,
                allocs,
                "step {i} ({name}) allocated"
            );
        }
    }
    vm.heap.verify().ok().unwrap();
}

// ---- image containers (ADR 0016 D3) -----------------------------------------

/// An image whose constants are: 0 `(1, $(2, 3), "x", 2.5e0, 2**40, Nil)`,
/// 1 `(7, 8).Seq`, 2 a Map with keys inserted `b, a, c` (`a` a Pair `0 =>
/// $()`), 3 the Pair `led => 25`, 4 an Array-flagged list `[1, <hole>]`.
fn container_image() -> Vec<u8> {
    use bytecode::image::{imm, list, small_int, REF_I};
    image(|b| {
        // Children first (ADR 0016 D2 as amended).
        let inner = b.begin_list(2, 0).ok().unwrap();
        let outer = b.begin_list(6, 0).ok().unwrap();
        b.set_slot(inner, 0, small_int(2)).ok().unwrap();
        b.set_slot(inner, 1, small_int(3)).ok().unwrap();
        let x = b.add_str("x");
        let n = b.add_num(2.5);
        let big = b.add_int(1 << 40);
        for (i, w) in [small_int(1), inner | REF_I, x, n, big, imm::NIL]
            .into_iter()
            .enumerate()
        {
            b.set_slot(outer, i, w).ok().unwrap();
        }
        let seq = b.begin_list(2, list::SEQ).ok().unwrap();
        b.set_slot(seq, 0, small_int(7)).ok().unwrap();
        b.set_slot(seq, 1, small_int(8)).ok().unwrap();
        let empty = b.begin_list(0, 0).ok().unwrap();
        let p0 = b.add_pair(small_int(0), empty | REF_I).ok().unwrap();
        let m = b.begin_map(3, 0).ok().unwrap();
        for (i, (k, v)) in [("b", small_int(1)), ("a", p0), ("c", imm::FALSE)]
            .into_iter()
            .enumerate()
        {
            let k = b.add_str(k);
            b.set_slot(m, 2 * i, k).ok().unwrap();
            b.set_slot(m, 2 * i + 1, v).ok().unwrap();
        }
        let led = b.add_str("led");
        let p = b.add_pair(led, small_int(25)).ok().unwrap();
        let arr = b.begin_list(2, list::ARRAY).ok().unwrap();
        b.set_slot(arr, 0, small_int(1)).ok().unwrap();
        for w in [outer, seq, m, p, arr] {
            b.add_const(w).ok().unwrap();
        }
        main_desc(1, vec![abc(Op::LoadNil, 0, 0, 0), abc(Op::Ret, 0, 0, 0)])
    })
}

/// A VM with a plain first image (segment 0 refuses containers) and the
/// container image loaded at `seg_images` more images in (7 or more puts it
/// in the shared segment 7, at a virtual base).
fn vm_with_containers(extra: usize) -> (Vm, usize) {
    let mut vm = new_vm(false);
    for _ in 0..1 + extra {
        let plain = image(|b| {
            let s = b.add_str("plain");
            let k = b.add_const(s).ok().unwrap();
            main_desc(1, vec![abx(Op::LoadK, 0, k), abc(Op::Ret, 0, 0, 0)])
        });
        vm.load_image(leak(plain)).ok().unwrap();
    }
    let idx = vm.load_image(leak(container_image())).ok().unwrap();
    (vm, idx)
}

fn gist(vm: &mut Vm, v: Value) -> String {
    vm.format(v, crate::fmt::Mode::Gist).ok().unwrap()
}

fn raku(vm: &mut Vm, v: Value) -> String {
    vm.format(v, crate::fmt::Mode::Raku).ok().unwrap()
}

#[test]
fn image_containers_read_in_place() {
    use crate::object::{kind, LF_SEQ};
    for extra in [0, 8] {
        let (mut vm, idx) = vm_with_containers(extra);
        let outer = vm.image_const(idx, 0);
        let seq = vm.image_const(idx, 1);
        let m = vm.image_const(idx, 2);
        let p = vm.image_const(idx, 3);
        let arr = vm.image_const(idx, 4);
        assert!(outer.is_image_container() && !outer.is_heap());
        assert_eq!(outer.image_seg(), if extra == 0 { 1 } else { 7 });
        // kind_of answers the heap kinds.
        assert_eq!(vm.kind_of(outer), kind::LIST);
        assert_eq!(vm.kind_of(m), kind::HASH);
        assert_eq!(vm.kind_of(p), kind::PAIR);
        assert!(vm.is_list(outer) && vm.is_hash(m) && vm.is_map(m));
        assert!(!vm.is_array(outer) && !vm.is_array(arr));
        assert!(!vm.lazy_pending(outer) && !vm.is_lazy_list(outer));
        // An image string is not a container.
        let x = vm.list_get(outer, 2);
        assert!(x.is_image() && !x.is_image_container());
        assert_eq!(vm.kind_of(x), 0);
        assert_eq!(vm.str_of(x), "x");
        // Elements: rebased, itemized where stored so.
        assert_eq!(vm.list_len(outer), 6);
        assert_eq!(vm.list_cap(outer), 6);
        assert_eq!(vm.list_get(outer, 0), Value::int(1));
        let inner = vm.list_get(outer, 1);
        assert!(inner.is_itemized() && inner.is_image_container());
        assert!(!inner.decont().is_itemized());
        assert_eq!(
            vm.list_items(inner.decont()),
            vec![Value::int(2), Value::int(3)]
        );
        assert_eq!(vm.num_of(vm.list_get(outer, 3)), Some(2.5));
        assert_eq!(vm.int_of(vm.list_get(outer, 4)), Some(1 << 40));
        assert_eq!(vm.list_get(outer, 5), Value::NIL);
        assert_eq!(vm.list_get(outer, 6), Value::EMPTY);
        // Flags: SEQ, never ARRAY.
        assert_eq!(vm.list_flags(seq), LF_SEQ);
        assert_eq!(vm.list_flags(outer), 0);
        assert_eq!(vm.list_flags(arr), 0);
        assert_eq!(vm.list_get(arr, 1), Value::EMPTY);
        // Classes.
        let cls = |vm: &Vm, v: Value| String::from(vm.class_name(vm.class_of(v)));
        assert_eq!(cls(&vm, outer), "List");
        assert_eq!(cls(&vm, inner), "List");
        assert_eq!(cls(&vm, seq), "Seq");
        assert_eq!(cls(&vm, m), "Map");
        assert_eq!(cls(&vm, p), "Pair");
        assert_eq!(cls(&vm, arr), "List");
        // Itemizing: containers take I, strings do not.
        assert!(outer.itemized().is_itemized());
        assert!(outer.itemized().same(outer));
        assert_eq!(outer.itemized().decont(), outer);
        assert_eq!(x.itemized(), x);
        assert_eq!(x.decont(), x);
        // Maps: insertion order, lookup through the index.
        assert_eq!(vm.hash_len(m), 3);
        assert_eq!(vm.hash_used(m), 3);
        let keys: Vec<String> = (0..3)
            .map(|i| String::from(vm.str_of(vm.hash_slot(m, i).0)))
            .collect();
        assert_eq!(keys, ["b", "a", "c"]);
        assert_eq!(vm.hash_get(m, b"b"), Some(Value::int(1)));
        assert_eq!(vm.hash_get(m, b"c"), Some(Value::FALSE));
        assert!(vm.hash_exists(m, b"a") && !vm.hash_exists(m, b"z"));
        let pa = vm.hash_get(m, b"a").unwrap();
        assert_eq!(vm.kind_of(pa), kind::PAIR);
        assert_eq!(vm.pair_key(pa), Value::int(0));
        assert!(vm.pair_value(pa).is_itemized());
        // Pairs.
        assert_eq!(vm.str_of(vm.pair_key(p)), "led");
        assert_eq!(vm.pair_value(p), Value::int(25));
        // Printing as the heap forms do.
        assert_eq!(gist(&mut vm, outer), "(1 (2 3) x 2.5 1099511627776 Nil)");
        assert_eq!(raku(&mut vm, seq), "(7, 8).Seq");
        assert_eq!(gist(&mut vm, p), "led => 25");
        assert_eq!(
            gist(&mut vm, m),
            "Map.new((a => 0 => (), b => 1, c => False))"
        );
        // The heap List with the same elements is eqv, not ===.
        let items = vm.list_items(outer);
        let heap = vm.new_list_from(0, &items).ok().unwrap();
        vm.req_roots.push(heap);
        assert_eq!(gist(&mut vm, heap), gist(&mut vm, outer));
        assert!(vm.eqv(heap, outer).ok().unwrap());
        assert!(!heap.same(outer));
        assert!(vm.eqv(outer, vm.image_const(idx, 0)).ok().unwrap());
        // Collections leave image values alone.
        vm.collect_garbage();
        vm.heap.verify().ok().unwrap();
        vm.req_roots.pop();
    }
}

#[test]
fn image_containers_refuse_writes() {
    let (mut vm, idx) = vm_with_containers(0);
    let outer = vm.image_const(idx, 0);
    let m = vm.image_const(idx, 2);
    let msg = |vm: &mut Vm, c: crate::Ctl| match c {
        crate::Ctl::Throw(e) => vm.builtin_message(e),
        _ => String::from("<not a throw>"),
    };
    let e = vm.list_push(outer, Value::int(9)).err().unwrap();
    assert_eq!(
        msg(&mut vm, e),
        "Cannot modify an immutable List ((1 (2 3) x 2.5 10995...)"
    );
    let e = vm.list_reserve(outer, 100).err().unwrap();
    assert!(msg(&mut vm, e).starts_with("Cannot modify an immutable List"));
    let e = vm.list_set_len(outer, 1, Value::NIL).err().unwrap();
    assert!(msg(&mut vm, e).starts_with("Cannot modify an immutable List"));
    let k = vm.new_str("d").ok().unwrap();
    let e = vm.hash_set(m, k, Value::int(1)).err().unwrap();
    assert_eq!(msg(&mut vm, e), "Cannot add key 'd' to an immutable Map");
    let k = vm.new_str("a").ok().unwrap();
    let e = vm.hash_set(m, k, Value::int(1)).err().unwrap();
    assert_eq!(msg(&mut vm, e), "Cannot change key 'a' in an immutable Map");
}

#[test]
#[should_panic(expected = "not a heap object")]
fn image_containers_assert_in_infallible_writers() {
    let (mut vm, idx) = vm_with_containers(0);
    let outer = vm.image_const(idx, 0);
    vm.list_set_raw(outer, 0, Value::int(5));
}

#[test]
#[should_panic(expected = "not a heap object")]
fn image_maps_assert_in_delete() {
    let (mut vm, idx) = vm_with_containers(0);
    let m = vm.image_const(idx, 2);
    vm.hash_delete(m, b"a");
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "is_heap")]
fn heap_ref_asserts_on_image_values() {
    let (vm, idx) = vm_with_containers(0);
    let outer = vm.image_const(idx, 0);
    let _ = vm.field(outer, 1);
}

#[test]
fn segment_zero_refuses_containers() {
    let mut vm = new_vm(false);
    let e = vm.load_image(leak(container_image())).err().unwrap();
    assert!(
        e.render().contains("must not hold container constants"),
        "{}",
        e.render()
    );
}

// ---- the compile-time value writer (ADR 0016 D7) ------------------------------

/// Finishes `b` with the constant `word` (and a main that returns Nil) and
/// loads it into `vm`; returns the loaded constant.
fn load_written(vm: &mut Vm, mut b: ImageBuilder, word: u32) -> Value {
    b.add_const(word).ok().unwrap();
    let m = b
        .add_code(&main_desc(1, vec![abc(Op::LoadNil, 0, 0, 0), abc(Op::Ret, 0, 0, 0)]))
        .ok()
        .unwrap();
    b.set_main(m);
    let bytes = b.finish().ok().unwrap();
    let idx = vm.load_image(leak(bytes)).ok().unwrap();
    vm.image_const(idx, 0)
}

#[test]
fn write_const_copies_image_containers() {
    use crate::constw::ConstError;
    let (mut vm, idx) = vm_with_containers(0);
    for i in 0..5 {
        let v = vm.image_const(idx, i);
        let mut b = ImageBuilder::new();
        let w = match vm.write_const(v, &mut b, None, usize::MAX) {
            Ok(w) => w,
            _ => panic!("constant {i} not written"),
        };
        // Only the Array-flagged list (constant 4) is mutable.
        assert_eq!(w.mutable, i == 4, "constant {i}");
        let copy = load_written(&mut vm, b, w.word);
        assert!(copy.is_image_container() && !copy.same(v));
        assert_eq!(gist(&mut vm, copy), gist(&mut vm, v));
        assert_eq!(raku(&mut vm, copy), raku(&mut vm, v));
        assert_eq!(vm.image_raw_flags(copy), vm.image_raw_flags(v));
    }
    // A budget smaller than the value.
    let v = vm.image_const(idx, 0);
    let mut b = ImageBuilder::new();
    match vm.write_const(v, &mut b, None, 40) {
        Err(ConstError::TooLarge(n)) => assert!(n > 40),
        _ => panic!("not refused"),
    }
    // A mirror: the evaluation image's container is the builder's word.
    let mut b = ImageBuilder::new();
    let mine = b.begin_list(0, 0).ok().unwrap();
    let off = v.image_off() as u32;
    let map = [(off, mine)];
    let mirror = crate::constw::Mirror {
        image: idx,
        map: &map,
    };
    let w = vm.write_const(v, &mut b, Some(mirror), usize::MAX);
    assert!(matches!(w, Ok(w) if w.word == mine && !w.mutable));
    // A new container holding the mirrored one, twice, once itemized:
    // `constant @C = (@A, $(@A))` (the M7 review: the mirror word is
    // earlier than the new container, which parent-first writing refused
    // as "malformed constant table").
    let held = vm.new_list_from(0, &[v, v.itemized()]).ok().unwrap();
    vm.req_roots.push(held);
    let w = vm
        .write_const(held, &mut b, Some(mirror), usize::MAX)
        .ok()
        .expect("a container holding a mirrored one is written");
    let c = load_written(&mut vm, b, w.word);
    let (e0, e1) = (vm.list_get(c, 0), vm.list_get(c, 1));
    assert!(e0.same(e1) && !e0.is_itemized() && e1.is_itemized());
}

#[test]
fn write_const_writes_heap_values() {
    use crate::constw::ConstError;
    use crate::object::{LF_ARRAY, LF_SEQ};
    let mut vm = new_vm(false);
    vm.load_image(leak(image(|_| {
        main_desc(1, vec![abc(Op::LoadNil, 0, 0, 0), abc(Op::Ret, 0, 0, 0)])
    })))
    .ok()
    .unwrap();
    // (s, s, [1, <hole>, "str"], {a => 2.5}, Map(b => x), z => s.Seq) with
    // one shared list s = (7, 8).
    let s = vm.new_list_from(0, &[Value::int(7), Value::int(8)]).ok().unwrap();
    vm.req_roots.push(s);
    let txt = vm.new_str("str").ok().unwrap();
    vm.req_roots.push(txt);
    let arr = vm.new_list_from(LF_ARRAY, &[Value::int(1), Value::EMPTY, txt]).ok().unwrap();
    vm.req_roots.push(arr);
    let h = vm.new_hash(4).ok().unwrap();
    vm.req_roots.push(h);
    let ka = vm.new_str("a").ok().unwrap();
    vm.req_roots.push(ka);
    let n = vm.new_num(2.5).ok().unwrap();
    vm.req_roots.push(n);
    vm.hash_set(h, ka, n).ok().unwrap();
    let m = vm.new_hash(4).ok().unwrap();
    vm.req_roots.push(m);
    let kb = vm.new_str("b").ok().unwrap();
    vm.req_roots.push(kb);
    vm.hash_set(m, kb, Value::int(9)).ok().unwrap();
    vm.set_map(m);
    let sq = vm.new_list_from(LF_SEQ, &[Value::int(1)]).ok().unwrap();
    vm.req_roots.push(sq);
    let kz = vm.new_str("z").ok().unwrap();
    vm.req_roots.push(kz);
    let p = vm.new_pair(kz, sq).ok().unwrap();
    vm.req_roots.push(p);
    let top = vm
        .new_list_from(0, &[s, s.itemized(), arr.itemized(), h.itemized(), m, p])
        .ok()
        .unwrap();
    vm.req_roots.push(top);
    let mut b = ImageBuilder::new();
    let w = vm.write_const(top, &mut b, None, usize::MAX).ok().unwrap();
    assert!(w.mutable, "holds an Array and a Hash");
    let c = load_written(&mut vm, b, w.word);
    // Read in place, the Array and the Hash are a List and a Map (their
    // heap copies are `&__const-copy`'s, in builtins).
    assert_eq!(
        gist(&mut vm, c),
        "((7 8) (7 8) (1 (Any) str) Map.new((a => 2.5)) Map.new((b => 9)) z => (1))"
    );
    // The shared list is one object, itemized where it was.
    let (c0, c1) = (vm.list_get(c, 0), vm.list_get(c, 1));
    assert!(c0.same(c1) && !c0.is_itemized() && c1.is_itemized());
    // Flags: ARRAY with its hole, HASH, a plain MAP, SEQ.
    use bytecode::image::{list, map};
    let ca = vm.list_get(c, 2);
    assert_eq!(vm.image_raw_flags(ca), list::ARRAY);
    assert_eq!(vm.list_get(ca, 1), Value::EMPTY);
    assert_eq!(vm.image_raw_flags(vm.list_get(c, 3)), map::HASH);
    assert_eq!(vm.image_raw_flags(vm.list_get(c, 4)), 0);
    let cp = vm.list_get(c, 5);
    assert_eq!(vm.image_raw_flags(vm.pair_value(cp)), list::SEQ);
    // Unstorable: a Range, a type object, a hole outside an Array.
    let r = vm.new_range(Value::int(1), Value::int(3), 0).ok().unwrap();
    vm.req_roots.push(r);
    let any = vm.type_object(crate::Bt::Any);
    for e in [r, any, Value::EMPTY] {
        let l = vm.new_list_from(0, &[Value::int(1), e]).ok().unwrap();
        let mut b = ImageBuilder::new();
        assert!(matches!(
            vm.write_const(l, &mut b, None, usize::MAX),
            Err(ConstError::Unstorable(x)) if x == e || e.is_empty()
        ));
        assert!(matches!(
            vm.write_const(r, &mut b, None, usize::MAX),
            Err(ConstError::Unstorable(x)) if x == r
        ));
    }
    // Too deep: 17 nested lists, and an Array holding itself.
    let mut l = vm.new_list_from(0, &[]).ok().unwrap();
    for _ in 0..16 {
        vm.req_roots.push(l);
        l = vm.new_list_from(0, &[l]).ok().unwrap();
    }
    let mut b = ImageBuilder::new();
    assert!(matches!(
        vm.write_const(l, &mut b, None, usize::MAX),
        Err(ConstError::TooDeep)
    ));
    let mut b = ImageBuilder::new();
    let inner = vm.list_get(l, 0);
    assert!(vm.write_const(inner, &mut b, None, usize::MAX).is_ok());
    let cyc = vm.new_list_from(LF_ARRAY, &[Value::int(0)]).ok().unwrap();
    vm.list_set_raw(cyc, 0, cyc.itemized());
    let mut b = ImageBuilder::new();
    assert!(matches!(
        vm.write_const(cyc, &mut b, None, usize::MAX),
        Err(ConstError::TooDeep)
    ));
}

#[test]
fn write_const_visits_shared_containers_once() {
    // The M7 review: `x = (1,); x = (x, x, x, x)` twelve times is 13 lists
    // but 4^12 paths. The measure pass counted every path ("constant too
    // large (67108880 bytes)"); it now visits each container once, and the
    // depth limit still holds through a shared container.
    use crate::constw::ConstError;
    let mut vm = new_vm(false);
    vm.load_image(leak(image(|_| {
        main_desc(1, vec![abc(Op::LoadNil, 0, 0, 0), abc(Op::Ret, 0, 0, 0)])
    })))
    .ok()
    .unwrap();
    let mut x = vm.new_list_from(0, &[Value::int(1)]).ok().unwrap();
    for _ in 0..12 {
        vm.req_roots.push(x);
        x = vm.new_list_from(0, &[x, x, x, x]).ok().unwrap();
    }
    vm.req_roots.push(x);
    let mut b = ImageBuilder::new();
    let w = vm.write_const(x, &mut b, None, 4096).ok().unwrap();
    assert!(!w.mutable);
    let c = load_written(&mut vm, b, w.word);
    let mut d = c;
    for _ in 0..12 {
        assert_eq!(vm.list_len(d), 4);
        assert!(vm.list_get(d, 0).same(vm.list_get(d, 3)), "one object");
        d = vm.list_get(d, 0);
    }
    assert_eq!(vm.list_get(d, 0), Value::int(1));
    // Depth through a shared container: s is 15 deep; (s, (s,)) is 17.
    let mut s = vm.new_list_from(0, &[]).ok().unwrap();
    for _ in 0..14 {
        vm.req_roots.push(s);
        s = vm.new_list_from(0, &[s]).ok().unwrap();
    }
    vm.req_roots.push(s);
    let one = vm.new_list_from(0, &[s]).ok().unwrap();
    vm.req_roots.push(one);
    let ok = vm.new_list_from(0, &[s]).ok().unwrap();
    vm.req_roots.push(ok);
    let mut b = ImageBuilder::new();
    assert!(vm.write_const(ok, &mut b, None, usize::MAX).is_ok(), "16 deep");
    let deep = vm.new_list_from(0, &[s, one]).ok().unwrap();
    let mut b = ImageBuilder::new();
    assert!(matches!(
        vm.write_const(deep, &mut b, None, usize::MAX),
        Err(ConstError::TooDeep)
    ));
}

#[test]
fn index_reads_image_lists_in_one_call() {
    // ADR 0016 step 9: `INDEX`'s image path (`Vm::image_index`) answers as
    // `list_get` does, and leaves what it cannot answer to `index_value`.
    let (vm, idx) = vm_with_containers(0);
    let outer = vm.image_const(idx, 0);
    let m = vm.image_const(idx, 2);
    let arr = vm.image_const(idx, 4);
    for n in 0..6 {
        let want = vm.list_get(outer, n);
        assert_eq!(vm.image_index(outer, Value::int(n as i32)), Some(want));
    }
    // Itemized, as `$(@T)[0]`: the same element.
    assert_eq!(vm.image_index(outer.itemized(), Value::int(0)), Some(Value::int(1)));
    // A hole reads as Any, as on the heap path.
    assert_eq!(vm.image_index(arr, Value::int(1)), Some(vm.type_object(crate::Bt::Any)));
    // Past the end, a negative or non-Int index, a Map: the slow path's.
    assert_eq!(vm.image_index(outer, Value::int(6)), None);
    assert_eq!(vm.image_index(outer, Value::int(-1)), None);
    assert_eq!(vm.image_index(outer, Value::NIL), None);
    assert_eq!(vm.image_index(m, Value::int(0)), None);
}
