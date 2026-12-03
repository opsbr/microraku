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
