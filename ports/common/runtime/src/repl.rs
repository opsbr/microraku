//! The standalone REPL on the plain console (ADR 0012): the parser and the
//! compiler run on the board.
//!
//! * **Input**: the console's line editor delivers physical lines
//!   (`Input::Line`); a line at the primary prompt may be a command
//!   (`:help`, `:info`, `:run`, `:new`, `:reset`, `:bootsel`, or one of
//!   the bare words `help`, `info`, `run`, `reset`, `bootsel` when the
//!   session has no sub of that name). Everything else is Raku, collected
//!   while the parser says the input is incomplete (`* ` prompt), at most
//!   [`Config::max_input`](crate::Config) bytes.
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

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use bytecode::image::global;
use bytecode::Image;
use compiler::{CompileOptions, ConstVal, Evaluator, Globals, UnitKind};
use hal::Wake;
use parser::ast::{Span, UseKind, UseStmt};
use parser::{ErrorKind, ParseOptions, ReplParse, UseDecls, UseHook};
use port_common::proto::{stream, InfoValue};
use vm_core::{Status, Value, Vm};

use super::{push_hex32, push_num, Kind, Runtime};
use crate::console::{Console, Mode};
use crate::heap;
use crate::platform::Platform;
use crate::rthal::RtHal;
use crate::session::Session;

/// Why a compile stopped: the heap guard tripped.
const OUT_OF_MEMORY: &str = "Out of memory while compiling";
/// Why a compile stopped: the stack floor was reached.
const OUT_OF_STACK: &str = "Nesting too deep for the board's stack";
/// Stack compile-time code needs on top of the compiler's frames: the
/// VM's run path (~16 KB measured on the M33) plus margin.
const EVAL_STACK: usize = 20 * 1024;
/// Stack kept below the floor's poll for what runs between two polls (one
/// nesting level of the parser or compiler and the leaf calls under it).
const STACK_MARGIN: usize = 6 * 1024;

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
}

impl<P: Platform> Evaluator for BoardEval<'_, '_, '_, P> {
    fn eval(&mut self, image: Vec<u8>) -> Result<ConstVal, String> {
        if heap::tripped() {
            return Err(String::from(OUT_OF_MEMORY));
        }
        let floor = stack_guard::floor();
        if floor != 0 && heap::stack_here() < floor.saturating_add(EVAL_STACK) {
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
                    let mut budget = const_budget();
                    return to_const(s.vm_ref(), v, 0, &mut budget);
                }
                Status::Error(e) => {
                    let m = self.message(s, e);
                    s.vm().reset();
                    return Err(m);
                }
            }
        }
    }
}

impl<P: Platform> BoardEval<'_, '_, '_, P> {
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

/// How many copies of a compile-time value a compile may hold at once: the
/// value itself, the compiler's scope tables and the pre-pass's copy,
/// the constant table while it grows (doubling) and the finished image,
/// which the session keeps. Measured on a Pico 2: a 5,000-byte string
/// constant took 32,980 bytes of Rust heap at its compile's peak (6.6
/// copies), and a 10,000-byte one reset the board (an infallible copy in
/// the compiler found no room) while 4 copies were budgeted. A value is
/// refused unless this many fit in the free heap.
const CONST_COPIES: usize = 10;

/// Bytes of Rust heap a compile-time value may take (see [`to_const`]):
/// what the heap has free above the compile reserve, shared among the
/// copies the compiler makes. No limit without a [`heap::GuardedHeap`]
/// (the host simulator).
fn const_budget() -> usize {
    if !heap::installed() {
        return usize::MAX;
    }
    let h = heap::usage();
    h.size
        .saturating_sub(h.used)
        .saturating_sub(heap::COMPILE_RESERVE)
        / CONST_COPIES
}

/// The message for a compile-time value the board has no room for.
fn const_too_large() -> String {
    String::from(
        "the value is too large for the board's RAM; build it at run time (`my` instead of `constant`), or run the program with `microraku --board`",
    )
}

