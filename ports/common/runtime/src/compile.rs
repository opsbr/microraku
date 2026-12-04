//! The standalone REPL's compiler on the board (ADR 0012), behind the
//! `standalone-repl` feature (default on; a board built without it is
//! tethered-only, ADR 0014): the parser and the compiler run on the board.
//!
//! * **Compile** ([`Runtime::repl_step`], called from the main loop's own
//!   frame so the parser's recursion starts shallow): parse in the
//!   session's [`ParseContext`](parser::ParseContext) with the board's
//!   `max_depth`, compile against the session VM's own global table
//!   ([`View`], no copy of it), `BEGIN` and `constant` evaluated on the
//!   session VM ([`BoardEval`], MMIO refused). The heap guard
//!   ([`crate::heap`]) and a stack floor make running out of either an
//!   error ([`compile_abort`]).
//! * **Run**: the image is loaded into the session and runs as a job of
//!   kind `Line`, like a tethered REPL line; its value is shown through
//!   `.gist` when it printed nothing.
//!
//! The input side (lines, commands, the prompt) is `repl.rs`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use bytecode::image::global;
use bytecode::Image;
use bytecode::image::{BuildError, ImageBuilder};
use compiler::{CompileOptions, ConstVal, EvalError, Evaluator, Globals, SymInfo, UnitKind};
use vm_core::constw::{ConstError, Mirror};
use hal::Wake;
use parser::ast::{Span, UseKind, UseStmt};
use parser::{ErrorKind, ParseContext, ParseOptions, ReplParse, UseDecls, UseHook};
use port_common::proto::stream;
use vm_core::{Status, Value, Vm};

use super::{push_num, Kind, Runtime};
use crate::console::{Console, Mode};
use crate::heap;
use crate::platform::Platform;
use crate::rthal::RtHal;
use crate::session::Session;

/// Why a compile stopped: the heap guard tripped.
const OUT_OF_MEMORY: &str = "Out of memory while compiling";
/// Why a compile stopped: the stack floor was reached.
const OUT_OF_STACK: &str = "Nesting too deep for the board's stack";

/// The stack guard's state: the lowest stack address a compile may reach
/// (0: no floor; the port does not report its stack), the lowest address
/// seen at a poll, and whether the floor was reached. Statics on a board;
/// per thread in the host simulator, where several simulated boards run
/// at once in one process.
#[cfg(not(feature = "std"))]
mod stack_guard {
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static FLOOR: AtomicUsize = AtomicUsize::new(0);
    static LOW: AtomicUsize = AtomicUsize::new(usize::MAX);
    static TRIPPED: AtomicBool = AtomicBool::new(false);

    pub(super) fn floor() -> usize {
        FLOOR.load(Ordering::Relaxed)
    }
    pub(super) fn set_floor(v: usize) {
        FLOOR.store(v, Ordering::Relaxed)
    }
    pub(super) fn low() -> usize {
        LOW.load(Ordering::Relaxed)
    }
    pub(super) fn set_low(v: usize) {
        LOW.store(v, Ordering::Relaxed)
    }
    pub(super) fn tripped() -> bool {
        TRIPPED.load(Ordering::Relaxed)
    }
    pub(super) fn set_tripped(v: bool) {
        TRIPPED.store(v, Ordering::Relaxed)
    }
}

#[cfg(feature = "std")]
mod stack_guard {
    extern crate std;
    use core::cell::Cell;

    std::thread_local! {
        static FLOOR: Cell<usize> = const { Cell::new(0) };
        static LOW: Cell<usize> = const { Cell::new(usize::MAX) };
        static TRIPPED: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn floor() -> usize {
        FLOOR.with(|c| c.get())
    }
    pub(super) fn set_floor(v: usize) {
        FLOOR.with(|c| c.set(v))
    }
    pub(super) fn low() -> usize {
        LOW.with(|c| c.get())
    }
    pub(super) fn set_low(v: usize) {
        LOW.with(|c| c.set(v))
    }
    pub(super) fn tripped() -> bool {
        TRIPPED.with(|c| c.get())
    }
    pub(super) fn set_tripped(v: bool) {
        TRIPPED.with(|c| c.set(v))
    }
}

/// The parser's and compiler's abort hook on a board
/// ([`parser::ParseOptions::abort`], [`compiler::CompileOptions::abort`]):
/// stops a compile that is about to run out of Rust heap (the
/// [`heap`] guard tripped) or stack (below the floor set for the
/// compile). A plain function over statics, so the hook costs nothing to
/// carry; outside a compile both checks are off.
pub fn compile_abort() -> Option<&'static str> {
    if heap::tripped() {
        return Some(OUT_OF_MEMORY);
    }
    let sp = heap::stack_here();
    if sp < stack_guard::low() {
        stack_guard::set_low(sp);
    }
    let floor = stack_guard::floor();
    if floor != 0 && sp < floor {
        stack_guard::set_tripped(true);
        return Some(OUT_OF_STACK);
    }
    None
}

/// The compile environment: the session VM's global table, minus what only
/// compile-time code defined. Shares the session with [`BoardEval`]
/// through a `RefCell` (the compiler holds both for the whole compile and
/// never uses them at once).
struct View<'c, 's> {
    cell: &'c RefCell<&'s mut Session>,
}

