# ADR 0009: Supplies, react/whenever and HAL event subscriptions

Status: accepted (2026-12-02)

## Context

`docs/design.md` ("react / whenever and interrupts", "HAL and MMIO") wants
Raku's `react`/`whenever` wired to interrupts and timers: ISRs only push
into a fixed-size ring (ADR 0005), the scheduler drains it and runs the
matching `whenever` bodies, a full ring drops new events and counts them
per source (`$button.dropped`), and the README example must run on the
host deterministically. ADR 0008 built one coroutine mechanism and a
cooperative scheduler, and left an interface for `whenever`: event
subscriptions looked up by the scheduler's drain. Rules that still hold:
Rust never calls Raku code, suspension never crosses a Rust frame, ISRs
never allocate, the core is `no_std` without CAS.

## Decision

### Supplies are prelude code; taps are synchronous

`Supply`, `Supplier`, `Tap`, `react`, `supply` and `whenever` are written
in Raku (`crates/prelude/raku/core.raku`), as `docs/design.md` asks for
builtins that call closures. Semantics follow Rakudo:

* A Supply holds a *tapper*: the producer, run once per tap with the
  tap's `__Subscriber` (`emit`, `done`, `quit`, closers). On-demand
  Supplies (`Supply.from-list`, `supply { }`, `Supply.interval`, pin
  edges, `Promise.Supply`) run their producer per tap; a `Supplier`'s
  Supply is live (every tap shares its emissions).
* Values reach a tap **synchronously**: `emit` calls the tap's callback.
  `Supply.from-list(1, 2).tap(&say)` prints before `.tap` returns, an
  exception in a callback propagates to the emitter, a tap without
  `quit` rethrows the failure where it happened.
* Combinators `map`, `grep`, `head`, `merge`, plus `list`, `Promise`,
  `wait`, `act`, `List.Supply`/`Any.Supply` (for `whenever @list`).
  `head` closes its upstream tap; `emit` into a closed supply block ends
  the block (as in Rakudo, which stops an endless `supply { loop { emit
  ... } }` at its next `emit`).

### react, supply and whenever

* `react BLOCK` compiles to `&__react(-> $¢react { BLOCK })` and `supply
  BLOCK` to `&__supply(...)`: the block gets the block's **state** as a
  hidden parameter (`$¢react` is not a name Raku code can write).
  `whenever SRC BLOCK` compiles to `&__whenever($¢react, SRC, BLOCK,
  LAST, QUIT)` and `emit`/`done` to `&__emit`/`&__done` with the state —
  all resolved **lexically**, so `whenever` outside a react or supply
  block is a compile error (Rakudo's message), and `emit`/`done` there
  are runtime `X::ControlFlow` errors. Lexical resolution also works
  where dynamic variables would not (MicroRaku resolves `$*FOO`
  lexically, ADR 0008).
* The state (`__ReactState`) is Rakudo's "protect or queue on
  recursion" lock: a body runs at once unless another body of the same
  react is running (on any coroutine, possibly parked in a `sleep`), in
  which case it is queued and runs afterwards, in order. Bodies of one
  react therefore never interleave; the react block itself holds the
  lock while it sets up, so synchronous sources run after it.
* `done` marks the state finished, closes every whenever's tap and
  throws `CX::Done` to end the running body (caught by the state). A
  react also ends when every whenever's Supply is done (`LAST` phasers
  run then). An exception in a body (or a quit without a handling
  `QUIT`) closes the taps and is rethrown from `react`. `QUIT` works like
  `CATCH`: it handles the exception only through a `when`/`default` that
  matches (the compiler appends a call of `&__quit-unhandled` to the
  phaser so the prelude can tell). In a supply block, `done` and failures
  go downstream instead.
* `react` waits with `await` on the state's Promise, so a react blocks
  its coroutine only: it nests in `start`, in other reacts, in loops.

### HAL events: subscriptions the scheduler fills

`vm-core::events`. A **subscription** (`kind::EVSUB`, 32 words: 3 traced,
the rest raw) is opened by a native for a pin's edges
(`subscribe_pin`) or a HAL periodic timer (`subscribe_timer`), and lives
in the VM's subscription list, a GC root:

| Word | Field |
| --- | --- |
| `NEXT` | next open subscription |
| `WAITER` | coroutine parked in `next_event` |
| `CONSUMER` | the coroutine that reads it |
| `INFO` | source (`SourceId`), edges, closed flag |
| `HEAD`, `LEN`, `DROPPED` | its event buffer and VM-side drops |
| `LAST` | the code of the event `next_event` returned last (ADR 0015 D3) |
| ring | 8 × `[timestamp lo, hi, code]` |
| `DUE`, `PERIOD` | a timer's next due time (2 words, none for a pin) and period, set at subscribe time and advanced per event (ADR 0015 D5) |

Amended by ADR 0015 D5 (2026-12-03): the two timer words let the idle
collector see `Supply.interval`'s HAL timers, which the scheduler's own
timer list does not (`Vm::next_hal_due`); the subscription stays 9 blocks.

* The scheduler's drain (`poll_hal`, before it picks a coroutine) moves
  each HAL event into the buffer of every open subscription of its source
  and edge, and wakes the waiting coroutine. Events nobody subscribed to
  are dropped, as before. Draining, buffering and waking **never
  allocate**; ISRs still only push into the ring.
