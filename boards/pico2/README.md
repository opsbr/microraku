# The Raspberry Pi Pico 2 (`pico2`)

An RP2350 board of the rp2 firmware (`ports/rp2`). Its definition is
[`pico2.rs`](../../ports/rp2/logic/src/boards/pico2.rs), and `cargo run
-p xtask -- board pico2` prints its values.
[docs/board.md](../../docs/board.md) says how to build, flash and test a
board. Its "What the firmware does with the chip" section says what the
RP2350 boards share.

## Measured on a Pico 2

Pico 2, RP2350 A4, 150 MHz, 2026-12-03, firmware of this checkout
(`just test-hw`; four runs agree to a few percent). Times in µs of the
board's 1 MHz clock. Reproduce: `just test-hw` (everything, ~70 s
including build and flash), or for the measurements alone on a board
already flashed:

```sh
MICRORAKU_HW_RUNNER=none tools/run-hw t/hw/*.raku | tee hw.log
cargo run -p xtask -- budgets --skip cycle --skip roast --skip heap --skip qemu --hw-log hw.log
```

Every metric is a budget in the board's tables of `budgets.toml`,
`[hw.pico2]` (and `[gc.pico2] max_pause_us`; the Pico's are `[hw.pico]`
and `[gc.pico]`, not measured yet), the worst of four runs plus 25%;
`tools/run-hw` fails a program that goes over one, or that loses or drops
an event it should not. Its test 2 checks the board's RAM against
`[ram]`, exactly: the statics (`.data` + `.bss`) and the thread stack
from the ELF, the GC heap free and the Rust heap in use after the VM
booted from `--info` (`heap-free-boot`, `rust-heap-idle`).

**Edges without wires** (`t/hw/edges.raku`, 14 tests). `TEST0` (GPIO 2) floats;
`.pull('up')` and `('down')` move the pad, which raises the
`IO_BANK0` edge interrupt like a button would. Every pull change is one
edge, in order; each `Edge.at` lies between the `now` before and after
the call that made it; a quiet pulled-up pin gives no edge in 200 ms;
100 edges at 100 Hz all arrive, none dropped, none late or twice; 40
edges in one body fill the 32-event ring: 32 arrive, `.dropped` says 8;
after `Pin.new` again no stale edge arrives.