impl Globals for View<'_, '_> {
    fn knows(&self, name: &str) -> bool {
        let s = self.cell.borrow();
        s.vm_ref().has_global(name) && !s.repl.hidden.iter().any(|h| h == name)
    }

    fn each_with_prefix(&self, prefix: &str, f: &mut dyn FnMut(&str)) {
        let s = self.cell.borrow();
        for n in s.vm_ref().global_names_with_prefix(prefix) {
            if !s.repl.hidden.iter().any(|h| h == n) {
                f(n);
            }
        }
    }

    fn redefinable(&self, name: &str) -> bool {
        let s = self.cell.borrow();
        s.vm_ref()
            .global_slot(name)
            .is_some_and(|slot| slot >= s.repl.base_slots)
            && !s.repl.hidden.iter().any(|h| h == name)
    }

    fn info(&self, name: &str) -> Option<SymInfo> {
        let s = self.cell.borrow();
        s.repl
            .constants
            .iter()
            .any(|c| c == name)
            .then_some(SymInfo::Const(ConstVal::Runtime))
    }
}

/// Compile-time code (`BEGIN`, `constant`) run on the session VM, as
/// `port-host`'s evaluator runs it on the host's: the image is loaded into
/// the session (it lives as long as the VM), its main code runs to the
/// end in slices (the watchdog is fed, Ctrl-C and the host link are
/// served, the board sleeps while it waits for timers), MMIO is refused.
struct BoardEval<'c, 's, 'r, P: Platform> {
    cell: &'c RefCell<&'s mut Session>,
    plat: &'r mut P,
    hal: &'r mut P::Hal,
    transport: &'r mut P::Transport,
    con: &'r mut Console,
    slice: u32,
    /// Stack that must be free when compile-time code starts
    /// ([`Config::eval_stack`](crate::Config)).
    eval_stack: usize,
    /// Set when compile-time code runs (`ReplStats::evaluated`).
    evaluated: &'r mut bool,
}

impl<P: Platform> Evaluator for BoardEval<'_, '_, '_, P> {
    fn eval(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError> {
        // Compile-time code uses no device (ADR 0016 D6); MMIO is refused
        // by the HAL (`no_mmio`).
        *self.evaluated = true;
        self.cell.borrow_mut().vm().compile_time = true;
        let r = self.eval_inner(image, out, mirror).map_err(EvalError::Died);
        self.cell.borrow_mut().vm().compile_time = false;
        r
    }
}

impl<P: Platform> BoardEval<'_, '_, '_, P> {
    fn eval_inner(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, String> {
        if heap::tripped() {
            return Err(String::from(OUT_OF_MEMORY));
        }
        let floor = stack_guard::floor();
        if floor != 0 && heap::stack_here() < floor.saturating_add(self.eval_stack) {
            return Err(String::from(
                "not enough stack left on the board to run compile-time code nested this deeply",
            ));
        }
        let mut guard = self.cell.borrow_mut();
        let s: &mut Session = &mut guard;
        // Names only this code defines stay out of the environment.
        let mut new_names: Vec<String> = Vec::new();
        if let Ok(view) = Image::from_bytes(&image) {
            for i in 0..view.global_count() {
                let g = view.global(i);
                let defines = g.flags & global::DEFINE != 0 && g.flags & global::EXPORT != 0;
                if defines && !s.vm_ref().has_global(g.name) {
                    new_names.push(String::from(g.name));
                }
            }
        }
        let idx = s
            .load_owned(image.into_boxed_slice())
            .map_err(|e| e.render())?;
        s.repl.hidden.extend(new_names);
        s.vm().start_main(idx)?;
        loop {
            let st = {
                let mut h = RtHal {
                    plat: &mut *self.plat,
                    hal: &mut *self.hal,
                    transport: &mut *self.transport,
                    con: &mut *self.con,
                    no_mmio: true,
                };
                let st = P::run_slice(s.vm(), &mut h, self.slice);
                let now = h.plat.now_us();
                // Replies to a host tool (HELLO, POLL, BUSY) go out now:
                // nothing else flushes while compile-time code runs
                // silently.
                h.pump_input(now);
                h.con.flush(h.transport);
                st
            };
            let err = s.vm().take_stderr();
            if !err.is_empty() {
                self.con.write_out(stream::STDERR, &err);
            }
            if self.con.interrupt {
                self.con.interrupt = false;
                s.vm().reset();
                return Err(String::from("Interrupted"));
            }
            match st {
                Status::Yielded => {}
                Status::NeedsEvent => {
                    // Idle-time GC work first (ADR 0015 D5).
                    let runnable = {
                        let mut h = RtHal {
                            plat: &mut *self.plat,
                            hal: &mut *self.hal,
                            transport: &mut *self.transport,
                            con: &mut *self.con,
                            no_mmio: true,
                        };
                        s.vm().idle(&mut h)
                    };
                    if runnable {
                        continue;
                    }
                    let deadline = s.vm().next_deadline();
                    let w = self
                        .plat
                        .wait(&mut *self.hal, &mut *self.transport, deadline, true);
                    if w == Wake::Exhausted {
                        s.vm().reset();
                        return Err(String::from("deadlock in compile-time code"));
                    }
                }
                Status::Done(v) => {
                    let mirror = Mirror { image: idx, map: mirror };
                    return const_of(s.vm_ref(), v, out, mirror);
                }
                Status::Error(e) => {
                    let m = self.message(s, e);
                    s.vm().reset();
                    return Err(m);
                }
            }
        }
    }

    /// An exception's message, calling a `message` written in Raku
    /// (bounded: one that loops falls back to the builtin message).
    fn message(&mut self, s: &mut Session, e: Value) -> String {
        let vm = s.vm();
        let cls = vm.class_of(e);
        let user = vm
            .find_method(cls, b"message")
            .filter(|&m| vm.kind_of(m) != vm_core::object::kind::NATIVE);
        if let Some(m) = user {
            let root = vm.heap.save();
            vm.heap.push(e.0);
            vm.reset();
            let mut text = None;
            if vm.start_call(m, &[e]).is_ok() {
                for _ in 0..50 {
                    let mut h = RtHal {
                        plat: &mut *self.plat,
                        hal: &mut *self.hal,
                        transport: &mut *self.transport,
                        con: &mut *self.con,
                        no_mmio: true,
                    };
                    match P::run_slice(s.vm(), &mut h, self.slice) {
                        Status::Yielded => continue,
                        Status::Done(v) => text = Some(s.vm_ref().plain_str(v)),
                        _ => {}
                    }
                    break;
                }
            }
            s.vm().heap.restore(root);
            if let Some(t) = text {
                return t;
            }
        }
        s.vm().builtin_message(e)
    }
}

