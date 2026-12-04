//! Coroutines, Promises and the cooperative scheduler
//! (`docs/adr/0008-coroutines-and-scheduler.md`).
//!
//! One mechanism serves `gather`/`take`, `start`/`await`/`sleep` and
//! `whenever` (the pumps of Supply taps, [`crate::events`]): a **coroutine** is a heap object owning a chain of heap
//! frames. Switching coroutines means switching the interpreter's current
//! frame chain ([`Vm::frame`](crate::Vm)) and current coroutine; no Rust
//! frame is ever suspended. The switches themselves (resume, yield, park,
//! finish) live in [`crate::interp`], next to the frame machinery; this
//! module holds the objects and the scheduler's queues.
//!
//! **Coroutine** (`kind::CORO`, all words traced):
//!
//! | Word | Field |
//! | --- | --- |
//! | 0 `TOP` | top frame while not running (EMPTY: running, done or not started) |
//! | 1 `RESUMER` | generator: the frame chain that resumed it (while it runs or parks) |
//! | 2 `PARENT` | generator: the coroutine that resumed it (EMPTY = root context) |
//! | 3 `TARGET` | generator: the lazy list it fills; task: its Promise (EMPTY: detached) |
//! | 4 `LINK` | next coroutine in the run queue or in a waiter list |
//! | 5 `BODY` | callable to start with (EMPTY once started) |
//! | 6 `ARG` | argument for `BODY` (EMPTY: none) |
//! | 7 `INFO` | small Int: state (bits 0–3), kind (bits 4–7), flags `CF_*` (bits 8–11), scheduler epoch (bits 12–19) |
//! | 8 `WANT` | generator: suspend at `take` once the list has this many elements |
//! | 9 `WAITERS` | coroutines waiting for this busy generator (linked by `LINK`) |
//!
//! A **step generator** (kind [`ckind::STEP`]) uses the same object without
//! a frame chain of its own: `BODY` is a callable returning the next value
//! (or `IterationEnd`), which the interpreter calls *in the consumer's
//! coroutine* whenever its lazy list (`TARGET`) needs elements (lazy
//! `map`/`grep`, `.lazy`, `xx *`, infinite `...`). State SUSPENDED: idle;
//! RUNNING: a step is in progress (`PARENT`: the coroutine running it);
//! DONE: finished. Because the step runs in the consumer, a `take` in a
//! `map` callback reaches the consumer's `gather`, as in Rakudo.
//!
//! A lazy list whose generator's `TARGET` is another list has been
//! **consumed**: a `for` loop (or sink context) took its generator over to
//! stream the elements without keeping them, and reading it again throws
//! `X::Seq::Consumed` (see [`Vm::steal_lazy`]).
//!
//! **Promise** (`kind::PROMISE`): `[status, value, waiters, flags]`;
//! status 0 Planned, 1 Kept, 2 Broken; value is the result or the cause;
//! waiters are parked coroutines (linked by `LINK`); flags [`PF_VOWED`]: only
//! the VM may resolve it (`start`, `Promise.in`); [`PF_START`]: made by
//! `start`; [`PF_SUNK`]: a `start` Promise in sink context, whose breaking
//! ends the program like an exception escaping a detached task (Rakudo 6.d).
//!
//! **Timer** (`kind::TIMER`, scan 2): `[next, target, deadline lo, hi]`;
//! target is a coroutine to wake or a Promise to keep. The scheduler's
//! timer list is sorted by deadline (equal deadlines in insertion order).

use gc::Header;
use hal::Hal;

use crate::class::Bt;
use crate::native::Ctl;
use crate::object::{kind, LF_ARRAY, LF_CACHED, LF_ISLAZY, LF_SEQ, LF_SINK, LF_STREAM};
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Coroutine word indices.
pub mod cw {
    #![allow(missing_docs)]
    pub const TOP: usize = 0;
    pub const RESUMER: usize = 1;
    pub const PARENT: usize = 2;
    pub const TARGET: usize = 3;
    pub const LINK: usize = 4;
    pub const BODY: usize = 5;
    pub const ARG: usize = 6;
    pub const INFO: usize = 7;
    pub const WANT: usize = 8;
    pub const WAITERS: usize = 9;
    pub const WORDS: usize = 10;
}