/// Takes `n` bytes from the budget of [`to_const`].
fn charge(budget: &mut usize, n: usize) -> Result<(), String> {
    *budget = budget.checked_sub(n).ok_or_else(const_too_large)?;
    Ok(())
}

/// The compile-time value of what the evaluator returned (as
/// `port-host`'s `to_const`). The value is copied from the GC heap into the
/// Rust heap, which is much smaller (`constant S = "a" x 200000` is legal):
/// every copy is charged to `budget` ([`const_budget`]) and reserved
/// fallibly, so a value that does not fit is an error, never a failed
/// allocation (a reset).
fn to_const(vm: &Vm, v: Value, depth: u32, budget: &mut usize) -> Result<ConstVal, String> {
    if depth > 16 {
        return Err(String::from("constant nested too deeply"));
    }
    if let Some(i) = vm.int_of(v) {
        return Ok(ConstVal::Int(i));
    }
    if let Some(f) = vm.num_of(v) {
        return Ok(ConstVal::Num(f));
    }
    if vm.is_str(v) {
        let text = vm.str_of(v);
        charge(budget, text.len())?;
        let mut s = String::new();
        s.try_reserve_exact(text.len())
            .map_err(|_| const_too_large())?;
        s.push_str(text);
        return Ok(ConstVal::Str(s));
    }
    match v {
        Value::TRUE => return Ok(ConstVal::Bool(true)),
        Value::FALSE => return Ok(ConstVal::Bool(false)),
        Value::NIL => return Ok(ConstVal::Nil),
        _ => {}
    }
    if vm.is_list(v) {
        let n = vm.list_len(v);
        charge(budget, n.saturating_mul(core::mem::size_of::<ConstVal>()))?;
        let mut items = Vec::new();
        items.try_reserve_exact(n).map_err(|_| const_too_large())?;
        for i in 0..n {
            match to_const(vm, vm.list_get(v, i), depth + 1, budget)? {
                ConstVal::Runtime => return Ok(ConstVal::Runtime),
                c => items.push(c),
            }
        }
        return Ok(ConstVal::List(items));
    }
    Ok(ConstVal::Runtime)
}

/// The `:help` text.
const HELP: &str = "\
microraku REPL on the board: type Raku code; an unfinished input continues at `* `.
Commands (at the `> ` prompt):
  :help     this text
  :info     board, memory and REPL statistics
  :run      run the installed program (in a fresh VM)
  :new      start a new session (as Ctrl-D: its definitions are lost)
  :reset    reboot the board
  :bootsel  reboot into the USB bootloader (to flash new firmware)
Keys: Ctrl-C interrupts a running line or discards the input, Ctrl-D on an
empty line starts a new session, Up/Down recall earlier lines, Ctrl-U erases
the line.
From a computer: microraku --board PORT [FILE.raku | --install FILE.raku] (docs/board.md).
";

/// What a line at the primary prompt asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Help,
    Info,
    Run,
    New,
    Reset,
    Bootsel,
}

fn command(text: &str) -> Option<(Command, bool)> {
    let (word, colon) = match text.strip_prefix(':') {
        Some(w) => (w, true),
        None => (text, false),
    };
    let c = match word {
        "help" => Command::Help,
        "info" => Command::Info,
        "run" => Command::Run,
        "reset" => Command::Reset,
        "bootsel" => Command::Bootsel,
        "new" if colon => Command::New,
        _ => return None,
    };
    Some((c, colon))
}

/// The memory peaks of compiles, for `INFO`.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReplStats {
    pub(crate) compile_us_last: u32,
    pub(crate) compile_us_max: u32,
    /// Time of every compile so far, in nanoseconds (from the pause
    /// clock's ticks; under QEMU's `-icount shift=0` one instruction).
    pub(crate) compile_ns_total: u64,
    pub(crate) heap_peak: usize,
    pub(crate) stack_peak: usize,
}