/// How many copies of a compile-time Str a compile may hold at once: the
/// value itself, the compiler's scope tables and the pre-pass's copy, the
/// constant table while it grows (doubling) and the finished image, which
/// the session keeps. Measured on a Pico 2: a 5,000-byte string constant
/// took 32,980 bytes of Rust heap at its compile's peak (6.6 copies), and
/// a 10,000-byte one reset the board (an infallible copy in the compiler
/// found no room) while 4 copies were budgeted. A string is refused unless
/// this many fit in the free heap.
const STR_COPIES: usize = 10;

/// How many times a compile-time container's measured bytes
/// ([`Vm::write_const`]'s upper bound: its objects in the line's image and
/// the writer's bookkeeping) must fit in the free heap for it to be
/// written. At the compile's peak the objects are there about three times:
/// in the line image's data while it grows (old and new buffer) and in
/// `finish`'s image bytes, which the session keeps. Measured on the QEMU
/// board (2026-12-03, ADR 0016 step 6): a 2,000-Int table line (bound
/// 8,021 B) peaked 24,641 B above the same line with `my` (3.07 times), a
/// 256-Int one (bound 1,045 B) 3,713 B above (3.55); one more for the
/// compiler's other buffers. (The tree of `ConstVal`s this replaced took
/// 16 B per element against a tenth of the free heap.)
const CONST_COPIES: usize = 5;

/// Bytes of Rust heap a compile-time value may take: what the heap has
/// free above the compile reserve, shared among the `copies` the compiler
/// makes. No limit without a [`heap::GuardedHeap`] (the host simulator).
fn const_budget(copies: usize) -> usize {
    if !heap::installed() {
        return usize::MAX;
    }
    let h = heap::usage();
    h.size
        .saturating_sub(h.used)
        .saturating_sub(heap::COMPILE_RESERVE)
        / copies
}

/// The message for a compile-time value the board has no room for.
fn const_too_large(need: usize) -> String {
    let mut m = String::from("the value is too large for the board's RAM (");
    push_usize(&mut m, need);
    m.push_str(
        " bytes or more); build it at run time (`my` instead of `constant`), or run the program with `microraku --board`",
    );
    m
}

fn push_usize(s: &mut String, n: usize) {
    bytecode::verify::push_u32(s, n.min(u32::MAX as usize) as u32);
}

/// The compile-time value of what the evaluator returned: a scalar (a
/// string copied into the Rust heap, fallibly and within the budget), a
/// container written into the line's image (`out`) by
/// [`Vm::write_const`] within the budget, or `Runtime`. A value that does
/// not fit is an error, never a failed allocation (a reset).
fn const_of(vm: &Vm, v: Value, out: &mut ImageBuilder, mirror: Mirror<'_>) -> Result<ConstVal, String> {
    if let Some(i) = vm.int_of(v) {
        return Ok(ConstVal::Int(i));
    }
    if let Some(f) = vm.num_of(v) {
        return Ok(ConstVal::Num(f));
    }
    if vm.is_str(v) {
        let text = vm.str_of(v);
        if text.len() > const_budget(STR_COPIES) {
            return Err(const_too_large(text.len()));
        }
        let mut s = String::new();
        s.try_reserve_exact(text.len())
            .map_err(|_| const_too_large(text.len()))?;
        s.push_str(text);
        return Ok(ConstVal::Str(s));
    }
    match v {
        Value::TRUE => return Ok(ConstVal::Bool(true)),
        Value::FALSE => return Ok(ConstVal::Bool(false)),
        Value::NIL => return Ok(ConstVal::Nil),
        _ => {}
    }
    match vm.write_const(v, out, Some(mirror), const_budget(CONST_COPIES)) {
        Ok(w) => Ok(ConstVal::Word {
            word: w.word,
            mutable: w.mutable,
            builder: out.id(),
        }),
        Err(ConstError::Unstorable(_)) => Ok(ConstVal::Runtime),
        Err(ConstError::TooDeep) => Err(String::from("constant nested too deeply")),
        Err(ConstError::TooLarge(n)) => Err(const_too_large(n)),
        Err(ConstError::Build(BuildError::OutOfMemory)) => Err(const_too_large(0)),
        Err(ConstError::Build(e)) => Err(String::from(e.as_str())),
    }
}