/// Coroutine states.
pub mod state {
    #![allow(missing_docs)]
    /// Created, body not started (a task in the run queue, a generator
    /// nobody has pulled from yet).
    pub const NEW: i32 = 0;
    /// Its frame chain is the interpreter's current chain, or it is waiting
    /// inside a generator it resumed.
    pub const RUNNING: i32 = 1;
    /// A generator stopped at `take` (or not started), waiting to be
    /// resumed by a consumer.
    pub const SUSPENDED: i32 = 2;
    /// Waiting in a waiter list or for a timer.
    pub const PARKED: i32 = 3;
    /// In the run queue.
    pub const READY: i32 = 4;
    /// Finished (returned or died).
    pub const DONE: i32 = 5;
}

/// Coroutine kinds.
pub mod ckind {
    #![allow(missing_docs)]
    /// `gather`: fills a lazy list; resumed by consumers.
    pub const GEN: i32 = 0;
    /// `start`: scheduled by the run queue; keeps or breaks a Promise.
    pub const TASK: i32 = 1;
    /// The root context (code started by `Vm::start_call`), once it parks.
    pub const ROOT: i32 = 2;
    /// A step generator: `BODY` is called in the consumer's coroutine for
    /// each element (see the module documentation).
    pub const STEP: i32 = 3;
}

/// Coroutine flag (INFO bits 8–11): the generator died; reading past
/// what it produced throws its exception (kept in `WANT`) again.
pub const CF_DIED: i32 = 1 << 8;
/// Coroutine flag: the generator's list was assigned anew while it was
/// busy; it ends quietly at its next `take` (or step).
pub const CF_CANCELLED: i32 = 1 << 9;
/// Coroutine flag: the generator was busy when the scheduler was reset
/// (REPL error recovery); reading past what it produced throws.
pub const CF_STALE: i32 = 1 << 10;
/// Coroutine flag: it yielded to the run queue ([`Vm::yield_now`]) and has
/// not continued since.
pub const CF_YIELDED: i32 = 1 << 11;
const EPOCH_SHIFT: i32 = 12;
const EPOCH_MASK: i32 = 0xFF;

/// Promise word indices.
pub mod pw {
    #![allow(missing_docs)]
    pub const STATUS: usize = 0;
    pub const VALUE: usize = 1;
    pub const WAITERS: usize = 2;
    pub const FLAGS: usize = 3;
    pub const WORDS: usize = 4;
}

/// Promise status: not resolved yet.
pub const PLANNED: i32 = 0;
/// Promise status: kept.
pub const KEPT: i32 = 1;
/// Promise status: broken.
pub const BROKEN: i32 = 2;
/// Promise flag: vowed (only the VM resolves it).
pub const PF_VOWED: i32 = 1;
/// Promise flag: the Promise of a `start` task.
pub const PF_START: i32 = 2;
/// Promise flag: a `start` Promise was sunk; if it breaks, the program
/// ends with the exception (Rakudo reports it as unhandled).
pub const PF_SUNK: i32 = 4;

impl Vm {
    // ---- coroutine objects ------------------------------------------------------

    /// State of a coroutine.
    #[inline]
    pub(crate) fn coro_state(&self, c: Value) -> i32 {
        self.field(c, cw::INFO).as_int() & 0xF
    }

    /// Kind of a coroutine.
    #[inline]
    pub(crate) fn coro_kind(&self, c: Value) -> i32 {
        (self.field(c, cw::INFO).as_int() >> 4) & 0xF
    }

    #[inline]
    pub(crate) fn set_coro_state(&mut self, c: Value, st: i32) {
        let info = self.field(c, cw::INFO).as_int() & !0xF;
        self.set_field(c, cw::INFO, Value::int(info | st));
    }

    /// True if coroutine `c` has flag `f` (`CF_*`).
    #[inline]
    pub(crate) fn coro_flag(&self, c: Value, f: i32) -> bool {
        self.field(c, cw::INFO).as_int() & f != 0
    }

