# Milestones

Milestones have exit criteria, not dates. (The design doc's milestone diagram
was not included in the exported draft; this list is the working version.)

| Milestone | Exit criteria |
| --- | --- |
| M0 Foundation | Workspace builds on host and for thumbv8m / riscv32imac / riscv32imc; `just gate` runs; ADRs for value tags and heap layout |
| M1 Host language core | `port-host` runs the Pico profile core (subs, closures, classes, roles, multi, arrays/hashes, exceptions, Failure, gather/take, react/whenever on `hal-fake`); the Raku `Test` module runs; spec tests pass, including in GC-stress mode; first fudged roast subset passes; difftest against Rakudo |
| M2 Blink on the board | A Raku blink program runs on a Pico 2 from the program partition; tethered REPL over USB CDC; tier-1 QEMU run with size and instruction-count budgets |
| M3 Interrupts and MMIO | `whenever` on GPIO edges and timers from ISRs via the event ring; `repr('MMIO')`; GC pause budget on the board |
| M4 Standalone REPL | Compiler on the board within its flash budget; regex literals decided for on-device REPL |
| M5 Second port | ESP32-C6/C3 port (RISC-V) |

## Status

- **M0, M1:** done (host core, coroutines, gather/take, react/whenever).
- **M2:** done on 2026-12-03 on a Pico 2 (RP2350 A4). `examples/blink.raku`,
  installed with `--install`, blinked the LED five times on its own after
  a reboot (seen). Run with `microraku --board auto` it finishes in real
  time with exit 0, and GPIO 25 reads back high and low as driven. The
  tethered REPL runs over USB CDC.
  `just test-hw` (picotool, no button) passes 65/65; tier 1 has size and
  instruction-count budgets. Not yet checked on hardware: a GPIO edge
  from a real button, safe boot after crashes, and edge latency (M3).
- **M3:** done on 2026-12-03 on the same Pico 2 (RP2350 A4, 150 MHz, no
  wires: only the LED and floating GPIO 2/3). `just test-hw` passes 82/82
  (tier-1 programs equal to the host, then the board-only `t/hw` set within
  `budgets.toml` [hw] and [gc]); measured over 4-8 runs:
  - **GPIO edges from the interrupt through the event ring to
    `whenever`:** `t/hw/edges.raku` (14 tests): pad edges made by
    switching a floating pin's pull arrive in order, each stamped inside
    the call that made it, none spurious in 200 ms; 100 edges at 100 Hz
    all arrive; a 40-edge flood delivers 32 and `.dropped` counts 8; no
    stale edge after `Pin.new`. `t/spec/board-pull.raku` prints the same
    on host, QEMU and board. Edge stamp to `whenever` body: median 1.57
    ms idle (`t/hw/latency-idle.raku`), 1.70 ms with collections running
    (`latency-gc.raku`, max 24.8 ms); PWM-made edges 0.88 ms idle.
  - **Timers from the interrupt:** `t/hw/timers.raku`: a 10 ms
    `Supply.interval` ticks at most 0.6 ms late and drifts 3-16 µs over
    3 s; `sleep 0.01` overshoots 0.44 ms (median); no sleep returns
    early. A mostly idle program spends 93% of its run in WFI.
  - **`repr('MMIO')`:** `t/hw/mmio.raku` (46 tests) reads and writes SIO,
    `IO_BANK0`, `PADS_BANK0` and the raw `TIMER0` count, and gets each
    refusal as an `X::MMIO` (flash pins, spinlocks, interrupt enables,
    `IRQOVER`, unmapped addresses) without the board noticing;
    `t/spec/mmio.raku` and `t/qemu/mmio-sio.raku` print the same on host,
    QEMU and board; `t/hw/mmio-edges.raku` (12 tests) drives GPIO 2 with
    a PWM slice set up from Raku and receives every edge at 100 Hz, with
    stamps within 160 µs of the PWM's schedule under GC load.
  - **GC pause budget:** `gc.max_pause_us` 28,500; measured 22.5 ms with
    100 KB live in the 384 KiB heap (`t/hw/gc.raku`; 23.8 ms seen from
    Raku).
  - **Robustness:** a listened pin driven at 1 MHz no longer gets the
    board reset by its watchdog (`t/hw/edge-storm.raku`: a 0.5 s react
    ends after 0.54 s; a 10 s storm was survived), and a finished react's
    data is freed (a 100 KB array after a 2,000-sample react fits).
  Not verified on hardware: edges from a real (bouncing) button and the
  edge task's lost-edge recovery, safe boot after real crashes, the
  `IRQOVER` hang the allow-list prevents, idle current. Open: while an
  edge storm keeps the event ring full, timer ticks are dropped too
  (docs/board.md, "Edge storms"); react/supply paths cost 3-4% more
  instructions than before ADR 0011 (not profiled).