impl<P: Platform> Runtime<P> {
    /// Parses (and, once complete, compiles and starts) the collected
    /// input. Called from the main loop, outside `service`, so the parser
    /// and compiler start from a shallow stack.
    #[inline(never)]
    pub(super) fn repl_step(&mut self) {
        self.input_ready = false;
        if self.session.is_none() {
            if let Err(m) = self.new_session() {
                self.input.clear();
                let mut m = m;
                m.push('\n');
                self.repl_error(&m);
                return;
            }
        }
        self.fresh = false;
        let text = core::mem::take(&mut self.input);
        if let Some(m) = self.session_full() {
            self.repl_error(&m);
            return;
        }
        let t0 = self.plat.now_us();
        let ticks0 = self.plat.pause_clock().map(|c| (c.now)());
        let heap0 = heap::usage().used;
        let free = heap::usage().size.saturating_sub(heap0);
        // Guards on: heap reserve, stack floor.
        heap::arm(heap::COMPILE_RESERVE);
        stack_guard::set_tripped(false);
        stack_guard::set_low(usize::MAX);
        let here = heap::stack_here();
        let floor = crate::stackfloor::floor_of(&self.plat, self.config.stack_margin);
        stack_guard::set_floor(floor);
        self.repl_stats.evaluated = false;
        let r = self.compile_text(&text);
        stack_guard::set_floor(0);
        let (heap_tripped, heap_peak) = heap::disarm();
        let stack_tripped = stack_guard::tripped();
        stack_guard::set_tripped(false);
        // Statistics.
        let st = &mut self.repl_stats;
        let us = self.plat.now_us().saturating_sub(t0);
        st.compile_us_last = us.min(u64::from(u32::MAX)) as u32;
        if st.evaluated {
            st.const_compile_us_max = st.const_compile_us_max.max(st.compile_us_last);
        } else {
            st.compile_us_max = st.compile_us_max.max(st.compile_us_last);
        }
        if let (Some(t), Some(c)) = (ticks0, self.plat.pause_clock()) {
            let ticks = (c.now)().wrapping_sub(t);
            st.compile_ns_total += ticks * 1000 / u64::from(c.ticks_per_us.max(1));
        }
        st.heap_peak = st.heap_peak.max(heap_peak.saturating_sub(heap0));
        if let (Some(size), Some(free_now)) = (self.plat.stack_size(), self.plat.stack_free()) {
            let low = stack_guard::low();
            if low != usize::MAX {
                // Bytes from the top of the stack to the deepest poll.
                let used_now = size.saturating_sub(free_now);
                st.stack_peak = st.stack_peak.max(used_now + here.saturating_sub(low));
            }
        }
        match r {
            Compiled::Incomplete => {
                self.input = text;
                self.prompt();
            }
            Compiled::Empty => self.prompt(),
            Compiled::Error(m, name) => {
                let name = name.unwrap_or_else(|| self.next_name());
                let m = if heap_tripped {
                    oom_message(&name, free)
                } else if stack_tripped {
                    stack_message(&name)
                } else {
                    m
                };
                self.repl_error(&m);
            }
            Compiled::Image(img, uses, consts) => self.start_line(img, uses, consts),
        }
    }

    /// `<repl-N>` of the next compiled input.
    fn next_name(&self) -> String {
        let n = self.session.as_ref().map_or(0, |s| s.repl.lines) + 1;
        repl_name(n)
    }

    /// Refuses new input when the session's images and tables have left too
    /// little of the Rust heap for a compile.
    fn session_full(&self) -> Option<String> {
        let h = heap::usage();
        let (full, used, size) = if heap::installed() {
            (
                h.used + self.config.repl_heap_reserve > h.size,
                h.used,
                h.size,
            )
        } else {
            let used = self.session.as_ref().map_or(0, |s| s.ram_images().1);
            (
                used > self.config.repl_budget,
                used,
                self.config.repl_budget,
            )
        };
        if !full {
            return None;
        }
        let mut m = String::from("microraku: this REPL session has filled the board's RAM (");
        push_num(&mut m, used as u64);
        m.push_str(" of ");
        push_num(&mut m, size as u64);
        m.push_str(" bytes in use); `:new` starts a new session (its definitions are lost)\n");
        Some(m)
    }