    /// Sets flag `f` (`CF_*`) of coroutine `c`.
    pub(crate) fn set_coro_flag(&mut self, c: Value, f: i32) {
        let info = self.field(c, cw::INFO).as_int();
        self.set_field(c, cw::INFO, Value::int(info | f));
    }

    /// Clears flag `f` (`CF_*`) of coroutine `c`.
    pub(crate) fn clear_coro_flag(&mut self, c: Value, f: i32) {
        let info = self.field(c, cw::INFO).as_int();
        self.set_field(c, cw::INFO, Value::int(info & !f));
    }

    /// Records the current scheduler epoch in coroutine `c` (it starts
    /// running): a busy generator from an older epoch was dropped by
    /// [`reset_scheduler`](Self::reset_scheduler).
    pub(crate) fn stamp_epoch(&mut self, c: Value) {
        let info = self.field(c, cw::INFO).as_int() & !(EPOCH_MASK << EPOCH_SHIFT);
        let e = (self.sched_epoch as i32 & EPOCH_MASK) << EPOCH_SHIFT;
        self.set_field(c, cw::INFO, Value::int(info | e));
    }

    /// True if coroutine `c` last started running before the latest
    /// scheduler reset.
    pub(crate) fn coro_stale(&self, c: Value) -> bool {
        let e = (self.field(c, cw::INFO).as_int() >> EPOCH_SHIFT) & EPOCH_MASK;
        e != self.sched_epoch as i32 & EPOCH_MASK
    }

    /// A new coroutine of kind `k` (state NEW) starting with `body(arg)`
    /// (`arg` EMPTY: no argument); `target` is its list or Promise. Every
    /// argument must be rooted by the caller.
    pub(crate) fn new_coro(
        &mut self,
        k: i32,
        body: Value,
        arg: Value,
        target: Value,
    ) -> VmResult<Value> {
        let c = Value::from_ref(self.alloc_obj(kind::CORO, 0, cw::WORDS)?);
        self.set_field(c, cw::TARGET, target);
        self.set_field(c, cw::BODY, body);
        self.set_field(c, cw::ARG, arg);
        self.set_field(c, cw::INFO, Value::int(k << 4));
        self.set_field(c, cw::WANT, Value::int(0));
        Ok(c)
    }

    /// The running coroutine, giving the root context a coroutine object
    /// first if it has none (a native that parks the current coroutine
    /// needs one to put in a waiter list).
    pub fn current_coro(&mut self) -> VmResult<Value> {
        if !self.coro.is_empty() {
            return Ok(self.coro);
        }
        let c = self.new_coro(ckind::ROOT, Value::EMPTY, Value::EMPTY, Value::EMPTY)?;
        self.set_coro_state(c, state::RUNNING);
        self.coro = c;
        self.root_coro = c;
        Ok(c)
    }

    /// True if `g` is the running coroutine or one of the coroutines
    /// waiting inside it (its resumers, transitively).
    pub(crate) fn in_current_chain(&self, g: Value) -> bool {
        let mut c = self.coro;
        while !c.is_empty() {
            if c.same(g) {
                return true;
            }
            c = self.field(c, cw::PARENT);
        }
        false
    }

    // ---- run queue and waiter lists ---------------------------------------------

    /// Appends a parked or new coroutine to the run queue (READY). No
    /// allocation.
    pub(crate) fn enqueue(&mut self, c: Value) {
        self.set_coro_state(c, state::READY);
        self.set_field(c, cw::LINK, Value::EMPTY);
        if self.run_tail.is_empty() {
            self.run_head = c;
        } else {
            self.set_field(self.run_tail, cw::LINK, c);
        }
        self.run_tail = c;
    }

    /// Takes the first ready coroutine off the run queue.
    pub(crate) fn dequeue(&mut self) -> Option<Value> {
        let c = self.run_head;
        if c.is_empty() {
            return None;
        }
        self.run_head = self.field(c, cw::LINK);
        if self.run_head.is_empty() {
            self.run_tail = Value::EMPTY;
        }
        self.set_field(c, cw::LINK, Value::EMPTY);
        Some(c)
    }