impl<P: Platform> Runtime<P> {
    /// A line typed on the plain console.
    pub(super) fn plain_line(&mut self, l: &[u8]) {
        let Ok(text) = core::str::from_utf8(l) else {
            self.input.clear();
            self.repl_error("microraku: the input is not valid UTF-8\n");
            return;
        };
        if self.input.is_empty() {
            let t = text.trim();
            if t.is_empty() {
                self.prompt();
                return;
            }
            if let Some((c, colon)) = command(t) {
                // A bare word is Raku when the session has a sub, a
                // constant or a type of that name (`reset` must not
                // reboot the board when it names the user's own term).
                let shadowed = !colon && {
                    let mut name = String::from("&");
                    name.push_str(t);
                    self.session.as_ref().is_some_and(|s| {
                        s.vm_ref().has_global(&name)
                            || s.vm_ref().has_global(t)
                            || s.repl.ctx.is_term(t)
                    })
                };
                if !shadowed {
                    self.run_command(c);
                    return;
                }
            }
        } else {
            self.input.push('\n');
        }
        if self.input.len() + text.len() > self.config.max_input {
            self.input.clear();
            // A paste's further lines would run on their own (the body of
            // a half-pasted block at top level): they are discarded.
            self.con.start_discard();
            let mut m = String::from("microraku: input too long: ");
            push_num(&mut m, self.config.max_input as u64);
            m.push_str(
                " bytes at most on the board; run larger programs with `microraku --board PORT FILE.raku`\n",
            );
            self.repl_error(&m);
            return;
        }
        self.input.push_str(text);
        self.input_ready = true;
    }

    /// An error of the REPL itself: printed, then the prompt.
    pub(super) fn repl_error(&mut self, m: &str) {
        self.con.end_line();
        self.con.write_out(stream::STDERR, m.as_bytes());
        self.prompt();
    }