    fn compile_text(&mut self, text: &str) -> Compiled {
        let max_depth = self.config.max_depth;
        let Some(s) = self.session.as_mut() else {
            return Compiled::Error(String::from("microraku: no VM\n"), None);
        };
        s.repl.ctx.options = ParseOptions {
            max_depth,
            abort: Some(compile_abort),
        };
        // The board's `use` hook answers from the session VM's names (ADR
        // 0013): no module files on the board.
        let mut ctx = core::mem::take(&mut s.repl.ctx);
        let parsed = ctx.parse_repl_with_hook(text, &mut BoardHook { vm: s.vm_ref() });
        s.repl.ctx = ctx;
        let unit = match parsed {
            ReplParse::Incomplete(_) => return Compiled::Incomplete,
            ReplParse::Error(e) => {
                let mut m = String::from("===SORRY!=== ");
                m.push_str(&e.render());
                m.push('\n');
                if e.kind == ErrorKind::Syntax && e.message == "Nesting too deep" {
                    m.push_str("(the board compiles at most ");
                    push_num(&mut m, u64::from(max_depth));
                    m.push_str(" levels of nesting; `microraku --board` compiles up to 48)\n");
                }
                return Compiled::Error(m, None);
            }
            ReplParse::Complete(u) => u,
        };
        if unit.stmts.is_empty() {
            return Compiled::Empty;
        }
        s.repl.lines += 1;
        let name = repl_name(s.repl.lines);
        let opts = CompileOptions {
            source_name: name.clone(),
            kind: UnitKind::Repl,
            imports: s.repl.uses.clone(),
            module: None,
            abort: Some(compile_abort),
            // A REPL line never outlives its session: no `?abi`. Its MMIO
            // is tagged with this board's chip like any other (ADR 0014 D7).
            abi: None,
            chip: Some(self.plat.info().identity.chip).filter(|c| !c.is_empty()),
            image_lists: false,
        };
        let uses = compiler::used_modules(&unit);
        let slice = self.config.slice;
        let eval_stack = self.config.eval_stack;
        let s: &mut Session = self.session.as_mut().expect("session");
        let cell = RefCell::new(s);
        let r = {
            let view = View { cell: &cell };
            let mut ev = BoardEval {
                cell: &cell,
                plat: &mut self.plat,
                hal: &mut self.hal,
                transport: &mut self.transport,
                con: &mut self.con,
                slice,
                eval_stack,
                evaluated: &mut self.repl_stats.evaluated,
            };
            compiler::compile_with_info(&unit, &view, &opts, Some(&mut ev))
        };
        drop(unit);
        match r {
            Ok(linked) => {
                // Which of the line's globals are constants (D9).
                let consts = linked
                    .info
                    .into_iter()
                    .map(|(n, i)| (n, matches!(i, SymInfo::Const(_))))
                    .collect();
                Compiled::Image(linked.image, uses, consts)
            }
            Err(e) => {
                let mut m = String::from("===SORRY!=== Error while compiling ");
                m.push_str(&name);
                m.push('\n');
                m.push_str(&e.message);
                m.push_str("\nat ");
                m.push_str(&name);
                m.push(':');
                push_num(&mut m, u64::from(e.line));
                m.push('\n');
                Compiled::Error(m, Some(name))
            }
        }
    }

    /// Loads a compiled line and runs it.
    fn start_line(&mut self, img: Vec<u8>, uses: Vec<String>, consts: Vec<(String, bool)>) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        // The globals this line defines: a name compile-time code defined
        // first (hidden so far) is the line's own from now on, as on the
        // host, whose environment learns what each line declares.
        let mut defined: Vec<String> = Vec::new();
        if !s.repl.hidden.is_empty() {
            if let Ok(view) = Image::from_bytes(&img) {
                for i in 0..view.global_count() {
                    let g = view.global(i);
                    if g.flags & global::DEFINE != 0
                        && g.flags & global::EXPORT != 0
                        && s.repl.hidden.iter().any(|h| h == g.name)
                    {
                        defined.push(String::from(g.name));
                    }
                }
            }
        }
        let image: Box<[u8]> = img.into_boxed_slice();
        match s.load_owned(image) {
            Ok(idx) => {
                s.repl.hidden.retain(|h| !defined.contains(h));
                for (n, is_const) in consts {
                    s.repl.constants.retain(|c| *c != n);
                    if is_const {
                        s.repl.constants.push(n);
                    }
                }
                for m in uses {
                    if !s.repl.uses.contains(&m) {
                        s.repl.uses.push(m);
                    }
                }
                if let Err(m) = self.start_job(Kind::Line, idx) {
                    let mut m = m;
                    m.push('\n');
                    self.repl_error(&m);
                }
            }
            Err(e) => {
                let mut m = String::from("microraku: ");
                m.push_str(&e.render());
                m.push('\n');
                self.repl_error(&m);
            }
        }
    }
}


