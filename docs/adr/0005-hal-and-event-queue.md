# ADR 0005: HAL traits, event queue and the host fake

Status: accepted (2026-12-02). Amended by ADR 0017 D6 (M8 step 2,
2026-12-04): `hal-fake` counts output writes per pin
(`take_pin_activity`) and its pin-write log can be turned off
(`FakeConfig::pin_log`, on by default).

## Context

`docs/design.md` ("HAL and MMIO", "react / whenever and interrupts",
"Toolchain swappability") asks for a synchronous VM-facing HAL, an event queue
that ISRs fill and the scheduler drains, per-source overflow counters visible
to Raku (`$button.dropped`), a `Console` for test output and the REPL, MMIO
access for `repr('MMIO')`, and a host fake with a virtual clock and event
scripts so `react` / `whenever` tests are deterministic. The core must build on
stable Rust for `thumbv8m.main-none-eabihf`, `riscv32imac` and `riscv32imc`
(no atomic CAS), with no target-specific code.

## Decision

### `hal` crate (`no_std`, no `alloc`)

**One object-safe trait.** `Hal` is a blanket supertrait of seven small
traits; the VM stores `&mut dyn Hal`:

| Trait | Methods | Default |
| --- | --- | --- |
| `Clock` | `now_us(&self) -> u64` | required |
| `Pins` | `pin_configure(pin, PinMode, Pull)`, `pin_set`, `pin_read`, `pin_toggle`, `pin_listen(pin, Edges)`, `pin_pull(pin, Pull)` | `Err(Unsupported)` |
| `Timers` | `timer_slots()`, `timer_start(id, delay_us, period_us)`, `timer_cancel(id) -> bool` | `Err(Unsupported)` / 0 slots |
| `Uart` | `uart_configure(uart, baud)`, `uart_write -> usize`, `uart_read -> usize`, `uart_listen(uart, bool)` | `Err(Unsupported)` |
| `Mmio` | `mmio_read32(addr)`, `mmio_write32(addr, value)` | `Err(Unsupported)` |
| `Console` | `console_write(&[u8])`, `console_flush()`, `console_read(&mut [u8]) -> usize`, `console_listen(bool)`, `console_write_str` | write required; read 0, listen `Err(Unsupported)` |
| `Events` | `poll_event() -> Option<Event>`, `wait_for_event(Option<u64>) -> Wake`, `events_dropped(SourceId) -> u32`, `events_dropped_untracked() -> u32` | required; untracked 0 |

- Methods carry a domain prefix (`pin_`, `timer_`, ...) so one `dyn Hal` has
  no name clashes. Code needing one part takes e.g. `&mut dyn Console` and
  gets it from `&mut dyn Hal` by trait upcasting (stable since Rust 1.86;
  our MSRV is 1.90).
- Optional peripherals default to `HalError::Unsupported`, so a port (a
  board without UARTs, say) implements only what exists.
