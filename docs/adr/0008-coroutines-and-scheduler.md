# ADR 0008: Coroutines, lazy lists and the cooperative scheduler

Status: accepted (2026-12-02)

## Context

`docs/design.md` ("Coroutines and concurrency") asks for one coroutine
mechanism under `gather`/`take`, `start`/`await` and `whenever`, with heap
frames, no Rust recursion per Raku call, Rust never calling Raku code
(builtins return *call requests*), suspension never crossing a Rust frame,
a cooperative scheduler on one core, and ISRs that only push into the HAL's
event ring (ADR 0005). Frames are heap objects (`vm-core::interp`) and were
freed eagerly on return; heap rules are ADR 0003.

## Decision

### Coroutine objects

A coroutine is a heap object (`kind::CORO`, 10 traced words,
`vm-core::coro`) owning a chain of heap frames:

| Word | Field |
| --- | --- |
| `TOP` | top frame while not running |
| `RESUMER`, `PARENT` | generator: the frame chain and coroutine that resumed it |
| `TARGET` | generator: the lazy list it fills; task: its Promise |
| `LINK` | next in the run queue or a waiter list (intrusive: queueing never allocates) |
| `BODY`, `ARG` | what to start (cleared once started; a step generator keeps them) |
| `INFO` | state (NEW, RUNNING, SUSPENDED, PARKED, READY, DONE), kind, flags (`CF_DIED`, `CF_CANCELLED`, `CF_STALE`, `CF_YIELDED`) and the scheduler epoch it last ran in |
| `WANT` | generator: suspend at `take` once the list has this many elements; once it died, its exception |
| `WAITERS` | coroutines waiting for this busy generator |

Kinds: **GEN** (`gather`), **TASK** (`start`), **ROOT** (the code
started by `Vm::start_call`; it gets a coroutine object only the first time
it must park, so programs that never wait pay nothing) and **STEP** (a
step generator, below: the same object without a frame chain of its own).

The interpreter's state is `vm.frame` (current chain) and `vm.coro`
(current coroutine, EMPTY for a root without an object). **Switching
coroutines is switching these two words**; the dispatch loop then simply
continues with the new chain's top frame. Nothing is suspended in Rust.

### Switching protocol

* **Resume** (start or continue `c`): `vm.coro = c`; a NEW coroutine enters
  its body with an empty caller (`F_CALLER` EMPTY), otherwise `vm.frame =
  c.TOP` and the chain continues by delivering nothing (`RET_DISCARD`) to
  its top frame.
* **Yield** (`take`, generators only): the result is stored in the
  caller's register (or a continuation frame's `R1`), `TOP = vm.frame`,
  state SUSPENDED, then the resumer's chain is current again.
* **Park** (`Ctl::Block`): the native already put the coroutine in a
  waiter list, the run queue or the timer list; `TOP = vm.frame`, state
  PARKED, `vm.frame = EMPTY`; the scheduler picks the next coroutine.
* **Finish**: a chain that runs out of frames returns into its coroutine:
  the root context ends `run` with `Status::Done`; a task keeps its
  Promise; a generator completes its list and its resumer continues.
* **Exceptions** unwind frame by frame as before; past a chain's last frame
  a generator's exception continues unwinding in its resumer's chain (the
  consumer sees it, with ordinary CATCH semantics), a task's breaks its
  Promise (`await` rethrows it), the root's is uncaught (`Status::Error`).
  `exit` inside a task ends the program.

### Retry: how suspension meets natives and instructions

Operations that cannot complete yet return a new `Ctl` instead of
blocking: `Ctl::Reify(list, n)` (a lazy list needs `n` elements first) or
`Ctl::Block` (the current coroutine registered as a waiter); `take` returns
`Ctl::Yield(v)`. They must be returned **before any side effect**, because
the operation is **retried from the start** when its coroutine continues:

* an instruction rewinds its pc to itself (frame flag `FF_RETRY`, so a
  throw while it waits is matched against handler ranges at that pc);
* a native called by a call instruction (`CALL`, `CALLM`, `CALLV`,
  `CALLMV`, `SMATCH`) rewinds that instruction like any other: its
  arguments are still in the frame's registers (ADR 0015 D3, 2026-12-03;
  before, it pushed a recall frame and two Lists on every wait);
* a native called from a call request pushes a *recall* continuation
  frame (`CONT_RECALL`) holding the callee and its arguments (positional
  List, named Hash), which re-issues the call through an ordinary call
  request;
* a continuation stays on top of its chain and re-runs with its saved
  result (`RET_DISCARD` does not overwrite `R1`).

So call requests and coroutines compose: suspension happens only between
Rust frames, and a continuation chain is just part of a frame chain.

### Lazy lists