/// A whole program compiled on the board (ADR 0017 D1, amending ADR 0012):
/// the editor of the browser playground runs and installs programs this
/// way, and a board that takes a `main.raku` without a computer will (M10).
impl<P: Platform> Runtime<P> {
    /// Compiles `src` as the program `name` on the board and starts it, as
    /// `EXEC` of a program image does: in a fresh session (its own VM with
    /// the prelude), so the REPL's definitions are gone afterwards. The
    /// compile is the standalone REPL's (the board's `max_depth`, heap
    /// guard and stack floor, `use` finding the session's modules only),
    /// with `BEGIN` and `constant` evaluated in that VM with MMIO refused.
    /// A program image larger than [`Config::max_ram_image`](crate::Config)
    /// is refused as `EXEC` refuses it.
    ///
    /// Every failure is printed on the console, as the host prints it
    /// (`===SORRY!===` for a compile error), counts as a program that
    /// ended with status 1 ([`take_outcome`](Self::take_outcome)) and is
    /// returned. Refused without a word while the board is
    /// [`busy`](Self::busy) or a host tool is attached (framed mode).
    pub fn run_source(&mut self, name: &str, src: &str) -> Result<(), String> {
        let image = self.source_image(name, src)?;
        if image.len() > self.config.max_ram_image {
            let mut m = String::from("the image is ");
            push_num(&mut m, image.len() as u64);
            m.push_str(" bytes; the board accepts at most ");
            push_num(&mut m, self.config.max_ram_image as u64);
            return Err(self.source_failed(m));
        }
        let ours = self.abi();
        let Some(s) = self.session.as_mut() else {
            return Err(self.source_failed(super::self_msg("no VM")));
        };
        let r = s
            .load_owned(image.into_boxed_slice())
            .map_err(|e| e.render_for(ours, super::FIRMWARE))
            .and_then(|idx| self.start_job(Kind::Program, idx));
        match r {
            Ok(_) => Ok(()),
            Err(m) => Err(self.source_failed(m)),
        }
    }

    /// Compiles `src` as [`run_source`](Self::run_source) does, then
    /// installs the image as `LOAD_BEGIN` with the install target does
    /// (the spare slot, verified, the header flip, loaded into a booted VM
    /// with [`Config::install_headroom`](crate::Config) left), so `:run`
    /// and the next boot's autorun run it. Says so on the console. Fails
    /// as `run_source` does; a failed install leaves the old program.
    pub fn install_source(&mut self, name: &str, src: &str) -> Result<(), String> {
        let image = self.source_image(name, src)?;
        // Installing erases the other slot, which the VM may be running.
        self.close_session();
        let size = image.len() as u32;
        let crc = port_common::crc32::crc32(&image);
        let r = match self.store.begin::<()>(size, crc, name) {
            Ok(()) => self.store.write::<_, ()>(&mut self.flash, 0, &image),
            Err(e) => Err(e),
        };
        drop(image);
        if let Err(e) = r {
            return Err(self.source_failed(super::store_message(&e, size)));
        }
        match self.commit_install() {
            Ok(p) => {
                let mut m = String::from("installed ");
                m.push_str(name);
                m.push_str(" (");
                push_num(&mut m, u64::from(p.len));
                m.push_str(" bytes): it runs at power-up; :run runs it now\n");
                self.con.say(&m);
                self.prompt();
                Ok(())
            }
            Err(m) => Err(self.source_failed(m)),
        }
    }

    /// The common start of [`run_source`](Self::run_source) and
    /// [`install_source`](Self::install_source): checks, a fresh session,
    /// the compile.
    fn source_image(&mut self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        if self.busy() {
            return Err(String::from("the board is busy: stop the running program first"));
        }
        if self.con.mode() != Mode::Plain {
            return Err(String::from("a host tool is attached to the board"));
        }
        // Half-typed input goes, as a Ctrl-C at the prompt discards it.
        self.con.discard_input();
        self.input.clear();
        self.con.end_line();
        if !self.vm_ok() {
            let m = self.prelude_message();
            return Err(self.source_failed(m));
        }
        if !self.fresh {
            // As `EXEC` of a program: a new VM, and the finished one's
            // images and tables gone from the Rust heap first.
            self.close_session();
        }
        if let Err(m) = self.new_session() {
            return Err(self.source_failed(m));
        }
        self.fresh = false;
        self.compile_program(name, src)
            .map_err(|m| self.source_failed(m))
    }

    /// A program from source did not start: the message on the console,
    /// status 1, the prompt. Returns the message (without a final newline).
    fn source_failed(&mut self, mut m: String) -> String {
        if !m.ends_with('\n') {
            m.push('\n');
        }
        self.con.end_line();
        self.con.write_out(stream::STDERR, m.as_bytes());
        m.pop();
        self.last_outcome = Some((1, port_common::proto::outcome::DIED));
        self.prompt();
        m
    }