    /// Appends coroutine `c` to the waiter list in word `w` of `owner`
    /// (FIFO, so waiters wake in the order they started waiting).
    pub(crate) fn add_waiter(&mut self, owner: Value, w: usize, c: Value) {
        self.set_field(c, cw::LINK, Value::EMPTY);
        let mut last = self.field(owner, w);
        if last.is_empty() {
            self.set_field(owner, w, c);
            return;
        }
        loop {
            let next = self.field(last, cw::LINK);
            if next.is_empty() {
                break;
            }
            last = next;
        }
        self.set_field(last, cw::LINK, c);
    }

    /// Moves every coroutine of the waiter list in word `w` of `owner` to
    /// the run queue.
    pub(crate) fn wake_waiters(&mut self, owner: Value, w: usize) {
        let mut c = self.field(owner, w);
        self.set_field(owner, w, Value::EMPTY);
        while !c.is_empty() {
            let next = self.field(c, cw::LINK);
            self.enqueue(c);
            c = next;
        }
    }

    // ---- timers ------------------------------------------------------------------

    fn timer_deadline(&self, t: Value) -> u64 {
        let lo = self.heap.word(t.heap_ref(), 2) as u64;
        let hi = self.heap.word(t.heap_ref(), 3) as u64;
        hi << 32 | lo
    }

    /// Adds a timer firing at `deadline` (HAL microseconds) for `target`
    /// (a coroutine to wake or a Promise to keep). `target` must be rooted.
    pub(crate) fn add_timer(&mut self, deadline: u64, target: Value) -> VmResult<()> {
        let mark = self.heap.save();
        self.root(target.0)?;
        let r = self.alloc(Header::new(kind::TIMER, 0, 2), 16);
        self.heap.restore(mark);
        let t = Value::from_ref(r?);
        self.set_field(t, 1, target);
        self.heap.set_word(t.heap_ref(), 2, deadline as u32);
        self.heap.set_word(t.heap_ref(), 3, (deadline >> 32) as u32);
        // Sorted insert, after timers with the same deadline.
        let mut prev = Value::EMPTY;
        let mut cur = self.timers;
        while !cur.is_empty() && self.timer_deadline(cur) <= deadline {
            prev = cur;
            cur = self.field(cur, 0);
        }
        self.set_field(t, 0, cur);
        if prev.is_empty() {
            self.timers = t;
        } else {
            self.set_field(prev, 0, t);
        }
        Ok(())
    }

    /// The earliest timer deadline (HAL microseconds), if a timer is
    /// pending. After [`Vm::run`] returns
    /// [`Status::NeedsEvent`](crate::Status::NeedsEvent), the port waits
    /// with `hal.wait_for_event(vm.next_deadline())` and runs again.
    pub fn next_deadline(&self) -> Option<u64> {
        if self.timers.is_empty() {
            None
        } else {
            Some(self.timer_deadline(self.timers))
        }
    }

    /// Fires every timer due at `now`: wakes sleeping coroutines and keeps
    /// timer Promises (`Promise.in`). No allocation.
    pub(crate) fn fire_timers(&mut self, now: u64) {
        while !self.timers.is_empty() && self.timer_deadline(self.timers) <= now {
            let t = self.timers;
            self.timers = self.field(t, 0);
            let target = self.field(t, 1);
            match self.kind_of(target) {
                kind::CORO => {
                    if self.coro_state(target) == state::PARKED {
                        self.enqueue(target);
                    }
                }
                kind::PROMISE => {
                    if self.promise_status(target) == PLANNED {
                        self.promise_settle(target, KEPT, Value::TRUE);
                    }
                }
                _ => {}
            }
        }
    }

    /// True while something started by [`Vm::start_call`] has not finished
    /// (it may be parked, waiting for a timer or a Promise).
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Drops every coroutine and timer (REPL error recovery). A generator
    /// that was busy then can never continue; the new epoch lets
    /// [`coro_stale`](Self::coro_stale) tell.
    pub(crate) fn reset_scheduler(&mut self) {
        self.sched_epoch = self.sched_epoch.wrapping_add(1);
        self.coro = Value::EMPTY;
        self.root_coro = Value::EMPTY;
        self.run_head = Value::EMPTY;
        self.run_tail = Value::EMPTY;
        self.timers = Value::EMPTY;
        self.drop_subscriptions();
        self.busy = false;
    }