- Every call is non-blocking except `console_write` (test output and `say`
  must not be lost) and `wait_for_event` (the scheduler's sleep).
- Errors are a plain `HalError` enum with `as_str()` for exception messages;
  no `core::fmt` on board paths. `Debug` derives are behind
  `cfg(test)` or the `debug` feature (enabled by `hal-fake`).
- Timers are identified by ids `0..timer_slots()` that the VM allocates.
  Periodic timers keep an absolute schedule (`start + delay + k * period`);
  delay 0 fires immediately (Raku's `Supply.interval` emits at once).
- MMIO is safe at the trait level: boards check an allow-list and return
  `BadAddress` instead of faulting. Only 32-bit aligned access for now.
- Input lines for the REPL: `LineReader<N>` (no allocation; CR, LF, CRLF;
  backspace erases one UTF-8 character; overflow keeps a prefix that never
  ends in a partial UTF-8 character, discards the rest of the line, and
  flags it).
- Console input is an event source when asked for: `console_listen(true)`
  makes each arrival push `EventKind::ConsoleRx` (source
  `SourceId::console()`, no payload; the bytes stay in the console buffer for
  `console_read`). The REPL's idle loop and Ctrl-C during a `react` sleep in
  `wait_for_event` and wake on it. A HAL may coalesce arrivals into one event.

**Events.** `Event { timestamp_us: u64, source: SourceId, kind: EventKind }`
is 16 bytes and `Copy`. `SourceId` is a `u16`: kind in the top 4 bits (pin,
timer, uart, console, custom), index in the low 12; `0` is `SourceId::NONE`.
`EventKind` is `PinRising | PinFalling | TimerFired | UartRx(u8) | ConsoleRx |
Custom(u16)`. Timestamps are 64-bit microseconds and never wrap in practice.
Indices are at most 4095, so a HAL exposes at most 4096 pins, timers or UARTs;
the infallible constructors only `debug_assert` this, and `SourceId::try_new`
checks it for untrusted input (the C ABI).

**No stale events.** Reconfiguring a source removes its no-longer-wanted
queued events before the call returns, so the scheduler never has to tell an
old event from a new one (important because the VM reuses timer ids when a
`react` ends and another starts):

| Call | Removes queued events of |
| --- | --- |
| `timer_start(id, ..)`, `timer_cancel(id)` | that timer |
| `pin_configure(pin, ..)` | that pin |
| `pin_listen(pin, edges)` | that pin, for edges not in `edges` |
| `pin_pull(pin, pull)` | nothing: it changes a listening input's pull and keeps its events (added 2026-12-03, M3: a floating pin pulled the other way is the board tests' wire-free edge source) |
| `uart_listen(uart, false)` | that UART (the bytes are discarded) |
| `console_listen(false)` | the console (input stays readable) |

We rejected tagging `TimerFired` with a generation number returned by
`timer_start`: it fits in `Event`, but every consumer (scheduler, C ABI)
would have to track and compare generations, and it does not cover pins or
UARTs. Purging keeps the rule in one place, the HAL, at the cost of an
`O(N)` compaction inside one critical section per reconfiguration, which is
rare and bounded by the ring size.

`wait_for_event(deadline)` returns `Wake::Event` (something to poll),
`Wake::Deadline`, or `Wake::Exhausted` (no deadline and nothing can ever
arrive; only virtual-time HALs return it, so the host scheduler can report a
`react` block that can never progress instead of hanging).

**Race-free sleep on boards.** `wait_for_event` must check the queue and
execute WFI inside **one** critical section
(`critical_section::with(|cs| if ring.is_empty_in(cs) { wfi() })`), never
"check, then sleep": an ISR that pushes in between would leave its event
unhandled until an unrelated interrupt, possibly forever on a tickless board.
With interrupts masked (PRIMASK on Cortex-M, `mstatus.MIE` on RISC-V), WFI
still wakes on a pending enabled interrupt, which runs once the section ends.
This assumes the `critical-section` implementation only masks interrupts. A
multi-core implementation that also holds a hardware spinlock (RP2350 with
both cores running) must not sleep inside it, since the other core could
never push; such a port sleeps with WFE outside the section and producers
execute SEV after pushing. The core crate stays single-core for now
(`docs/design.md`), so the first ports use the simple pattern.

**`EventRing<const N: usize, const S: usize = 8>`.** A fixed-size FIFO ISRs
push into and the main loop pops from:

- State is `critical_section::Mutex<Inner>` where `Inner` holds only `Cell`s
  (`[Cell<Event>; N]`, head, length, drop table). No `RefCell` (no borrow
  panics), no `unsafe`, no atomics, no CAS; it compiles to plain loads and
  stores between `critical-section` acquire/release on riscv32imc and
  thumbv8m (measured: ~0.2 KB for push+pop+dropped at `opt-level="z"`).
- `const fn new()`, so it lives in a `static`. RAM is `16*N + 6*S + ~16` bytes.
- Full ring: the **new** event is dropped (the oldest, already-observed
  history is kept) and the counter for its source increments, saturating.
  Up to `S` sources get their own counter: ports reserve one with
  `track(source)` when the VM subscribes to a source Raku can query
  (`pin_listen`, `uart_listen`), so `$button.dropped` is exact however many
  other sources overflow; unreserved sources claim a free counter on their
  first drop. Drops that find the table full are counted in
  `dropped_untracked()`, surfaced to the VM as
  `Events::events_dropped_untracked()` (non-zero means some `dropped` values
  are lower bounds, and the VM can warn).
- `purge(source)` and `retain(keep)` remove events in place, preserving
  order (the "no stale events" rule).
- `push_in`, `pop_in`, `len_in`, `is_empty_in`, `purge_in` and `retain_in`
  take an existing `CriticalSection` token for callers already inside one
  (notably the race-free sleep).
- `set_limit(n)` (added 2026-12-02) lowers the usable capacity at run time
  (clamped to `1..=N`; the default is `N`), so one static ring can model a
  smaller queue: the QEMU port runs programs that ask for
  `--event-queue 8` (`hal-fake`'s `queue_capacity`) this way. A lowered
  limit drops like a full ring and keeps what is already queued.

### `hal-fake` crate (std)

- `FakeHal` implements every trait. Its clock is virtual: time advances only
  in `wait_for_event` (to the next scripted stimulus or timer firing, never
  past the deadline) and in `advance_to` / `advance_by`. It never sleeps.
- Deterministic order: happenings in time order; at equal times, script
  entries in script order, then timers in id order.
- The queue has `EventRing`'s semantics (drop newest, per-source counters)
  with a runtime capacity (`FakeConfig::queue_capacity`, default 32) so tests
  can provoke overflow cheaply; the per-source table is unbounded. It purges
  stale events exactly as the trait contract says. `FakeConfig` sizes are
  checked against the 4096-source limit.
- A periodic timer whose next firing would overflow the 64-bit clock stops
  instead of refiring at `u64::MAX`; `timer_start` rejects a first firing
  past the end of time with `InvalidConfig`.
- Event scripts (`Script`): `at 500ms pin 15 falling`, `at 1.2s uart0 rx
  'a'`, `after 10ms console "say 1\n"`, `at 3s mmio 0x4000_0000 = 7`,
  `at 4s custom 1 42`; `rising` / `falling` always produce one edge, `high` /
  `low` only on change. Times are exact integer microseconds. Scripts are
  validated against the fake's configuration on load (with line numbers).
- Pins: modes, pulls (pull-up idles high), listened edges; every output write
  is logged with its virtual time (`pin_writes`, `pin_history`).
- MMIO: a `MmioMap` of read-write / read-only / write-only registers, plus a
  simulated RP2350 SIO block at `0xD000_0000` (`CPUID`, `GPIO_IN`,
  `GPIO_HI_IN`, `GPIO_OUT` and its `SET`/`CLR`/`XOR` aliases) wired to the
  simulated pins.
- Console: capture, stdout, or both; input from the script or
  `push_console_input`. While `console_listen(true)`, each input queues one
  `ConsoleRx`, so a scripted `at 1s console "x\n"` wakes `wait_for_event`
  at 1 s even if a timer is due later; without listening, input lands in the
  buffer silently (like UART bytes without `uart_listen`).
- Trace: every call, stimulus and purge as `TraceEntry`, rendered as text
  (`500000 pin.set pin=25 level=1`) or JSON lines. Byte payloads are exact:
  UTF-8 text stays readable, other bytes render as `\xHH` (text) or the JSON
  value becomes an array of byte values, so different data never produces
  the same trace. Hand-written rendering; no serde.

## Consequences

- `hal` gains its first dependency, `critical-section` (already a workspace
  dependency; ADR 0001 said `hal` had none). It is a tiny, `no_std`,
  dependency-free crate. Every final binary that uses `EventRing` must provide
  a `critical-section` implementation (`cortex-m`/`rp235x-hal` on boards,
  `critical-section/std` in host tests). `portable-atomic` is not needed.
- `hal-fake` does not use `EventRing`, so host binaries need no
  `critical-section` implementation unless they use the ring themselves
  (`vm-capi` probably will, to let C ports push events from ISRs).
- A UART byte is one event; a high-rate UART fills the queue. Ports that
  expect bulk input should buffer in the driver and use `uart_read`, or
  raise `N`.
- Console input wakes the scheduler only while listened to; the VM decides
  when (REPL idle, or a running `react` that should honour Ctrl-C). Board
  ports push `ConsoleRx` from their console RX interrupt; a dropped
  `ConsoleRx` loses no data, only a wake-up that the next arrival restores.
- Board ports must call `EventRing::purge`/`retain` from the reconfiguring
  calls and `track` from the subscribing ones; forgetting either is a port
  bug that the shared conformance tests (to be written against `dyn Hal`)
  should catch.
- MMIO is 32-bit only; `uint8` / `uint16` fields in `repr('MMIO')` classes
  need `mmio_read8/16` later (an additive change with `Unsupported` defaults).