    /// Compiles a whole program in the current session (`UnitKind::Program`,
    /// with its `?abi`: the image may outlive the session), the REPL's
    /// guards armed. Not inlined, so the compiler's state stays out of the
    /// caller's frame.
    #[inline(never)]
    fn compile_program(&mut self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        let h = heap::usage();
        let free = h.size.saturating_sub(h.used);
        if !heap::arm(heap::COMPILE_RESERVE) {
            // Already within the reserve (a large source buffer): an
            // unguarded compile would abort on the first allocation that
            // does not fit, so it is out of memory now.
            heap::disarm();
            return Err(oom_message(name, free));
        }
        stack_guard::set_tripped(false);
        stack_guard::set_low(usize::MAX);
        let floor = crate::stackfloor::floor_of(&self.plat, self.config.stack_margin);
        stack_guard::set_floor(floor);
        let r = self.compile_program_inner(name, src);
        stack_guard::set_floor(0);
        let (heap_tripped, _) = heap::disarm();
        let stack_tripped = stack_guard::tripped();
        stack_guard::set_tripped(false);
        r.map_err(|m| {
            if heap_tripped {
                oom_message(name, free)
            } else if stack_tripped {
                stack_message(name)
            } else {
                m
            }
        })
    }

    fn compile_program_inner(&mut self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        let max_depth = self.config.max_depth;
        let abi = self.abi();
        let chip = Some(self.plat.info().identity.chip).filter(|c| !c.is_empty());
        let Some(s) = self.session.as_mut() else {
            return Err(super::self_msg("no VM"));
        };
        let mut ctx = ParseContext::with_options(ParseOptions {
            max_depth,
            abort: Some(compile_abort),
        });
        let parsed = ctx.parse_with_hook(src, &mut BoardHook { vm: s.vm_ref() });
        drop(ctx);
        let unit = match parsed {
            Ok(u) => u,
            Err(e) => {
                let mut m = sorry(name, &e.message, e.span.line);
                if e.kind == ErrorKind::Syntax && e.message == "Nesting too deep" {
                    m.push_str("\n(the board compiles at most ");
                    push_num(&mut m, u64::from(max_depth));
                    m.push_str(" levels of nesting; `microraku --board` compiles up to 48)");
                }
                return Err(m);
            }
        };
        let opts = CompileOptions {
            source_name: String::from(name),
            kind: UnitKind::Program,
            imports: Vec::new(),
            module: None,
            abort: Some(compile_abort),
            abi,
            chip,
            image_lists: false,
        };
        let slice = self.config.slice;
        let eval_stack = self.config.eval_stack;
        let mut evaluated = false;
        let cell = RefCell::new(s);
        let r = {
            let view = View { cell: &cell };
            let mut ev = BoardEval {
                cell: &cell,
                plat: &mut self.plat,
                hal: &mut self.hal,
                transport: &mut self.transport,
                con: &mut self.con,
                slice,
                eval_stack,
                evaluated: &mut evaluated,
            };
            compiler::compile(&unit, &view, &opts, Some(&mut ev))
        };
        r.map_err(|e| sorry(name, &e.message, e.line))
    }
}

/// A compile error as `microraku` reports it for a program file.
fn sorry(name: &str, message: &str, line: u32) -> String {
    let mut m = String::from("===SORRY!=== Error while compiling ");
    m.push_str(name);
    m.push('\n');
    m.push_str(message);
    m.push_str("\nat ");
    m.push_str(name);
    m.push(':');
    push_num(&mut m, u64::from(line));
    m
}

/// The standalone REPL's [`UseHook`]: the board has no module files, so a
/// `use` finds only modules the session's VM has (the prelude's, and those
/// linked into the installed program when the session continues after it).
/// It declares their sigilless exports as terms and their operators with
/// the precedence the image records (`?op` globals); `use lib` and adverbs
/// are errors.
struct BoardHook<'v> {
    vm: &'v Vm,
}