    // ---- promises ---------------------------------------------------------------------

    /// A new Planned Promise (`vowed`: only the VM may resolve it).
    pub fn new_promise(&mut self, vowed: bool) -> VmResult<Value> {
        let p = Value::from_ref(self.alloc_obj(kind::PROMISE, 0, pw::WORDS)?);
        self.set_field(p, pw::STATUS, Value::int(PLANNED));
        self.set_field(p, pw::VALUE, Value::NIL);
        self.set_field(p, pw::FLAGS, Value::int(if vowed { PF_VOWED } else { 0 }));
        Ok(p)
    }

    /// True for a Promise.
    #[inline]
    pub fn is_promise(&self, v: Value) -> bool {
        self.heap_kind(v) == kind::PROMISE
    }

    /// The status of a Promise ([`PLANNED`], [`KEPT`], [`BROKEN`]).
    pub fn promise_status(&self, p: Value) -> i32 {
        self.field(p, pw::STATUS).as_int()
    }

    /// The result (kept) or cause (broken) of a resolved Promise.
    pub fn promise_value(&self, p: Value) -> Value {
        self.field(p, pw::VALUE)
    }

    /// The `PromiseStatus` enum value for a status.
    pub fn promise_status_value(&self, st: i32) -> Value {
        self.wk.pstatus[st.clamp(0, 2) as usize]
    }

    /// Resolves a Promise (no checks) and wakes its waiters.
    pub(crate) fn promise_settle(&mut self, p: Value, st: i32, v: Value) {
        self.set_field(p, pw::STATUS, Value::int(st));
        self.set_field(p, pw::VALUE, v);
        self.wake_waiters(p, pw::WAITERS);
    }

    /// `.keep` / `.break` from Raku: refused (`X::Promise::Vowed`, as in
    /// Rakudo) for vowed or already resolved Promises.
    pub fn promise_resolve(&mut self, p: Value, broken: bool, v: Value) -> VmResult<()> {
        let vowed = self.field(p, pw::FLAGS).as_int() & PF_VOWED != 0;
        if vowed || self.promise_status(p) != PLANNED {
            return Err(self.throw_bt(
                Bt::X_Promise_Vowed,
                "Access denied to keep/break this Promise; already vowed",
            ));
        }
        self.promise_settle(p, if broken { BROKEN } else { KEPT }, v);
        Ok(())
    }

    /// A `start` Promise in sink context (`start { ... };`): if it is or
    /// gets broken, the program ends with its exception, as in Rakudo,
    /// where nobody else could ever see it. Other values are left alone.
    pub fn sink_promise(&mut self, p: Value) -> VmResult<()> {
        let flags = self.field(p, pw::FLAGS).as_int();
        if flags & PF_START == 0 {
            return Ok(());
        }
        self.set_field(p, pw::FLAGS, Value::int(flags | PF_SUNK));
        if self.promise_status(p) == BROKEN {
            // Already broken: a detached task rethrows the exception, which
            // ends the program like any exception escaping a detached task.
            if let Some(die) = self.global("&die") {
                let e = self.promise_value(p);
                self.spawn_detached(die, e)?;
            }
        }
        Ok(())
    }

    /// True for a `start` Promise that was sunk ([`PF_SUNK`]).
    pub(crate) fn promise_sunk(&self, p: Value) -> bool {
        self.field(p, pw::FLAGS).as_int() & PF_SUNK != 0
    }

    /// Waits until the Promise `p` is resolved: `Ok(())` once it is,
    /// otherwise parks the current coroutine on it (`Err(Ctl::Block)`; the
    /// operation is retried when the Promise is resolved).
    pub fn wait_promise(&mut self, p: Value) -> VmResult<()> {
        if self.promise_status(p) != PLANNED {
            return Ok(());
        }
        let c = self.current_coro()?;
        self.add_waiter(p, pw::WAITERS, c);
        Err(Ctl::Block)
    }