    fn run_command(&mut self, c: Command) {
        match c {
            Command::Help => self.con.say(HELP),
            Command::Info => {
                let mut s = String::new();
                let mut pairs = self.info_pairs();
                pairs.retain(|(k, _)| !k.starts_with("repl-"));
                self.repl_info(&mut pairs, true);
                for (k, v) in pairs {
                    s.push_str(k);
                    s.push_str(": ");
                    match v {
                        // In hex, as `microraku --board PORT --info` and
                        // the host's handshake messages show them.
                        InfoValue::Num(n) if k == "build-id" || k.ends_with("-crc") => {
                            push_hex32(&mut s, n)
                        }
                        InfoValue::Num(n) => push_num(&mut s, u64::from(n)),
                        InfoValue::Text(t) => s.push_str(&t),
                    }
                    s.push('\n');
                }
                self.con.say(&s);
            }
            Command::Run => match self.run_installed() {
                Ok(_) => return,
                Err(m) => {
                    self.con.say(&m);
                    self.con.say("\n");
                }
            },
            Command::New => {
                self.end_session(None);
                return;
            }
            Command::Bootsel => {
                self.con
                    .say("rebooting into the USB bootloader: flash with picotool or copy a UF2\n");
                self.con.flush(&mut self.transport);
                self.plat.reboot_to_bootloader();
                self.con.say("this board has no USB bootloader\n");
            }
            Command::Reset => {
                self.con.say("resetting\n");
                self.con.flush(&mut self.transport);
                self.reset_requested = true;
                self.plat.reset();
                return;
            }
        }
        if self.job.is_none() {
            self.prompt();
        }
    }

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
        let floor = match self.plat.stack_free() {
            Some(f) => here.saturating_sub(f).saturating_add(STACK_MARGIN),
            None => 0,
        };
        stack_guard::set_floor(floor);
        let r = self.compile_text(&text);
        stack_guard::set_floor(0);
        let (heap_tripped, heap_peak) = heap::disarm();
        let stack_tripped = stack_guard::tripped();
        stack_guard::set_tripped(false);
        // Statistics.
        let st = &mut self.repl_stats;
        let us = self.plat.now_us().saturating_sub(t0);
        st.compile_us_last = us.min(u64::from(u32::MAX)) as u32;
        st.compile_us_max = st.compile_us_max.max(st.compile_us_last);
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
            Compiled::Image(img, uses) => self.start_line(img, uses),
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
            (used > self.config.repl_budget, used, self.config.repl_budget)
        };
        if !full {
            return None;
        }
        let mut m = String::from("microraku: this REPL session has filled the board's RAM (");
        push_num(&mut m, used as u64);
        m.push_str(" of ");
        push_num(&mut m, size as u64);
        m.push_str(
            " bytes in use); `:new` starts a new session (its definitions are lost)\n",
        );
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
                    m.push_str(
                        " levels of nesting; `microraku --board` compiles up to 48)\n",
                    );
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
        };
        let uses = compiler::used_modules(&unit);
        let slice = self.config.slice;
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
            };
            compiler::compile(&unit, &view, &opts, Some(&mut ev))
        };
        drop(unit);
        match r {
            Ok(img) => Compiled::Image(img, uses),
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
    fn start_line(&mut self, img: Vec<u8>, uses: Vec<String>) {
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

/// The top-level `use`/`need`/`import`s of a program image (its `?use
/// <spec>` globals, ADR 0013) as the imports a REPL that continues in its
/// VM starts with (ADR 0012 R10).
///
/// An image compiled before ADR 0013 (installed before a firmware update;
/// an install survives one) has no `?use` globals: for it, the modules of
/// the qualified names it imports (`&Test::ok`, `Board::Pin`), as the
/// board guessed them before, so the REPL after such a program still has
/// `Pin`. An image with `use` statements always has `?use` globals, and a
/// new image without them refers to no module's names (a qualified name
/// needs its module loaded), so the fallback finds nothing there.
pub(super) fn program_uses(image: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut legacy: Vec<String> = Vec::new();
    if let Ok(view) = Image::from_bytes(image) {
        for i in 0..view.global_count() {
            let g = view.global(i);
            if g.flags == global::DEFINE {
                if let Some(spec) = g.name.strip_prefix("?use ") {
                    if !v.iter().any(|x| x == spec) {
                        v.push(String::from(spec));
                    }
                }
            } else if g.flags & global::DEFINE == 0 {
                let n = g.name.trim_start_matches(['&', '$', '@', '%']);
                if let Some((m, rest)) = n.split_once("::") {
                    if !m.is_empty() && !rest.contains("::") && !legacy.iter().any(|x| x == m) {
                        legacy.push(String::from(m));
                    }
                }
            }
        }
    }
    if v.is_empty() {
        legacy
    } else {
        v
    }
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
        let Ok(unit) = parser::parse(&src) else { continue };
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
                } else if ["infix:<", "prefix:<", "postfix:<"].iter().any(|o| name.starts_with(o)) {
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

impl<P: Platform> Runtime<P> {
    /// The REPL keys of `INFO`. The framed reply holds at most
    /// `MAX_PAYLOAD` bytes, so it gets the measurements only; `:info` on
    /// the console (`all`) adds the session's state.
    pub(super) fn repl_info(&self, v: &mut Vec<(&'static str, InfoValue)>, all: bool) {
        let st = &self.repl_stats;
        if all {
            let lines = self.session.as_ref().map_or(0, |s| s.repl.lines);
            v.push(("repl-lines", InfoValue::Num(lines)));
            v.push(("repl-max-depth", InfoValue::Num(self.config.max_depth)));
            v.push(("repl-compile-us-last", InfoValue::Num(st.compile_us_last)));
        }
        v.push(("repl-compile-us-max", InfoValue::Num(st.compile_us_max)));
        // A 64-bit count as decimal text: in nanoseconds a u32 is full
        // after 4.3 s of compiling, which a board up for a while passes.
        let mut ns = String::new();
        push_num(&mut ns, st.compile_ns_total);
        v.push(("repl-compile-ns", InfoValue::Text(ns)));
        v.push(("repl-heap-peak", InfoValue::Num(st.heap_peak as u32)));
        v.push(("repl-stack-peak", InfoValue::Num(st.stack_peak as u32)));
    }

    /// The prompt: `> `, or `* ` while the input continues. Releases the
    /// console's held input (type-ahead is replayed after it). While the
    /// console discards the rest of a paste, the prompt waits for it to
    /// end ([`Runtime::service`] prints it then): a `> ` always means the
    /// board reads input again, so what is typed after it is kept.
    pub(super) fn prompt(&mut self) {
        if self.con.discarding() {
            self.prompt_pending = true;
            return;
        }
        self.prompt_pending = false;
        let dropped = self.con.release();
        if dropped > 0 {
            // The input the discarded bytes belonged to is incomplete:
            // nothing after the gap may run, nor continue it.
            self.input.clear();
        }
        if self.con.mode() == Mode::Plain {
            self.con.end_line();
            if dropped > 0 {
                let mut m = String::from("[");
                push_num(&mut m, dropped as u64);
                m.push_str(" bytes of pasted input discarded: the board takes ");
                push_num(&mut m, crate::console::AHEAD_MAX as u64);
                m.push_str(" bytes ahead, ");
                push_num(&mut m, crate::console::LINE_MAX as u64);
                m.push_str(" per line]\n");
                self.con.say(&m);
            }
            self.con
                .say(if self.input.is_empty() { "> " } else { "* " });
        }
    }
}

/// What compiling the collected input gave.
enum Compiled {
    Incomplete,
    Empty,
    /// The message to print (ends with a newline), and the input's
    /// `<repl-N>` when it got that far (else it is the next one).
    Error(String, Option<String>),
    /// The image and the modules the input `use`d.
    Image(Vec<u8>, Vec<String>),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_and_bare_words() {
        assert!(command(":help") == Some((Command::Help, true)));
        assert!(command("help") == Some((Command::Help, false)));
        assert!(command(":new") == Some((Command::New, true)));
        assert!(command("new").is_none(), "bare `new` is Raku");
        assert!(command(":bootsel") == Some((Command::Bootsel, true)));
        assert!(command("say 1").is_none());
        assert!(command(":nope").is_none());
    }

    #[test]
    fn program_uses_are_its_module_imports() {
        let mut env = compiler::Env::new();
        for n in [
            "&say",
            "?mod Board",
            "Board::Pin",
            "Board::EXPORT::DEFAULT::Pin",
            "?mod Test",
            "&Test::EXPORT::DEFAULT::ok",
            "&Test::EXPORT::DEFAULT::plan",
        ] {
            env.add(n);
        }
        let opts = CompileOptions::default();
        let img = compiler::compile_str(
            "use Board; use Test :DEFAULT; ok 1; say 2; use Board",
            &env,
            &opts,
            None,
        )
        .ok()
        .expect("compiles");
        // The program's `?use` globals, in order, once each (ADR 0013).
        let uses = program_uses(&img);
        assert_eq!(uses, ["Board", "Test :DEFAULT"]);
        // No `use` at all: no imports.
        let img = compiler::compile_str("say 2", &env, &opts, None)
            .ok()
            .expect("compiles");
        assert!(program_uses(&img).is_empty());
    }

    #[test]
    fn program_uses_of_an_image_from_before_modules() {
        // An image compiled before ADR 0013 (no `?use` globals) imports
        // `&Board::Pin`-style names: the REPL after it still gets Board.
        let mut b = bytecode::ImageBuilder::new();
        for n in ["&say", "Board::Pin", "&Test::ok", "&Test::plan", "$Foo::Bar::x"] {
            assert!(b.add_global(n, 0).is_ok());
        }
        assert!(b.add_global("&main-helper", global::DEFINE).is_ok());
        let img = b.finish().ok().expect("image");
        assert_eq!(program_uses(&img), ["Board", "Test"]);
    }
}