impl BoardHook<'_> {
    /// The precedence traits of operator `op` exported by module `m`, from
    /// its `?op <m> <op> [<rel> <other>]` global: parsed back as the
    /// trait of a `sub` declaration, as the host parser read it.
    fn precedence(
        &self,
        m: &str,
        op: &str,
    ) -> Result<(Vec<parser::ast::Trait>, Option<String>), String> {
        let mut p = String::from("?op ");
        p.push_str(m);
        p.push(' ');
        p.push_str(op);
        let mut found: Option<&str> = None;
        for n in self.vm.global_names_with_prefix(&p) {
            let rest = &n[p.len()..];
            if rest.is_empty() || rest.starts_with(' ') {
                found = Some(rest.trim_start());
            }
        }
        let Some(rest) = found else {
            let mut e = String::from(m);
            e.push_str(" exports the operator ");
            e.push_str(op);
            e.push_str(" without its precedence; use `microraku --board`");
            return Err(e);
        };
        let Some((rel, other)) = rest.split_once(' ') else {
            return Ok((Vec::new(), None));
        };
        let mut src = String::from("sub ");
        src.push_str(op);
        src.push_str(" is ");
        src.push_str(rel);
        src.push_str("(&");
        src.push_str(other);
        src.push_str(") { }");
        let unit = parser::parse(&src).map_err(|e| e.message)?;
        let traits = match unit.stmts.first().map(|s| &s.kind) {
            Some(parser::ast::StmtKind::Expr(e)) => match &e.kind {
                parser::ast::ExprKind::Routine(r) => r.traits.clone(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        Ok((traits, Some(String::from(other))))
    }
}

/// Declares the terms and operators of a program's imports (its `?use`
/// specs) in the parse context of the REPL that continues in its VM.
pub(super) fn seed_imports(s: &mut Session) {
    let mut ctx = core::mem::take(&mut s.repl.ctx);
    for spec in &s.repl.uses {
        if spec.starts_with("need ") {
            continue;
        }
        let mut src = String::from("use ");
        src.push_str(spec);
        src.push(';');
        let Ok(unit) = parser::parse(&src) else {
            continue;
        };
        let Some(parser::ast::StmtKind::Use(u)) = unit.stmts.first().map(|s| &s.kind) else {
            continue;
        };
        let mut hook = BoardHook { vm: s.vm_ref() };
        if let Ok(d) = hook.used(u, u.args.as_ref().map(|a| a.span).unwrap_or_default()) {
            for t in &d.terms {
                ctx.declare_term(t);
            }
            for (op, traits) in &d.operators {
                ctx.declare_operator(op, traits);
            }
        }
    }
    s.repl.ctx = ctx;
}

impl UseHook for BoardHook<'_> {
    fn used(&mut self, u: &UseStmt, _span: Span) -> Result<UseDecls, String> {
        let mut decls = UseDecls::default();
        if u.is_version || u.kind == UseKind::No {
            return Ok(decls);
        }
        let m: &str = &u.module;
        if m == "lib" {
            return Err(String::from(
                "use lib is a host directive: on the board, use finds the prelude's modules and those of the installed program",
            ));
        }
        if compiler::PRAGMAS.contains(&m) {
            return Ok(decls);
        }
        if !u.adverbs.is_empty() {
            return Err(String::from(
                "On the board, use takes no :ver, :auth or :api adverbs (they select packages when the host compiles)",
            ));
        }
        let mut prefix = String::from(m);
        prefix.push_str("::EXPORT::");
        let mut known = false;
        let mut modname = String::from("?mod ");
        modname.push_str(m);
        known |= self.vm.has_global(&modname);
        let args = compiler::import_args(u.args.as_ref()).unwrap_or_default();
        let mut ops: Vec<String> = Vec::new();
        for sigil in ["", "&"] {
            let mut p = String::from(sigil);
            p.push_str(&prefix);
            for n in self.vm.global_names_with_prefix(&p) {
                known = true;
                let Some((tags, name)) = n[p.len()..].split_once("::") else {
                    continue;
                };
                let tags: Vec<String> = tags.split(',').map(String::from).collect();
                if u.kind != UseKind::Use || !args.selects(&tags) {
                    continue;
                }
                if sigil.is_empty() {
                    decls.terms.push(String::from(name));
                } else if ["infix:<", "prefix:<", "postfix:<"]
                    .iter()
                    .any(|o| name.starts_with(o))
                {
                    ops.push(String::from(name));
                }
            }
        }
        // Declared so that an operator comes after the one its precedence
        // is relative to (`is tighter(&infix:<+++>)`): the global names
        // come sorted, which is not declaration order.
        let mut pending: Vec<(String, Vec<parser::ast::Trait>, Option<String>)> = Vec::new();
        for op in ops {
            let (traits, other) = self.precedence(m, &op)?;
            pending.push((op, traits, other));
        }
        while !pending.is_empty() {
            let ready = pending.iter().position(|(_, _, other)| {
                other
                    .as_deref()
                    .is_none_or(|o| !pending.iter().any(|(p, _, _)| p == o))
            });
            let Some(i) = ready else {
                let mut e = String::from(m);
                e.push_str(" exports operators whose precedences refer to each other in a cycle");
                return Err(e);
            };
            let (op, traits, _) = pending.remove(i);
            decls.operators.push((op, traits));
        }
        if !known && u.kind != UseKind::Import {
            let mut e = String::from(m);
            e.push_str(
                " is not linked into this session: on the board, use finds the prelude's modules and those of the installed program (after it ran)",
            );
            return Err(e);
        }
        Ok(decls)
    }
}

/// What compiling the collected input gave.
enum Compiled {
    Incomplete,
    Empty,
    /// The message to print (ends with a newline), and the input's
    /// `<repl-N>` when it got that far (else it is the next one).
    Error(String, Option<String>),
    /// The image, the modules the input `use`d, and the globals it
    /// declared as constants (true) or redeclared as something else.
    Image(Vec<u8>, Vec<String>, Vec<(String, bool)>),
}

fn repl_name(n: u32) -> String {
    let mut s = String::from("<repl-");
    push_num(&mut s, u64::from(n));
    s.push('>');
    s
}

fn oom_message(name: &str, free: usize) -> String {
    let mut m = String::from("===SORRY!=== Error while compiling ");
    m.push_str(name);
    m.push_str(
        "\nOut of memory while compiling: this input needs more RAM than the board has free (",
    );
    push_num(&mut m, free as u64);
    m.push_str(" bytes).\nSplit it, or run it with `microraku --board`.\nat ");
    m.push_str(name);
    m.push_str(":1\n");
    m
}

fn stack_message(name: &str) -> String {
    let mut m = String::from("===SORRY!=== Error while compiling ");
    m.push_str(name);
    m.push('\n');
    m.push_str(OUT_OF_STACK);
    m.push_str(": split the input, or run it with `microraku --board`.\nat ");
    m.push_str(name);
    m.push_str(":1\n");
    m
}