    /// `await`: the result of a kept Promise, the cause thrown for a broken
    /// one, parking until it is resolved.
    pub fn await_promise(&mut self, p: Value) -> VmResult<Value> {
        self.wait_promise(p)?;
        let v = self.promise_value(p);
        if self.promise_status(p) == BROKEN {
            return Err(Ctl::Throw(v));
        }
        Ok(v)
    }

    // ---- tasks and sleeping -----------------------------------------------------------------

    /// `start`: a new task running `body` (no arguments) and its vowed
    /// Promise, which is returned. The task waits in the run queue; it runs
    /// when the current coroutine parks or ends.
    pub fn spawn(&mut self, body: Value) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(body.0)?;
        let r = self.spawn_rooted(body);
        self.heap.restore(mark);
        r
    }

    fn spawn_rooted(&mut self, body: Value) -> VmResult<Value> {
        let p = self.new_promise(true)?;
        self.set_field(p, pw::FLAGS, Value::int(PF_VOWED | PF_START));
        self.root(p.0)?;
        let c = self.new_coro(ckind::TASK, body, Value::EMPTY, p)?;
        self.enqueue(c);
        Ok(p)
    }

    /// A *detached* task running `body(arg)` (`arg` EMPTY: no argument):
    /// no Promise, and an exception escaping it is uncaught (the program
    /// dies with it, as an unhandled exception on Rakudo's thread pool
    /// does). The pumps of Supply taps (`Supply.interval`, `$pin.falling`)
    /// run as detached tasks. Queued like `start`.
    pub fn spawn_detached(&mut self, body: Value, arg: Value) -> VmResult<()> {
        let mark = self.heap.save();
        self.root(body.0)?;
        self.root(arg.0)?;
        let r = self.new_coro(ckind::TASK, body, arg, Value::EMPTY);
        self.heap.restore(mark);
        self.enqueue(r?);
        Ok(())
    }

    /// Gives the other ready coroutines a turn: the current one goes to the
    /// back of the run queue (`Err(Ctl::Block)`); when the operation is
    /// retried after that, `Ok(())`.
    pub fn yield_now(&mut self) -> VmResult<()> {
        if !self.coro.is_empty() && self.coro_flag(self.coro, CF_YIELDED) {
            let c = self.coro;
            self.clear_coro_flag(c, CF_YIELDED);
            return Ok(());
        }
        if self.run_head.is_empty() {
            return Ok(());
        }
        let c = self.current_coro()?;
        self.set_coro_flag(c, CF_YIELDED);
        self.enqueue(c);
        Err(Ctl::Block)
    }

    /// Keeps the vowed Promise `p` at HAL time `deadline` (`Promise.in`,
    /// `Promise.at`). `p` must be rooted.
    pub fn promise_keep_at(&mut self, p: Value, deadline: u64) -> VmResult<()> {
        self.add_timer(deadline, p)
    }

    /// Parks the current coroutine until HAL time `deadline` (`sleep`).
    /// `Ok(())` once the time has come; the caller retries after the wake.
    pub fn sleep_until(&mut self, hal: &mut dyn Hal, deadline: u64) -> VmResult<()> {
        if hal.now_us() >= deadline {
            return Ok(());
        }
        let c = self.current_coro()?;
        let mark = self.heap.save();
        self.root(c.0)?;
        let r = self.add_timer(deadline, c);
        self.heap.restore(mark);
        r?;
        Err(Ctl::Block)
    }

    // ---- generators -------------------------------------------------------------------------

    /// `gather`: a new lazy Seq whose elements `body(arg)` produces with
    /// `take` (`arg` EMPTY: no argument). With `is_lazy` the Seq is
    /// `.is-lazy` (infinite sequences, `.lazy`). Nothing runs until a
    /// consumer needs an element.
    pub fn new_gather(&mut self, body: Value, arg: Value, is_lazy: bool) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(body.0)?;
        self.root(arg.0)?;
        let r = self.new_gather_rooted(body, arg, is_lazy, LF_SEQ);
        self.heap.restore(mark);
        r
    }

    fn new_gather_rooted(
        &mut self,
        body: Value,
        arg: Value,
        is_lazy: bool,
        flags: u8,
    ) -> VmResult<Value> {
        let l = self.new_list_cap(flags, 4)?;
        self.root(l.0)?;
        let g = self.new_coro(ckind::GEN, body, arg, l)?;
        self.set_coro_state(g, state::SUSPENDED);
        self.make_list_lazy(l, g, is_lazy);
        Ok(l)
    }

    /// Turns the Array `arr` into a lazy Array filled by the step
    /// generator `step(arg)` (assigning an `.is-lazy` list:
    /// `my @a = 1, 1, * + * ... *`).
    pub fn make_array_lazy(&mut self, arr: Value, step: Value, arg: Value) -> VmResult<()> {
        let mark = self.heap.save();
        self.root(arr.0)?;
        self.root(step.0)?;
        self.root(arg.0)?;
        let r = self.new_coro(ckind::STEP, step, arg, arr);
        self.heap.restore(mark);
        let g = r?;
        self.set_coro_state(g, state::SUSPENDED);
        self.make_list_lazy(arr, g, true);
        Ok(())
    }

    /// A new lazy Seq filled by the step generator `step(arg)` (`arg`
    /// EMPTY: no argument), a callable returning the next value, or
    /// `IterationEnd` when there are no more, called in the consumer's
    /// coroutine. With `is_lazy` the Seq is `.is-lazy`.
    pub fn new_step_list(&mut self, step: Value, arg: Value, is_lazy: bool) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(step.0)?;
        self.root(arg.0)?;
        let r = (|| {
            let l = self.new_list_cap(LF_SEQ, 4)?;
            self.root(l.0)?;
            let g = self.new_coro(ckind::STEP, step, arg, l)?;
            self.set_coro_state(g, state::SUSPENDED);
            self.make_list_lazy(l, g, is_lazy);
            Ok(l)
        })();
        self.heap.restore(mark);
        r
    }

    /// The `&__next` native (the step of lazy lists over an iterator).
    fn next_native(&mut self) -> VmResult<Value> {
        match self.global("&__next") {
            Some(f) => Ok(f),
            None => Err(self.die_str("builtin &__next is missing")),
        }
    }

    /// `.lazy`: an `.is-lazy` Seq of the elements of `v` (`v` must be
    /// rooted), read one at a time as consumers need them.
    pub fn lazy_over(&mut self, v: Value) -> VmResult<Value> {
        let next = self.next_native()?;
        let it = self.make_iter_consuming(v)?;
        self.new_step_list(next, it, true)
    }

    /// Makes the Array `arr` lazy over the `.is-lazy` source `v` (both
    /// rooted): `my @a = 1, 1, * + * ... *`.
    pub fn store_lazy_array(&mut self, arr: Value, v: Value) -> VmResult<()> {
        let next = self.next_native()?;
        let it = self.make_iter_consuming(v)?;
        self.make_array_lazy(arr, next, it)
    }

    /// True for a lazy list whose generator was taken over by a `for`
    /// loop or sink context ([`steal_lazy`](Self::steal_lazy)): reading it
    /// throws `X::Seq::Consumed`.
    pub fn seq_consumed(&self, l: Value) -> bool {
        if !self.lazy_pending(l) {
            return false;
        }
        let g = self.lazy_gen(l);
        self.heap_kind(g) == kind::CORO && !self.field(g, cw::TARGET).same(l)
    }

    /// Single-pass consumption of a lazy Seq (`for`, sink context): when
    /// `v` is a lazy Seq nobody has read from, not an Array and not cached
    /// (`.list`, `.cache`, bound to an `@` parameter), its idle generator
    /// is moved to a new private list with flag `extra` ([`LF_STREAM`]:
    /// the iterator drops what it has read; [`LF_SINK`]: `take` discards
    /// the values) and returned; `v` is left consumed. Iterating an
    /// infinite Seq thus runs in constant memory, as in Rakudo. `None`
    /// when `v` must keep its elements. `v` must be rooted.
    pub fn steal_lazy(&mut self, v: Value, extra: u8) -> VmResult<Option<Value>> {
        if !self.lazy_pending(v) || self.list_len(v) != 0 {
            return Ok(None);
        }
        let f = self.heap.header(v.heap_ref()).flags();
        if f & (LF_ARRAY | LF_CACHED | LF_STREAM | LF_SINK) != 0 {
            return Ok(None);
        }
        let g = self.lazy_gen(v);
        if self.heap_kind(g) != kind::CORO
            || !self.field(g, cw::TARGET).same(v)
            || self.coro_state(g) != state::SUSPENDED
            || self.coro_flag(g, CF_DIED | CF_STALE | CF_CANCELLED)
        {
            return Ok(None);
        }
        let p = self.new_list_cap((f & LF_SEQ) | extra, 4)?;
        self.set_field(g, cw::TARGET, p);
        self.make_list_lazy(p, g, f & LF_ISLAZY != 0);
        Ok(Some(p))
    }

    /// Marks a lazy Seq as cached: it keeps its elements and a `for` loop
    /// does not consume it (Rakudo: `.cache`, `.list`, binding to `@`).
    pub fn mark_cached(&mut self, v: Value) {
        if self.lazy_pending(v) {
            let r = v.heap_ref();
            let f = self.heap.header(r).flags();
            self.heap.set_flags(r, f | LF_CACHED);
        }
    }

    /// `.cache` of a pending lazy list: it keeps what it reifies
    /// ([`mark_cached`](Self::mark_cached)) and is a List from now on
    /// (Rakudo's `.cache` returns a List; a lazy one stays lazy). The
    /// object itself changes, so a Seq that was `.cache`d answers `(List)`
    /// to `.WHAT` too (recorded in known-divergences.txt).
    pub fn cache_lazy(&mut self, v: Value) {
        if self.lazy_pending(v) {
            let r = v.heap_ref();
            let f = self.heap.header(r).flags();
            self.heap.set_flags(r, (f | LF_CACHED) & !LF_SEQ);
        }
    }

    /// Drops the generator of a pending lazy list (the list is assigned
    /// anew); the coroutine is left to the collector. A busy generator
    /// (running, or waiting inside a source it reads) is cancelled
    /// instead: it ends quietly at its next `take` or step.
    pub fn unlazy(&mut self, l: Value) {
        if self.lazy_pending(l) {
            let g = self.lazy_gen(l);
            if self.heap_kind(g) == kind::CORO && self.field(g, cw::TARGET).same(l) {
                self.set_field(g, cw::TARGET, Value::EMPTY);
                match self.coro_state(g) {
                    state::SUSPENDED | state::NEW => self.set_coro_state(g, state::DONE),
                    state::DONE => {}
                    _ => self.set_coro_flag(g, CF_CANCELLED),
                }
            }
            self.finish_lazy(l);
            let r = l.heap_ref();
            let f = self.heap.header(r).flags() & !crate::object::LF_ISLAZY;
            self.heap.set_flags(r, f);
        }
    }

    /// `take v`: appends `v` to the running generator's list and suspends
    /// it once the consumer has what it asked for (`Err(Ctl::Yield(v))`;
    /// `v` is `take`'s result when the generator resumes).
    pub fn take_value(&mut self, v: Value) -> VmResult<Value> {
        let g = self.coro;
        if g.is_empty() || self.coro_kind(g) != ckind::GEN {
            return Err(self.throw_bt(Bt::X_ControlFlow, "take without gather"));
        }
        if self.coro_flag(g, CF_CANCELLED) {
            // Its list was assigned anew: end it (see `interp::yield_gen`).
            return Err(Ctl::Yield(v));
        }
        let l = self.field(g, cw::TARGET);
        if self.kind_of(l) != kind::LIST {
            return Err(self.throw_bt(Bt::X_ControlFlow, "take without gather"));
        }
        let lf = self.heap.header(l.heap_ref()).flags();
        if lf & LF_SINK != 0 {
            // Sink context: the values are not kept.
            if self.heap_kind(v) == kind::SLIP {
                self.need_all(self.field(v, 0))?;
            }
            return Ok(v);
        }
        self.append_slipping(l, v, lf & LF_ARRAY != 0)?;
        let want = self.field(g, cw::WANT).as_int();
        if want >= 0 && self.list_len(l) >= want as usize {
            return Err(Ctl::Yield(v));
        }
        Ok(v)
    }
}