| Edge path (`t/hw/latency-idle.raku`, `latency-gc.raku`: 200 edges, one per 10 ms) | median | max |
| --- | --- | --- |
| `now` before a `__pin-pull` native -> `Edge.at` (30 edges) | 70 | 301 |
| `now` before `.pull(...)` -> `Edge.at` (lag) | 376-400 | 511-653 |
| `Edge.at` -> `now` in the `whenever .edges` body, idle (hw-events) | 1,369-1,393 | 1,633-1,751 |
| the same, this checkout (m3-fix, four runs; see below) | 1,566-1,575 | 1,901-1,958 |
| the same for `.rising` (no `Edge` object) | 1,060 | |
| `Edge.at` -> body, a 1.6 KB array dropped every 4.7 ms, 100 KB live (five runs) | 1,700-1,708 | 24,779-24,806 |
| ADR 0015 step 1 (four runs): `.edges` idle | 1,056-1,059 | 1,330-1,364 |
| the same under GC, 100 KB live (the program's stimulus times pre-sized) | 1,124-1,169 | 3,796-4,890 |
| PWM `.rising` under GC (`t/hw/mmio-edges.raku`) | 809-869 | 6,813-7,658 |
| ADR 0015 step 2: `.edges` under GC, 100 KB live; PWM `.rising` under GC | | 4,997-7,948 (bimodal); 4,817 |
| ADR 0015 step 3 (four runs): `.edges` under GC, 100 KB live; PWM `.rising` under GC | 1,107-1,206 | 6,158-6,225; 3,692-3,804 |
| M7 merge (ADR 0015 + 0016, four runs): `.edges` idle (median); under GC, 100 KB live, and PWM `.rising` under GC (max) | 1,204-1,209 | 6,838-6,966; 4,859-5,513 |
| M7 review fixes (2026-12-04, six runs): `.edges` idle; under GC, 100 KB live; PWM `.rising` under GC; `now` before a register write -> `Edge.at` | 1,172-1,180; 1,318-1,340; 873-908; 304-307 | 1,463-1,524; 6,870-6,915; 3,516-6,736; 363-437 |

A `now` plus a native call take about 50 µs, so the interrupt, the edge
task and the stamp take a few tens of µs. The rest of the latency is the
VM's: finishing the body that made the edge, draining the ring, the
Supply pump, `Edge.new` (224 µs; since ADR 0015 step 1 the pump builds
the Edge positionally, and the idle median fell by ~0.5 ms) and the
react's lock. Under load an edge
waits behind the bodies queued before it and behind any collection. The
idle figures of this checkout are ~12% above hw-events' with the same
instruction counts on the M33 (and the same with the edge budget's wait
compiled out): the flash layout of a larger build, through the XIP
cache (see "Why the VM paths are slow").

The GC-load figures were 4.4-8.0 ms (hw-events) and then 9.9-11.3 ms
(with ADR 0011 merged) while both phases ran in one program: the idle
phase's `done` left its whenever body, and everything it captured,
reachable through the VM's backtrace of that caught exception, so the
GC phase started from a fuller, fragmented heap, collected 8 times
instead of 5 and kept the CPU ~100% busy; the median then measured a
growing queue, not the event path. With that leak fixed (unwind keeps a
backtrace only for an uncaught exception) and the phase in its own
program, it is 1.7 ms, and `tools/run-hw` checks the share of that run
the CPU slept (`edge_gc_idle_pct_min`) so a saturated run cannot pass as
a latency.

**Edges made through MMIO** (`t/hw/mmio-edges.raku`, 12 tests, five
runs). A timer body swaps GPIO 2's pulls with one write to its
`PADS_BANK0` register's XOR alias; then PWM slice 1 drives GPIO 2 at
exactly 100 Hz (`FUNCSEL` = PWM written to `GPIO2_CTRL`), so the edges
come while the CPU sleeps and no Raku code times them. Every edge
arrives, none dropped, one every 10 ms.

| Edge path | median | max |
| --- | --- | --- |
| `now` before the pad register write -> `Edge.at` | 223-225 | 294-342 |
| PWM edge: `Edge.at` -> `now` in the `whenever .rising` body, idle | 787-824 | 1,051-1,360 |
| the same, with a GC load (churn every 5 ms; board-mmio) | 719-846 | 24,132-24,697 |
| the same, churn every 4.7 ms (m3-fix, six runs) | 1,350-1,562 | 24,328-25,542 |
| spread of `Edge.at` against the PWM's schedule, idle / GC load | | 19-75 / 45-140 |

A register write is cheaper than `Pin.pull` (on the board: a dynamic
register write 37 µs, a static one 10, `.pull` 89, `now` 15). The PWM
figures are the event path alone: about 0.8 ms from an idle board to
the body, and the stamps stay within tens of µs of the true edge even
while a 23 ms collection runs (the edge task preempts it), so `Edge.at`
can be trusted under load. A churn period of 5 ms divides the PWM's
10 ms, so where the ~1.9 ms churn bodies fall against the edges was
fixed by how the two schedules happened to line up: the median was
0.7-1.0 ms in some runs and 2.8-2.9 ms in others. The 4.7 ms period
sweeps across every alignment, so the median is stable.

| Timers (`t/hw/timers.raku`) | median | max |
| --- | --- | --- |
| `Supply.interval(0.01)`, 300 ticks: lateness above the earliest tick | 114 | 619-689 |
| the same: drift between the first and last 50 ticks | 1-16 | |
| `sleep 0.01` (50 times): later than asked | 371-384 | 870-892 |
| `sleep 0.001`, `sleep 0.03`, `Promise.in(0.01)` | 340-420 | 500-700 |
| the firmware's own wake-up after a deadline | 25 | 47 |

No sleep returned early and the absolute schedule does not drift. A
`sleep` costs ~350 µs more than asked: the firmware wakes within 50 µs,
the rest is resuming the coroutine.

| Garbage collection (`t/hw/gc.raku`) | |
| --- | --- |
| longest pause, 100 KB live, 384 KiB heap (`gc-max-pause-us`) | 22,726-22,732 (23,660 inside a react) |
| longest gap between two loop iterations, seen from Raku | 23,922-23,976 |
| the same at M7 (ADR 0015 "metrics first", 320 KiB heap): pause / longest mark / longest sweep (`gc-max-pause-us`, `gc-max-mark-us`, `gc-max-sweep-us`) | 19,534-19,541 / 11,939-11,946 / 7,595 |
| 40 KB live (`t/hw/gc-40k.raku`): pause / mark / sweep | 16,510-16,516 / 8,049-8,107 / 8,467 |
| ADR 0015 step 1 (opt-level 3, table sweep, depth-first mark; four runs): pause / mark / sweep, 100 KB live | 4,570-4,573 / 4,258-4,260 / 312-313 |
| the same, 40 KB live | 3,536-3,539 / 3,186-3,189 / 349-350 |
| longest gap between two loop iterations (100 KB / 40 KB live) | 5,654-5,664 / 4,552-4,571 |
| ADR 0015 step 2 (lazy sweep: the pause is the mark; three runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 4,309 / 4,300 / 9; 3,236-3,237 |
| ADR 0015 step 3 (boot objects sealed, out of the mark; four runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 2,696-2,701 / 2,686-2,691 / 10; 1,617-1,624 |
| the same: longest gap between two loop iterations (100 KB / 40 KB live) | 3,964-3,976 / 2,820-2,831 |
| the same: minimum mutator utilisation over 10 ms windows (`latency-gc`, 100 KB / 40 KB live) | 64-66% / 72-75% |
| M7's final firmware (the review fixes, 2026-12-04, six runs): pause / mark / sweep, 100 KB live; 40 KB live pause | 2,685-2,691 / 2,677-2,682 / 8-9; 1,608-1,612 |
| the same: longest gap between two loop iterations (100 KB / 40 KB live); MMU(10 ms) | 3,981-4,003 / 2,841-2,851; 63-64% / 69-71% |
| the seal at the end of boot (`gc-seal-us`, once per VM boot) | 3,678 |

**Idle** (`t/hw/idle.raku`): over the 3.2 s of a run that waits 3 s in a
react with a 10 Hz timer (sending the program and booting its VM
included), the CPU slept in WFI 93.5-93.7% of the time (`idle-ms` in
`--info`). An idle board with no host: 99.9%.

**Throughput.** A `Supply.interval(0.001)` with an empty body keeps up
(501 ticks in 0.5 s). Each `.edges` event costs about 0.8 ms of CPU
(`.falling`: 0.4-0.5 ms), so the board handles a few hundred edge events
per second; a body that makes 2,000-slot arrays (2.5 ms each) every 3 ms
saturates it. USB keeps up under load: 3,000 lines of 60 characters
printed during 100 Hz pin events arrived complete.

**Edge storms** (`t/hw/edge-storm.raku`). A listened pin driven faster
than that only costs what the edge tasks' shared re-arm budget allows
(a burst of 64 wake-ups, then one per 50 µs): with PWM driving GPIO 2
at 1 MHz under a `whenever $p.rising`, a 0.5 s react ends after 517-538
ms and a 10 s one after 10,040 ms, the host connection stays up, and
`.dropped` counts the overflow (10,058 in 0.5 s; 194,084 in 10 s, with
6,344 edges delivered). Edges arriving while a task waits merge in the
pin's latch. Before the budget the edge interrupt kept the CPU busy and
the watchdog reset the board after 8 s. Not fixed: the event ring is
shared, so while a storm keeps it full, timer events are dropped too: a
100 Hz `Supply.interval` next to the storm ticked 2 times in 0.5 s and
24 times in 10 s (the react's own `Promise.in` still fired on time).

**Why the VM paths are slow.** Raku code inside the RAM-placed
interpreter loop runs at 1.3 cycles per instruction (QEMU's instruction
count against the board's time): a `for` loop iteration takes 3.6 µs. A
sub call is 17 µs (1.4 cycles per instruction), a method call 21 (1.5),
`.new` 59 (2.0), a native about 24, and the event and sleep paths up to
8 cycles per instruction: everything but the loop (natives, the
scheduler, the prelude's bytecode, the runtime, USB) runs from flash
through the 16 KiB XIP cache. On an event-heavy program 94% of its
accesses hit; a miss costs ~110 cycles at the 75 MHz the firmware sets,
so about a third of the time goes to waiting for flash. The boot ROM's
50 MHz made a native call 52 µs instead of 24-32 (depending on how a
build's code falls into the cache). Quad-I/O XIP (needs a
flash status write), more code or the prelude in RAM (the GC heap would
shrink) and a shorter event path in the prelude are the ways out.

**Not verified on hardware:** edges from a real (bouncing) button and
the firmware's recovery of an edge lost between the latch read and the
re-arm (the pull stimulus never lands in that window: the edge task runs
before the next Raku statement; PWM edges are asynchronous, but 100 Hz
is too slow to hit a window of a few µs often enough to tell); idle
current; safe boot after real crashes; behaviour with things attached to
GPIO 2/3 (the t/hw programs then fail: they need those pins floating).