A lazy list is a `LIST` with flag `LF_LAZY` whose word 2 holds its
generator instead of the capacity (header scan 3; the capacity is the
element buffer's scan count, an invariant of every list). `take` appends to
the generator's list and yields once it has `WANT` elements; reifying
everything (`WANT` = all) therefore runs a generator to completion without
a switch per element. Elements reified so far are kept in the list (unless
a `for` loop consumes it, below). When the generator finishes the flag is
cleared and the capacity restored. `LF_ISLAZY` marks `.is-lazy` lists
(infinite sequences, `.lazy`), which are never reified eagerly: `.gist`
prints `(...)` (`[...]` for an Array), natives throw `X::Cannot::Lazy` or
hand over to lazy prelude versions, and assigning one to an Array makes
the Array lazy (a step generator reading an iterator over the source).

**Step generators.** Lazy lists whose elements come from a callable
rather than a `gather` body — lazy `map`/`grep` (and `batch`, `skip`,
`kv`, `pairs`, `flat`, `unique` over `.is-lazy` lists, `Z` with a lazy
operand), `x xx *`, `.lazy`, lazy Arrays and the `lazy` prefix — have a
STEP coroutine as their generator: `BODY(ARG)` returns the next value (a
Slip contributes its elements) or `IterationEnd`. When such a list must be
reified, the interpreter calls the step **in the consumer's coroutine**
through a call request whose continuation (`CONT_STEP`) appends the value
and requests the next step until the list has what was asked for, then
lets the waiting operation retry. So no coroutine switch happens per
element, and a `take` inside a `map` callback reaches the consumer's
`gather` (Rakudo's map is a pull iterator in the consumer, too). A step in
progress is RUNNING (`PARENT`: the coroutine running it, for the
"reifying from inside its own generator" check); other readers wait in
its `WAITERS`; if the callable dies, unwinding past the `CONT_STEP` frame
ends the generator. The infinite sequence operator keeps a GEN body of its
own, because in Rakudo a `take` in a sequence's generator block adds a
value to the sequence. `.lazy` and lazy Arrays use the `&__next` native
over an iterator (`Vm::make_iter_consuming`) as their step.

**Consumption (single pass).** A `for` loop over a lazy Seq that nobody
has read yet (no elements reified, not an Array, not cached) takes its
idle generator over (`Vm::steal_lazy`): the generator's `TARGET` becomes a
private list (`LF_STREAM`) that the iterator empties each time it has
read everything in it, so iterating an infinite Seq runs in constant
memory, as in Rakudo. The Seq itself is left *consumed* (its generator's
`TARGET` is another list): reading it again throws `X::Seq::Consumed`.
`.cache`, `.list` and binding to an `@` parameter mark a Seq `LF_CACHED`
(it keeps its elements and `for` iterates the cache); so does any read
that reifies elements before the loop (indexing, `.head`, `.elems`).
**Sink context** iterates a lazy Seq for its side effects (`gather { ... };`,
`f();` returning one, the last statement of a loop body or of a `gather`
body), streaming through a private list whose `take`s are discarded
(`LF_SINK`). A generator that **died** keeps its list pending and its
exception in `WANT`: reading past what it produced throws the exception
again instead of reading as complete. The dispatch loop keeps these paths
out of its RAM-placed code: `ITER` of a pending lazy list, `SINK` of one
(or of a Promise) and `@$seq` reach the natives `&__iter`, `&__sink` and
`.cache` through ordinary call requests.

Rust code meets lazy lists at a few funnels: natives get pending lazy
positional arguments reified first unless registered "lazy-ok"
(`register_*_lazy`: `head`, `list`, `.lazy`, output, the `Mu` basics, ...;
the check is skipped entirely until the first lazy list exists), and
indexing, iteration (`NEXT`), truthiness, list assignment, flattening,
formatting, `eqv`, `cmp` and numification ask for exactly the elements they
read with `Vm::need_elems` / `need_all`. A generator reified by another
coroutine while it is parked makes the second consumer wait in its
`WAITERS`; reifying a list from inside its own generator throws.

### The scheduler

* **Run queue**: FIFO of READY coroutines, linked through `LINK`.
* **Timers**: a list of `kind::TIMER` objects `[next, target, deadline]`
  sorted by HAL microseconds (`Clock::now_us`); a target is a coroutine to
  wake (`sleep`) or a Promise to keep (`Promise.in`, `Promise.at`).
* **Promises** (`kind::PROMISE`: status, value, waiters, flags): resolving
  one moves its waiters to the run queue. `start` and timer Promises are
  vowed (only the VM resolves them).
* `Vm::run(hal, budget)` runs the current chain; when it is EMPTY the
  scheduler drains the HAL's events into their subscriptions (ADR 0009;
  events nobody subscribed to are dropped), fires due timers and resumes the next ready
  coroutine. When nothing is ready and the root has not finished, `run`
  returns **`Status::NeedsEvent`**; `Vm::next_deadline()` is the earliest
  timer. The port then calls `hal.wait_for_event(vm.next_deadline())` and
  `run` again. `Wake::Exhausted` (virtual-time HALs only) with no deadline
  means nothing can ever wake the program: `port-host` reports a deadlock.
* Scheduling is cooperative: a task runs until it parks or ends. `start`
  only queues; the root keeps running until it waits. When the root ends,
  `run` returns `Done` and queued tasks are abandoned (as Rakudo exits with
  unfinished threads); in the REPL they continue during later lines.
* `Vm::yield_now` (`&__yield`) puts the current coroutine at the back of
  the run queue once; `react` uses it when it ended while its whenevers
  were being set up, so the pumps of its closed taps run and end instead
  of piling up in the run queue.
* A **sunk `start`** (`start { ... };`, `f();` returning one): its Promise
  gets `PF_SUNK`, and if the task dies the program ends with the
  exception, like an exception escaping a detached task (Rakudo 6.d
  reports it as unhandled). `.then`, `allof` and a Promise that is stored
  or awaited are not reported.
* **Cancellation and reset.** Assigning to a lazy Array whose generator is
  busy (running, or parked inside it) cancels the generator
  (`CF_CANCELLED`): at its next `take` its chain is dropped and its
  resumer retries, reading the Array's new contents. `Vm::reset` (REPL
  error recovery) drops every queue and bumps the scheduler epoch; a
  generator that was busy in an older epoch can never continue, and
  reading its list throws instead of waiting forever (`CF_STALE`).