* A tap of an event Supply is a **pump**: a *detached* task (no Promise,
  `Vm::spawn_detached`) looping on `&__event-next`, which returns the
  next buffered event's Instant or parks the pump until one arrives
  (`Ctl::Block`, retried as in ADR 0008), and emitting it to the tap.
  Amended by ADR 0015 D3 (2026-12-03): the edge is read afterwards with
  `&__event-edge` (True rising, False falling, Nil for a timer, from the
  subscription's `LAST` word: the buffer slot just read may be
  overwritten by the next drain), `Supply.interval`'s pump waits with
  `&__event-tick` (True, no Instant), and `.edges` builds each Edge with
  the prelude-private `&__instance(Edge, pin, rising, at)` instead of
  `Edge.new` with named arguments. So the runtime's own path allocates 16
  B per `.rising` event (the Instant), 48 B per `.edges` event (with the
  Edge) and nothing per tick, net (`crates/port-host/tests/react.rs`). The `whenever` body thus runs on the pump's coroutine, under
  the react's lock. An exception escaping a detached task is uncaught
  (the program dies, as an unhandled exception on Rakudo's thread pool
  does); inside a react the lock catches it first.
* **Back-pressure: overflow happens in the HAL ring.** The drain stops
  while some subscription's buffer is full and its consumer is READY (it
  will make room before the next drain), leaving the rest in the ring,
  whose per-source counters then count real overflow. Only a consumer
  parked elsewhere (a body sleeping) can lose events in the VM; they are
  counted per subscription and kept per source after it closes.
  `$pin.dropped` = the HAL's count for the pin + the VM's.
* **Pins**: the HAL listens to the union of the edges of the pin's open
  subscriptions (`pin_listen` on every open and close).
* **Timers**: `Supply.interval` takes a HAL timer id from a 32-bit
  bitmap (`timer_start(id, delay, period)`: absolute schedule, no drift;
  delay 0 fires at once, as Rakudo's does). With no free HAL timer (or a
  HAL without timers) the prelude falls back to the scheduler's timers on
  the same absolute schedule (`&__sleep-until`). The QEMU port has 16 HAL
  timers driven by a real interrupt (ADR 0006, "The board's event path"),
  like `hal-fake`, so tier 1 takes the same path as the host.
* **Closing** (a tap closed, a react ended) cancels the HAL timer or
  narrows the pin's listening, frees the timer id, and wakes the pump,
  whose `&__event-next` then returns Nil so it ends. So a react's end
  releases everything it subscribed. `Vm::reset` moves open
  subscriptions to a dead list released at the next `run` (it has no
  HAL to call).
* With only pins subscribed, a parked react has no deadline: `run`
  returns `NeedsEvent`, `next_deadline()` is `None`, and the port waits
  for any event (`wait_for_event(None)`); `Wake::Exhausted` on a virtual
  HAL is a deadlock (`port-host` reports it).
* Promises as sources (`whenever Promise.in(3)`) pump on a task awaiting
  the Promise; they need no subscription.

### Board, now, Instant and Duration

* `use Board` (prelude module `Board.raku`): `Pin.new($n, :out)`,
  `Pin.new($n, :in, :pull-up)` / `:pull-down`, `.set`, `.high`, `.low`,
  `.toggle`, `.read` (Bool), `.value` (1/0), `.rising` / `.falling`
  (Supplies emitting the Instant of each edge), `.edges` (`Edge`
  objects: `.pin`, `.rising`, `.falling`, `.at`) and `.dropped`. HAL
  errors become exceptions (`cannot set pin: pin is not configured for
  this operation`). Classes declared in a module are now the globals
  `Module::Name` (`use Module` aliases the short name), so `Pin` exists
  only after `use Board` and never clashes with a program's own class.
* `now` returns an **Instant** of the HAL clock: a new heap kind
  `INSTANT` (an `f64` of seconds; flag `TF_DURATION` makes it a
  **Duration**), with builtin classes `Instant` and `Duration` (Cool,
  Real, Numeric). Arithmetic follows Rakudo (Instant − Instant is a
  Duration, Instant ± Real an Instant, Duration ± Real a Duration, the
  rest Num); they print like Rakudo's (`Instant:1.2`,
  `Duration.new(2.0)`). The epoch is the HAL clock's (boot), not TAI
  1970: `Instant.from-posix($s)` is simply the Instant at `$s`.

### Host

`port-host` gains `--event-queue N` (hal-fake's ring capacity),
`--trace-pins` (the pin write log on stderr at exit, `<µs> pin.set
pin=<n> level=<0|1>`) and `--hal-trace FILE` (hal-fake's full trace).
`examples/blink.raku` and `examples/button.raku` (+ `button.events`) run
deterministically on the virtual clock.

## Consequences

* No bytecode change (ADR 0007 stays at 1.1): new kinds and natives
  only. The value tag scheme (ADR 0002) is unchanged.
* Idle and event paths do not allocate; a burst larger than a
  subscription's buffer waits in the HAL ring, so overflow is counted
  where the design puts it.
* Each tap of an event source costs a coroutine (a few frames) and a
  128-byte subscription; each react a state object and a Promise.
* The prelude grows (Supplies, react, Board): boot runs ~1.5M more
  instructions on the M33 (image verification and class set-up) and
  the VM's flash grows by the new natives. Loading `Board` only on `use
  Board` would need lazily loaded prelude images (future work).
* Known gaps: `LAST`/`QUIT` phasers are compiled as closures beside the
  whenever block, so they cannot see variables declared inside it;
  Supply `.list` is eager (waits for done; Rakudo returns a lazy Seq);
  exceptions out of `react` are the original exception (Rakudo mixes in
  `X::React::Died`); no `Channel`, `Supply.on-demand`, `.throttle`,
  `.batch` etc.; console and UART sources are not exposed yet.
