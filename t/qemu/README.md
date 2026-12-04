# Tier-1 programs

Raku programs that `tools/run-qemu` (`just test-qemu`) runs on the MicroRaku
VM on a Cortex-M33 under QEMU `mps2-an505`, the stand-in for the Pico 2.

For each program (these files, then the spec files and examples that
`spec-list.txt` selects: today every `t/spec/*.raku` and
`examples/*.raku`) the runner:

1. compiles it on the host (`microraku --compile`) into a bytecode image,
   next to the prelude image bundle (`microraku --compile-prelude`);
2. runs it on the host from source and from the images, which must agree,
   with the Rust-heap limit of the board (`runners.toml [qemu]
   rust_heap_limit`): a program that needs more fails here instead of
   panicking the firmware, and is not run on QEMU. The runs get the
   program's own arguments as `just spec` passes them (a sibling
   `NAME.events` script, `# microraku-args: --event-queue N`) and
   `--trace-pins`, which logs every pin write with its virtual time;
3. checks that it passes on the host: it exits 0 (or the status a
   `# qemu-exit: N` line among its leading comments names) and prints no
   top-level `not ok` without `# TODO`. Identical output on host and board
   proves nothing when both are wrong;
4. packs the images, the host's stdout, exit status and pin writes, and
   the event script into the program partition (`ports/qemu/suite`), which
   QEMU loads next to the firmware;
5. on the M33, runs it in a fresh VM from the images in place, on a
   simulated board whose timers and scripted pin edges arrive through a
   real interrupt into the event ring, and reports `ok N - t/qemu/NAME.raku`
   only if stdout and exit status are identical to the host's and the pin
   writes are the same, in order and on schedule (never early, late only
   by the time the M33 spent computing, ±1 ms), and the board acted on
   every timer, stimulus and deadline within 1 ms of its due time
   (`port_common::timeline`).

Programs here are also echoed into the TAP stream (`# | ` lines for stdout,
`# ! ` for stderr) and report `# icount NAME N`: their exact instruction
count on the M33 (time asleep in WFI excluded), a ratchet in
`budgets.toml [qemu]`; a program that ran the garbage collector adds
`# icount NAME-gc-max-pause N`, `# icount NAME-gc-max-mark N` (the mark
phase alone: roots, drain and overflow rescan) and `# icount
NAME-gc-overflows N` (mark-stack overflows in the longest collection),
its phases in the `# stats` line, and its GC interval log (`# gc-trace
NAME span=T ...`, then `# gc-interval NAME START END KIND` per
collection, in instructions since the program started) from which `xtask
budgets` computes `NAME-mmu-1m_min` (MMU at 1M instructions, permille)
and `xtask mmu` the whole curve (ADR 0015 D9); `gc-boot.raku` collects
once before anything else, so `gc-boot-gc-max-mark` is the mark of the
boot set alone. `react-blink` and `gc-churn` also time their
allocations off the free lists (two clock reads each, in their counts):
`# icount NAME-alloc-max N` (the longest search) and `NAME-alloc-sweep-max`
(the most lazy sweeping inside one allocation). `gc-idle.raku` turns
`GC::idle` on; `xtask budgets` turns its log into `gc-idle-idle-share_min`,
the permille of its collections made at idle (ADR 0015 D5, D9). One that polled events
`# icount NAME-event-poll-max N` (alarm interrupt to the scheduler's
drain, on an idle board) and, if they led to pin writes,
`# icount NAME-event-latency-max N` (on to the first pin write of the
`whenever` body). A program with a `# qemu-flags: heap` line among its
leading comments also reports `# icount NAME-heap-added N`: the GC heap
it left in use above the booted VM's (`const-table.raku`: a constant
table lives in the image and adds 0 B, ADR 0016; it reads the table
10,000 times, and `const-table-heap.raku` a heap copy of it the same way:
ADR 0016 D10's benchmark). A program that polls
events reports no total: where its interrupts land depends on the programs
before it (docs/adr/0006-ports-and-runners.md, "The board's event path"). `react-idle.raku` measures the
event path alone, `react-blink.raku` inside a GC-heavy react loop. Keep programs deterministic (no `rand`, no printed
times: the board's clock is real, the host's virtual), inside
`PROFILE.md`, and small: tier 1 should stay around ten seconds. QEMU's
CPU runs at 7.8 MIPS, so leave a scripted event enough time after the
code before it (`t/spec/board-pins.events` starts at 1 s). A program may exit non-zero
(`exit-status.raku`, `uncaught.raku`) when its header says so with
`# qemu-exit: N`.

`selftest/` holds programs the runner must *reject*; `tools/test-run-qemu`
(run by `just test-qemu` after the suite) feeds them to `tools/run-qemu`.

Run one program: `tools/run-qemu t/qemu/hello.raku`. List the default set:
`tools/run-qemu --list`.

## The tether board

`tools/test-qemu-tether` (also run by `just test-qemu`) runs these programs
a second way: through `microraku --board`, the tethered workflow of M2,
against the QEMU tether board (`ports/qemu/src/tether`: the shared board
runtime on the same M33, UART0 as the host link, a NOR flash emulated over
file-backed PSRAM). Every program here without an event script must print
the same stdout and stderr and exit with the same status as `microraku
FILE` on the host. The board runs in real time (no `-icount`), so a
program here that sleeps or uses timers costs its real duration in that
test. The same script installs `examples/blink.raku`, power-cycles the
board, checks its autorun and LED timeline, and cuts the power in the
middle of installs (docs/adr/0006-ports-and-runners.md, "Tier 1: the
tether board").

To try the workflow by hand: `tools/qemu-board trace-pins`, then
`microraku --board tcp:127.0.0.1:PORT` with the port it prints.