* Idle cost: an empty run queue and timer list are three words; queueing,
  waking and firing timers never allocate. Parking allocates only a TIMER
  (16 bytes) per `sleep` and, once, the root's coroutine object.

**`whenever`** (ADR 0009). The scheduler's event drain (`Vm::poll_hal`)
hands each event to the open subscriptions of its source (a VM list, a GC
root) and resumes the coroutine parked on each: the "pump" of a Supply
tap, a *detached* task (no Promise; an exception escaping it is uncaught)
that emits the event to the tap, so the `whenever` body runs on it.
`react` parks its coroutine on a Promise until `done`, which `NeedsEvent`
already supports: no deadline and an empty run queue mean "wait for an
event".

### GC reachability

Roots: `vm.frame`, `vm.coro`, the root's coroutine object, the run queue,
the timer list and the open HAL event subscriptions (ADR 0009). Everything
else is reachable only through values: a suspended generator through its
lazy list's word 2, a waiting coroutine through the Promise or generator
it waits on. A coroutine nobody can reach
(an abandoned `gather`, a task awaiting a Promise that is itself garbage)
is collected with its frames. Frames still belong to exactly one chain and
nothing else points into one, so eager freeing on return stays valid: a
suspended coroutine holds only its own top frame, and a resumer chain is
frozen while its generator runs.

### Language surface

`gather` and `start` compile their block to a closure passed to `&__gather`
/ `&__start` (a `gather` body sinks its last statement, as in Rakudo);
`lazy EXPR` passes a thunk to `&__lazy-thunk`, which runs it when the
first element is read; `eager` calls `.eager`. `take` calls `&__take`
(`take |@x` with a flat call, so its elements are the arguments: one is
taken as it is, several as a List; `take slip(...)` passes a Slip, which
flattens). `SINK` handles lazy Seqs and `start` Promises as well as
Failures.
No new instructions: the bytecode format is unchanged (ADR 0007 stays at
1.1). The prelude provides `await` of lists, `Promise.then/allof/anyof`,
lazy `map`/`grep` over lazy or infinite sources and infinite `...`.

## Consequences

* One mechanism, no Rust recursion, no allocation in the idle scheduler,
  `no_std` without atomics; board ports only need `wait_for_event` with a
  deadline.
* Natives must not have side effects before returning `Reify`/`Block`;
  lazy-ok natives must call `need_elems` before reading a list.
* A lazy Seq iterated by `for` or sunk is consumed (constant memory,
  `X::Seq::Consumed` on a second read, as in Rakudo); other reads cache
  it. `map`/`grep` over finite lists stay eager (their Seqs can be read
  again); `.raku` of an `.is-lazy` list prints `(...)`; exceptions from
  `await` are not mixed with `X::Await::Died` (see `known-divergences.txt`).
* Step generators make lazy `map`/`grep` chains cheap (no coroutine or
  frame chain per stage, no switch per element).
* Timing is cooperative: a long computation delays every other task and
  timer (`docs/design.md`: no hard real-time).
* The RAM-placed dispatch loop gains one cold call (`interp::reenter`, in
  `ports/qemu/ram-func-allow.txt`).
