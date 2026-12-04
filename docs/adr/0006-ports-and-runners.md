# ADR 0006: Firmware ports, tier runners and their dependencies

Status: accepted (2026-12-02); amended by ADR 0012 (2026-12-03: the M33
firmwares' RAM split, 320 KiB GC heap and 128 KiB Rust heap); amended 2026-12-02 (tier 1 runs the VM:
program suites, memory budget, exact instruction counts); amended
2026-12-02 (tier 1 board event path: alarm interrupt, simulated pins and
timers, event scripts, pin timelines; suite format version 2); amended
2026-12-02 (alarm punctuality check, `late-alarm` self-test flag, pure
event-path ratchets); amended 2026-12-03 (tier 1 tether board: the shared
board runtime over UART0, a persistent emulated flash, the M2 workflow
against the real host client); amended 2026-12-03 (tier 2 runs the VM: the board
runtime on Embassy, prelude in the ELF, safe boot, UF2, `run-hw` over the
tether protocol); amended 2026-12-03 (tier 2 event path measured on a Pico 2:
wire-free edges through `Pin.pull`, the edge task's lost-edge check,
XIP at 75 MHz, the WFI counter, board-only programs `t/hw` with
`budgets.toml [hw]` and `[gc]`); amended 2026-12-03 (repr('MMIO') on the
Pico 2: PWM slices in the allow-list, the `IRQOVER` rule, `Pin` reading
the chip's latch and re-selecting SIO, `t/hw/mmio*.raku`); amended by ADR 0018 (2026-12-04, M9 steps 0-8: Rust 1.95.0 and v0-mangled
symbols in the RAM-placement check; two port workspaces, `ports/esp` and
`ports/qemu-esp` with its rv32imac and rv32imc tier-1 lanes; an espflash
runner and ESP boards by MAC in `tools/run-hw`; a RAM-placement check per
architecture, `tools/check-esp-elf`)

## Context

docs/design.md fixes three test tiers and a runner interface: `tools/run-<tier>`
takes an artifact and prints TAP; the runner is chosen by `MICRORAKU_RUNNER`
or `runners.toml`; `just` recipes call runners, never a specific tool. ADR 0001
puts `ports/qemu` (tier 1) and `ports/rp2350` (tier 2) in separate workspaces
under `ports/`. This ADR records how those ports and runners are built, the
memory and flash layouts they commit to, and the dependency crates they add
(new dependencies need an ADR per AGENTS.md).

Tier 1 runs the VM: Raku programs compiled on the host execute on the
Cortex-M33 under QEMU, from the same bytecode images the host ran, and must
print exactly what the host printed. Tier 2 (`ports/rp2350`) runs the same
VM through the shared board runtime on a Pico 2 (built, not yet run on a
board).

## Decision

### Layout

```
ports/common/        port-common: TAP writer, line editor, smoke cases, program
                     suite format, streaming output check (no deps)
ports/qemu/          microraku-qemu: the VM on a Cortex-M33, QEMU mps2-an505 (tier 1)
ports/qemu/suite/    microraku-qemu-suite: the program partition as a data-only ELF
ports/qemu/src/tether/  microraku-qemu-tether: the board runtime on the M33 (second binary)
ports/qemu/prelude/  microraku-qemu-prelude: the tether board's prelude blob as a data-only ELF
ports/qemu/ram-func-allow.txt  flash calls the RAM-placed loop may make
ports/rp2350/        microraku-rp2350: the VM on a Pico 2, Embassy + the board runtime (tier 2)
ports/rp2350/logic/  rp2350-logic: the firmware's chip-independent decisions (host tests)
ports/rp2350/ram-func-allow.txt  the same for the Pico 2's RAM-placed loop
t/qemu/              tier-1 programs; spec-list.txt selects t/spec files
runners.toml         runner selection and settings
tools/run-qemu       tier-1 runner
tools/run-hw         tier-2 runner
tools/test-qemu-tether  the M2 workflow against the QEMU tether board
tools/qemu-board     boots the QEMU tether board for interactive use
tools/lib/runner.bash  helpers shared by the runners
tools/lib/qemu-tether.bash  build, flash and boot the QEMU tether board
```

- Each port directory is its own cargo workspace (`[workspace]` in its
  `Cargo.toml`) with its own `Cargo.lock`, `.cargo/config.toml` (target
  `thumbv8m.main-none-eabihf` and the `cargo run` runner), `build.rs` and
  profiles. `release` and `size` match the root workspace: LTO,
  `opt-level = "z"`, `panic = "abort"`, one codegen unit; debug info stays in
  the ELF only. Exception: the tier-1 firmware crate itself is built at
  `opt-level = "s"` (see "RAM placement").
- Workspaces use `resolver = "3"`: the lock files only contain versions whose
  `rust-version` admits the pinned toolchain (1.90 then; 1.95 since ADR
  0018, and the lock files keep their versions until a `cargo update`).
  Example: `fixed` 1.31 needs 1.93, so embassy-rp resolved to 1.30.
- Linker arguments (`-Tlink.x`, `--nmagic`, `-Tdefmt.x`, `-Tsuite.x`) come
  from `build.rs`, not from `rustflags`, because the root justfile exports a
  `RUSTFLAGS` for mold that would otherwise replace them. The runners also
  build with `RUSTFLAGS` unset.
- `port-common` is a dependency-free `no_std` + `alloc` crate shared by path.
  It holds what is target- and transport-neutral:
  - `tap::{Sink, Tap, CrlfBuffer, CommentLines, write_u32, write_u64}`: TAP
    without `core::fmt`; `CommentLines` turns arbitrary text (a program's
    output) into `# ...` lines so it can never be mistaken for test results;
  - `line::LineEditor` (console input), `smoke::{Case, run, ...}`
    (allocator smoke checks), `stack::msplim_for` (the stack-limit value);
  - `suite`: the program-suite format (below), a bounds-checked reader with
    no allocation and the host-side `SuiteBuilder`;
  - `expect::OutputCheck`: compares output with expected bytes as it is
    written, keeping only the first differing line for the diagnostic.

  Its unit tests run on the host (`cargo test` in `ports/common`). Ports
  bridge the `hal` crate's `Console` to `tap::Sink`.

### The VM on the board: memory, HAL, sessions (tier 1)

- **Dependencies.** `ports/qemu` depends on `bytecode`, `gc`, `hal`,
  `vm-core` and `builtins` by path. Not on `compiler`, `parser` or `prelude`:
  the firmware only runs images (the prelude arrives as images too), so the
  flash measured for the firmware is the VM alone.
- **RAM budget** (512 KiB, the RP2350's main SRAM):

  | Region | Size | Holds |
  | --- | --- | --- |
  | GC heap | 384 KiB static in `.uninit` (320 KiB since M4, ADR 0012) | `gc::Heap::from_static` (1/65 of it is the allocation bitmap); every Raku value |
  | Rust heap | 80 KiB static in `.uninit` | `embedded-alloc` LLFF; the VM's side tables (globals, natives, image links and inline caches, the 4096-entry root stack: ~38 KB after boot) and the temporaries of natives |
  | `.data` | ~12 KiB | the RAM-placed interpreter loop |
  | stack | the rest, ~36 KiB | guarded by `MSPLIM`; peak ~13 KB (`t/spec/limits.raku`, nesting at `MAX_NEST`) |

  The split was 400 + 64 KiB at first. A booted VM then left only ~26 KB of
  the Rust heap free, and ordinary programs (`.join` of a 20000-element
  range, `.flip` of an 80 KB string) panicked the firmware with
  `memory allocation of N bytes failed`, which ends the whole suite, while
  passing on the host. Now 16 KiB moved from the GC heap (program peaks are
  45-110 KB apart from the GC stress tests, which are meant to fill it), the
  firmware reports `# vm-boot-rust-heap-free` (~43 KB), and the host model
  matches the board: `tools/run-qemu` runs every host reference with
  `MICRORAKU_RUST_HEAP_LIMIT` = `runners.toml [qemu] rust_heap_limit`
  (32 KiB: the free Rust heap minus slack for fragmentation), fails a
  program that exceeds it on the host (with the reason) without packing it,
  and fails the run if the board reports less free Rust heap than that
  limit. `just spec` uses the same 32 KiB. The natives that copied whole
  strings to the Rust heap (`join`, `flip`, `substr`, `index`, `rindex`,
  `contains`, `starts-with`, `ends-with`, `substr-eq`, `indices`) now read
  strings in place and build results on the GC heap; `.raku`/`.gist` of
  large structures and a few other natives still format through a Rust
  `String` and are caught by the limit.

  The firmware reports the Rust heap's peak (a wrapping `GlobalAlloc`), each
  program's GC heap peak, and the stack's peak (the free stack is painted at
  boot and scanned at the end).
- **Sessions.** Every program runs in a fresh VM (`vm::Session`): the GC
  region is zeroed and handed to one `gc::Heap` at a time (an `AtomicBool`
  lease; the next VM gets it only after the previous one is dropped), every
  builtin is installed, and the prelude images run. Nothing leaks between
  programs; the Rust heap is back to its boot usage afterwards
  (`# rust-heap-leaked: 0`).
- **HAL** (`src/hal.rs`, ADR 0005). Console: stdout is fed to an
  `OutputCheck` against the host's output and optionally echoed into the TAP
  stream as `# | ` lines; the VM's stderr is echoed as `# ! ` lines (or kept,
  1 KiB, for a failing program's diagnostic) and not compared, since the
  host's includes a backtrace. Clock: microseconds of virtual time from
  the polled TIMER0 counter (`src/cycles.rs`), re-based to 0 when a program
  starts. Pins, timers and events: a simulated board whose events take the
  real interrupt path (next section). UART, MMIO: unsupported.
- **Exit status** as `microraku` computes it: `exit(n)` wins, else 0 for a
  normal end and 1 for an uncaught exception (or a deadlock).

### The board's event path (tier 1, added 2026-12-02)

Tier 1 rehearses the Pico 2's `react`/`whenever` path (docs/design.md,
"react / whenever and interrupts"; ADR 0005, ADR 0009) with the parts QEMU
can provide for real:

- **One real interrupt.** The AN505's CMSDK TIMER1 (`src/alarm.rs`, the
  twin of the TIMER0 clock: 20 MHz, interrupt 4) is a one-shot alarm. The
  firmware provides the device part of the vector table (cortex-m-rt's
  `device` feature, five entries; `build.rs` writes the empty `device.x`).
  The handler (`board::on_alarm`) applies everything due, pushes the
  resulting events into a static `hal::EventRing<32>`, and re-arms the
  alarm for the next due time. It never allocates and never runs Raku.
  Main code and handler share one `critical_section::Mutex`; the polled
  clock's wrap detection runs in a critical section too, since the handler
  reads the clock.
- **Simulated board** (`src/board.rs`), with `hal-fake`'s semantics, since
  the host's output is the reference: 30 pins (configure, set, toggle,
  read, listen with stale-event purging and `EventRing::track`), 16 HAL
  timers on an absolute schedule (so `Supply.interval` takes the HAL-timer
  path, not the scheduler fallback), and the program's event script played
  back by the alarm at the scripted times: `pin N rising|falling|high|low`
  and `custom` stimuli move input pins and push edge events, so pin events
  cross the ISR -> ring -> scheduler path as well. Edges carry their
  scripted time (an ISR timestamps on entry). At equal times stimuli come
  before timers, as in `hal-fake`. `--event-queue N` lowers the ring's
  usable capacity (`EventRing::set_limit`, ADR 0005). Event scripts are
  parsed on the host, in the suite crate's build script, by `hal-fake`'s
  own parser (a build-dependency), into 16-byte `port_common::timeline`
  records; the firmware never parses text. UART, console and MMIO stimuli
  are rejected there with a message naming the line.
- **Race-free sleep.** `wait_for_event(deadline)` checks the ring, arms the
  alarm for the earlier of the deadline and the next timer or stimulus, and
  executes WFI inside one critical section (ADR 0005); with no deadline and
  nothing left to fire it returns `Exhausted`, which the suite loop reports
  as `microraku` does (`deadlock: ...`, exit 1). A sleep is at most 2^31
  counts (107 s) so the polled clock never misses a wrap.
- **Virtual time while asleep.** `runners.toml` runs QEMU with
  `-icount shift=7,sleep=off`: when the CPU sleeps in WFI, virtual time
  jumps to the next timer deadline at once. Sleeping therefore costs no
  wall-clock time and is as deterministic as the instructions. (With the
  default `sleep=on`, virtual time would run at real-time speed while
  asleep: slow and not reproducible.) The earlier HAL busy-waited deadlines,
  which kept instruction counts deterministic but made a `sleep 1` cost
  7.8M instructions. A program's `# icount` now counts the instructions it
  executed: the run's timer counts minus the counts spent in WFI.
- **Interrupts and icount ratchets.** The alarm is armed only while a
  program has a HAL timer running, a stimulus pending or a deadline to
  sleep to, and `board::stop` disarms everything when the program's HAL is
  dropped, so a program without events (and `vm-boot`) sees no interrupt,
  and no program's interrupts land in the next one's measurement
  (`tools/test-run-qemu` check 4 still holds).
- **Pin timelines** (`port_common::timeline::PinCheck`). The host runs every
  program with `--trace-pins`; the suite carries its pin writes, and the
  firmware checks each write as it happens: same pin and level in the same
  order, and on schedule. The host's clock is virtual: code takes no time
  there, so a board that computed for 13 ms before starting a timer fires
  it 13 ms "late" forever after, and absolute times cannot agree within a
  fixed tolerance. The rule is instead `h - 1 ms <= q <= h + busy + 1 ms`
  (`h`, `q`: host and board time of the write; `busy`: time the board spent
  executing rather than sleeping since the program started). A difference
  prints the write, both sides and the rule it broke. This proves order,
  never early, and never later than the host plus *all* computation so
  far, and no more: periodic timers keep an absolute schedule, so busy time
  inside `whenever` bodies does not delay later firings yet counts as
  slack, which reaches several ms after a few bodies and hundreds of ms in
  `react-blink` (a collection). A review mutation that made every alarm
  5 ms late passed this rule in every program.
- **Alarm punctuality** (`port_common::timeline::Punctuality`,
  `board::punctuality`). The board therefore checks its own timing
  directly: the alarm handler records how late it applies the earliest due
  timer firing or stimulus (`now - due`, in timer counts), and
  `board::wait` how late a sleep toward the scheduler's deadline ends (only
  for a deadline still ahead when it went to sleep: one already past is the
  program's lateness, not the board's). A program whose latest action is
  more than 1 ms late fails with `the board acted late: KIND due at T us,
  L us late (tolerance 1000 us)`. Over the whole tier-1 suite the worst is
  905 instructions (116 us, in `t/spec/react.raku` and
  `t/spec/supply.raku`), so 1 ms has margin; the 5 ms mutation now
  fails all nine event programs. `# stats` adds `alarms=N` and
  `alarm-late-max-insns=`. The suite flag `late-alarm` (bit 2, set by a
  `# qemu-flags: late-alarm` header line, honoured only under
  `t/qemu/selftest/`) makes the board fire every alarm 5 ms late;
  `t/qemu/selftest/late-alarm.raku`, which prints no time and writes no
  pin, must fail with that diagnostic (`tools/test-run-qemu` check 8).
  Neither check sees a lost event unless it changes the output, the pin
  writes or a later deadline: an ISR that dropped every 7th `TimerFired`
  still passes `react-blink`, `supply`, `promise` and `board-pins`.
- **Measurements.** Per program, `# stats` adds `pin-writes=`,
  `pin-late-max-us=` (largest `q - h`), `events=`, `event-poll-max-insns=`
  (an event waiting in the ring), and mean/max instruction counts from an
  event (its timestamp: the moment the alarm fired) to its poll
  (`idle-event-poll-insns=`) and to the next pin write
  (`idle-event-latency-insns=` for events that woke the CPU from WFI,
  `event-latency-insns=` for all). A `t/qemu` program also reports
  `# icount KEY-event-poll-max` (interrupt to the scheduler's drain, on an
  idle board), `# icount KEY-event-latency-max` (on to the first pin write
  of the body) and `# icount KEY-gc-max-pause` (since ADR 0015 D9 also
  `KEY-gc-max-mark`, `KEY-gc-overflows` and the GC interval log that
  gives `KEY-mmu-1m_min`), ratchets in `budgets.toml [qemu]`. `t/qemu/react-idle.raku` (a body that toggles and
  allocates almost nothing) measures the event path alone;
  `t/qemu/react-blink.raku` measures it inside a GC-heavy loop, where the
  start of a body also pays for the garbage the previous body left (the
  allocator's first-fit scan; see budgets.toml). GC pauses are timed in
  timer counts (the port gives the VM a `PauseClock` of `cycles::now` at
  20 ticks per us), so `Stats::max_pause_ticks` is an exact instruction
  count like the rest, while `Stats::max_pause_us` stays in microseconds. A program that polled events reports no
  `# icount KEY`: where an interrupt lands in a busy stretch depends on the
  clock's sub-count phase at the program's start, which depends on what
  ran before, and moved `react-blink`'s total by up to 64 of 22.6M
  instructions between suites. Its latency and GC pause did not move.
- **Not simulated:** a second core, interrupt priorities, and how long a
  real edge takes to reach its ISR. QEMU's CPU runs at 7.8 MIPS under
  `shift=7`, about 20 times slower than the RP2350, so programs that
  compute between scripted events need slack in their scripts
  (`t/spec/board-pins.events` starts at 1 s and its reacts end at absolute
  times).

### Program suites and the program partition (tier 1)

docs/design.md wants bytecode to execute in place from flash, firmware and
images to be separate artifacts, and every image verified before it runs.
Tier 1 follows the RP2350 flash plan of tier 2:

- `memory.x` splits SSRAM1 (the "flash") into `FLASH` (1 MiB at
  `0x1000_0000`, the firmware) and `PROGRAM` (3 MiB at `0x1010_0000`, the
  program partition), like `FIRMWARE` and `PROGRAM_SLOTS` on the Pico 2.
  The suite ELF's linker script `INCLUDE`s the same `memory.x`.
- A **suite** (`port_common::suite`, version 2) is one blob: a header (magic
  `MRSU`, version, length, entry count) and fixed-size entries pointing at
  16-byte-aligned blobs. One `prelude` entry holds the prelude image bundle;
  each `program` entry holds a name (the TAP description), a metrics key,
  flags (`echo`, `icount`), the program image, the host's stdout and the
  host's exit status, and (version 2) the event queue size, the event
  script and the host's pin writes as `port_common::timeline` record
  tables.
- `ports/qemu/suite` is a second package in the qemu workspace. Its
  `build.rs` reads the manifest named by `MICRORAKU_QEMU_SUITE` (staged by
  the runner) and packs the suite; `src/main.rs` `include_bytes!` it into a
  `#[no_mangle] #[used]` static in `.microraku_suite`, which `suite.x` puts
  at the start of `PROGRAM`. Without the variable the suite is empty.
- QEMU loads the firmware with `-kernel` and the suite ELF with
  `-device loader,file=...` (its single `PT_LOAD` at `0x1010_0000`). The
  firmware reads the partition through the linker symbols
  `__program_start`/`__program_end`, parses the suite, and passes each
  image's slice of the partition to `Vm::load_image`, which verifies it
  (`bytecode::Image::from_bytes`) and executes it in place. A suite test
  checks up front that every image passes the verifier and lies inside the
  partition. No suite (`cargo run` alone) skips the test.
- We rejected linking the images into the firmware ELF: the flash budget
  (`flash.vm_bytes_max`, measured by `xtask budgets` from the firmware ELF)
  would then count test programs, and changing a program would relink the
  whole VM with LTO. As separate ELFs the firmware is the VM alone, the
  suite is reported beside it (`flash.microraku_qemu_suite_bytes`), and a
  program change rebuilds only the tiny suite crate.

### RAM placement is enforced, not hoped for

- `vm::run_slice` is `#[inline(never)]` in `.data.ram_func.*` and calls
  `vm_core::run_loop::<QemuHal>`, which is `#[inline(always)]`, so the
  dispatch loop is instantiated inside it and cortex-m-rt copies it to SRAM
  at reset (docs/design.md, "Interpreter placement"). A smoke case
  (`ram-func`) checks the function's address is inside `.data`.
- Only code inlined into `run_slice` runs from SRAM. LLVM sizes inlining by
  the *caller's* attributes, so at `opt-level = "z"` the accessors the loop
  calls per instruction (`Heap::word`, `Heap::set_word`, `Vm::field`,
  `Vm::kind_of`) stayed in flash. The firmware crate is therefore built at
  `opt-level = "s"` (`[profile.release.package.microraku-qemu]`; its
  dependencies stay at `"z"`): +6 KB flash, 84 -> 67 flash calls, none of
  them per-instruction accessors. Further gains need `#[inline(always)]` on
  a few `vm-core` helpers (the "hot" group in the allow-list).
- The runners check the link: `# ram-code-bytes` is the size of the
  functions between `__sdata` and `__edata`, and `# ram-func-flash-calls`
  counts the flash functions that SRAM code calls directly. A call from SRAM
  to flash is out of `bl` range, so the linker routes each target through a
  long-branch thunk next to the caller (lld `__*LongThunk_<target>`, GNU ld
  `<target>_veneer`); the runners count those thunk symbols in the SRAM range
  and name each target as `# ram-func-flash-call: <path>`, demangled and
  stripped of the hash and LTO clone suffixes so names are stable across
  builds. The demangler for Rust's legacy mangling is a few lines of awk in
  `tools/lib/runner.bash` (it equals `c++filt` on all ~930 function symbols
  of the firmware); it used to be `c++filt`, and without binutils the check
  was silently skipped. A name it cannot decode now fails the run. Since
  Rust 1.95 the prebuilt `core` and `alloc` use v0 mangling (`_R…`), which
  the awk decodes too, as `c++filt` prints it without the crate
  disambiguators (ADR 0018 step 0; `tools/test-run-qemu` compares both). Indirect calls (natives through `fn` pointers) are
  not counted.
- `tools/run-qemu` fails when a target is not in
  `ports/qemu/ram-func-allow.txt` (grouped: hot, calls, allocation,
  containers, operators, exceptions, panics) and names entries that are no
  longer called. Adding an entry is a decision: the callee is cold, or it
  should become `#[inline(always)]` in the core crates instead.

### Tier 1: `ports/qemu`

- Machine: QEMU `mps2-an505` (SSE-200, Cortex-M33 with a single-precision
  FPU, so f64 is soft-float). The CPU resets Secure with VTOR at
  `0x1000_0000`, and the SSRAM protection controllers reset all-Secure, so
  the firmware links at the Secure aliases: code in ZBT SSRAM1 at
  `0x1000_0000` (loaded by `-kernel`), data in SSRAM2/3 at `0x3800_0000`.
  RAM is cut to 512 KiB, the RP2350's main SRAM.
- Stack guard: `MSPLIM` is set to cortex-m-rt's `_stack_end` (top of
  `.uninit`) rounded up to 8 bytes (`port_common::stack::msplim_for`), so an
  overflow faults instead of overwriting a heap. `MSPLIM` ignores bits
  [2:0] and cortex-m-rt only guarantees `_stack_end` is 4-byte aligned, so
  writing it unrounded would let the stack overwrite the heap's last word.
  The heap regions are `align(16)`. The HardFault vector is a few
  instructions of assembly that clear `MSPLIM` and reset SP before any Rust
  runs, so even a stack overflow reports.
- Console and verdict: semihosting (`-semihosting-config
  enable=on,target=native`). TAP goes to `:tt`, which QEMU forwards to its
  stdout. `SYS_EXIT` sets QEMU's exit status: 0 when every test passed, 1
  otherwise. Panics and faults print `Bail out! ...` on a line of their own
  (formatted panic messages included, e.g. `memory allocation of N bytes
  failed`) and exit 1.
- Output, in order: the smoke cases, the suite test, one test per program.
  Programs from `t/qemu` are echoed (`# running NAME`, `# | ` stdout lines,
  `# ! ` stderr lines) and report `# icount KEY N`; every program reports
  `# stats KEY: insns=N heap-peak=B gc-runs=C gc-max-pause-insns=P` (a
  program that collected adds the phases of ADR 0015 D9); a
  failing one adds the first differing line (`#     host: ...` /
  `#     qemu: ...`), the exit statuses and its stderr. Boot reports
  `# icount vm-boot N` (fresh VM plus prelude), its breakdown
  `# stats vm-boot: new-vm-insns=N prelude-image-insns=A/B/C/D` (building
  the VM with its builtins, then each prelude image in load order; added
  2026-12-02 to explain a 61% rise), `# vm-boot-heap-bytes` and
  `# vm-boot-rust-heap-bytes`; the end reports heap sizes and peaks,
  `# stack-bytes`, `# stack-peak`, `# insn-ns` and `# icount-exact`.
- **Exact instruction counts.** QEMU has no DWT cycle counter. The
  SSE-200's CMSDK TIMER0 runs as a free-running 32-bit down-counter on the
  20 MHz main clock (50 ns of virtual time per count), with its interrupt
  disabled: wraps (every 2^32 counts, ~1.6e9 instructions at `shift=7`) are
  detected by polling, on every clock read and between interpreter slices.
  `-icount shift=N` advances virtual time by exactly 2^N ns per
  instruction. A measurement in counts is off by up to one count at each
  end, depending on the phase at the start, which depends on what ran
  before. With `shift=7` (128 ns per instruction) one instruction outlasts
  two counts, so rounding counts x 50 / 128 gives the exact instruction
  count of the measured code whatever the phase: adding a program never
  moves another program's `# icount` (`tools/test-run-qemu` checks this).
  The first clock was SysTick, a 24-bit counter that needs a wrap interrupt
  every 6.5M instructions; the handler's ~10 instructions landed inside a
  measurement whenever a wrap did, which depended on what ran before
  (`vm-boot` measured 3,506,217 or 3,506,227 depending on the suite).
  Polling adds no instructions behind a measurement's back (the alarm
  interrupt of the event path only runs while a program uses timers or an
  event script, see above). `runners.toml` sets `shift=7` (plus `sleep=off`); the firmware measures 2^N at
  boot (`# insn-ns`) and reports `# icount-exact: 1`. (With `shift=0`, the
  earlier setting, counts were good to about ±100 instructions.) Exact
  per-instruction counts from QEMU itself would need the `libinsn` TCG
  plugin, which the nixpkgs QEMU does not ship.

### Tier 1: the tether board (added 2026-12-03)

The suite firmware proves the VM; it cannot prove the M2 workflow
(docs/milestones.md: a blink program installed into the program partition
and run at power-up, the tethered REPL), which lives in the shared board
runtime (`ports/common/runtime`, ADR 0010) and the host client
(`crates/tether`). No Pico 2 is attached to the development machines, so
`ports/qemu` has a second binary, `microraku-qemu-tether`
(`src/tether/`), that runs the runtime on the emulated M33, and
`tools/test-qemu-tether` drives it with the real `microraku --board`. It is
a rehearsal of the board, with the Pico 2's parts swapped for what QEMU has:

| Pico 2 | QEMU tether board |
| --- | --- |
| USB CDC | CMSDK UART0 on `-serial tcp:127.0.0.1:PORT,server=on,wait=off,nodelay=on` |
| QSPI flash, XIP | a NOR flash emulated over the AN505's 16 MiB PSRAM (`0x8000_0000`), backed by a host file |
| prelude written with the firmware | a data-only ELF (`ports/qemu/prelude`) loaded into the flash's prelude region |
| GPIO, alarms | the suite firmware's simulated board (`src/board.rs`): pins, HAL timers on the TIMER1 interrupt, the `EventRing` |
| RTT / logic analyser | semihosting: boot lines, pin and flash traces, test settings |

- **One port, two binaries.** The tether firmware includes the suite
  firmware's `alarm`, `board`, `cycles`, `console` and `fault` modules with
  `#[path]` (so the suite binary's code, and its size and instruction-count
  ratchets, are untouched) and adds `uart`, `flash`, `platform`, `semi` and
  its own `heap`. The device vector table moved from `alarm.rs` to each
  binary's `main.rs` (the suite's is unchanged: five entries; the tether
  one has 33, with UART0 RX at line 32). `board.rs` gained `wait_live`
  (the sleep that also wakes on UART input), `idle` and `quiesce`, used
  by the tether binary only. `board-runtime` is a path dependency; the suite
  binary does not link it. `tools/run-qemu` builds only the suite binaries
  (`--bin`), `tools/test-qemu-tether` only the tether ones.
- **The `Platform`** (`src/tether/platform.rs`) is thin glue: `run_slice` is
  the same RAM-placed function as the suite's, for `RtHal<Qemu>`; `wait`
  and `idle` check the event ring and the UART and execute WFI in one
  critical section; `now_us` is the polled TIMER0 clock (idle sleeps arm
  the alarm at most 2^31 counts ahead, so the clock never misses a wrap);
  `program_start` re-bases the board's clock and resets the simulated pins
  and timers, as a fresh `microraku` process on the host starts;
  `quiesce` stops timers and pin listening but leaves pin levels (an LED a
  program left on stays on); `reset` is `SYSRESETREQ` (QEMU resets the
  machine and reloads the ELFs; the flash file keeps its contents). A wait
  with no deadline, no timer and no input is `Exhausted` (nothing outside
  a program can move this board's pins), which the runtime reports as a
  deadlock, as the host does.
- **UART0** (`src/tether/uart.rs`): the RX interrupt moves bytes into a
  2 KiB static ring inside a critical section; no allocation. QEMU's CMSDK
  UART holds one byte and reads the next from the socket only after the
  guest read that one, so when the ring is full the handler leaves the
  byte in the UART and the socket pushes back: nothing is lost. `read`
  also drains the UART itself. `write` fills the transmitter while it has
  room. A UART has no DTR, so `connected()` is always true. `nodelay=on`
  matters: without it, QEMU's byte-at-a-time socket writes met the host's
  delayed ACKs and every tether round trip took about 45 ms (a 24 KB
  install took 4.8 s; now 0.7 s, bounded by QEMU delivering one byte per
  main-loop iteration).
- **Flash** (`src/tether/flash.rs`). QEMU's AN505 has no flash controller,
  and only the machine's main RAM (the PSRAM at `0x8000_0000`) can be backed
  by a file: `-object memory-backend-file,id=qflash,size=16M,mem-path=FILE,share=on
  -M mps2-an505,memory-backend=qflash`. With `share=on` QEMU maps the file
  shared, so every guest store is in the file at once: contents survive a
  restart, and `kill -9` of QEMU is a power cut at an instruction boundary.
  The first 4 MiB (`QFLASH` in `memory.x`) carry the Pico 2's plan
  (`port_common::layout::RP2350`) unchanged: slots at `+0x100000` and
  `+0x180000`, headers at `+0x200000`, the prelude at `+0x202000`; the
  plan's firmware region stays empty (the firmware runs from SSRAM1).
  `QemuFlash` gives it NOR semantics in software, as `SimFlash` does on the
  host: erase to `0xFF` by sector, program clears bits only, no program
  crosses a page; a program that would set a cleared bit is reported
  (`# flash overprogram`) and fails the test. PSRAM is Non-secure memory:
  the Secure core reads the images in place as data, never executes there.
  The alternative, keeping the flash in SSRAM1 and persisting it through
  semihosting file writes, would have matched the Pico 2's XIP address but
  needed a host call per write and made a kill lose the last writes
  instead of tearing them.
- **Prelude.** `microraku --compile-prelude --blob` makes the blob on the
  host; `ports/qemu/prelude` places it at the prelude region (its build
  script reads `MICRORAKU_QEMU_PRELUDE` and generates the linker script
  from the same `layout::RP2350`). QEMU's `-device loader` writes it into
  the flash at every reset, as flashing it with the firmware would. Like
  the suite ELF, a prelude change never relinks the VM. The runtime
  checks it (format, CRC, bytecode version, build id), verifies its
  images and runs them in place.
- **Heaps.** The suite firmware's 384 KiB GC heap (a program that fits
  tier 1 fits here; at 352 KiB `t/spec/recursion.raku` ran out) and an
  88 KiB Rust heap (since M4, ADR 0012: 320 KiB and 128 KiB on every M33
  firmware, and recursion.raku recurses 8,000 deep instead of 10,000) (the suite's is 80 KiB): the runtime keeps its queues
  (~10 KB), RAM images (`EXEC`, REPL lines; at most 32 KiB,
  `MAX_RAM_IMAGE`) and the VM's side tables there. The stack gives up the
  8 KiB (~24 KiB left). Measured with `trace-mem` over every `t/spec` and
  `examples` program through `microraku --board`: Rust heap ~48 KB idle
  after boot, peak 73.5 KB; stack peak 16 KB. The host's 32 KiB
  `rust_heap_limit` model therefore holds here only for programs whose
  RAM image is under ~8 KB (installed programs need no RAM image).
- **Real time.** The tether board runs without `-icount`: QEMU's virtual
  clock is the host's, WFI sleeps in real time. Under the suite's
  `sleep=off`, virtual time would race through every timeout the runtime
  keeps for its host (the 2 s output stall, the 10 s framed-mode silence)
  while the host answered in real time. Pin times are therefore only
  approximately the host's: the blink check allows `tether_pin_tolerance_ms`
  (runners.toml [qemu], 100 ms; measured about 15 ms, the board's real
  compute time before the first timer started).
- **Debug channel and settings.** Semihosting stdout carries
  `# microraku-qemu-tether: ...` boot and `up` lines, pin writes in the
  host's `--trace-pins` format (`trace-pins`), every flash operation
  (`trace-flash`) and power cuts. The semihosting command line
  (`-semihosting-config ...,arg=WORD`) carries `trace-pins`,
  `trace-flash`, `safe-boot` (no autorun: the port's safe-boot policy),
  `flash-timing=typ|max` (busy-waits the W25Q32's typical or worst-case
  sector erase and page program times, 45/400 ms and 0.7/3 ms, so the
  host's link timeouts meet realistic delays) and `cut=N[:K]` (the power
  fails in flash operation `N` after `K` bytes, the rest of it torn as in
  `SimFlash`; the firmware prints the cut and exits QEMU).
- **`tools/test-qemu-tether`** (run by `just test-qemu` after
  `tools/test-run-qemu`; about 15 s after the build, in four groups that
  run at once, each on its own QEMU board and flash file: checks 1-8,
  9-13, 14 and 15; the power cuts and the kills each run in parallel
  too, on their own copy of the flash): handshake and
  `INFO`; the plain console; the tethered REPL against the host REPL; every
  `t/qemu` program and a 3000-line output against `microraku FILE`
  (stdout, stderr, exit status); Ctrl-C of `loop { }` and of a sleeping
  `react`; a host claiming another bytecode format
  (`MICRORAKU_TETHER_IMAGE_VERSION`, a test hook of the host client);
  8 KiB of random bytes on the line; `RESET`; `--install` of the second
  program and then of `examples/blink.raku` (so every later install
  writes over stale slot and header data, and an erase that does not
  erase fails the run), a power cycle, autorun in place (`ram-images 0`),
  its output on a terminal that connects, and its LED timeline against
  the host's; injected power cuts at seven flash operations of an install
  (first erase, first, middle and last slot page, header erase, header
  program torn at 32 and 63 bytes) and SIGKILLs after the 2nd page program, a quarter and
  half of the way, at typical flash timing, each followed by a reboot
  that must find and run the old program; a completed install at the chip's worst-case timing (about 4 s for
  24 KB; the host's 1 s link timeout holds) that then wins; `UNINSTALL`; a board without a prelude. `tools/qemu-board` boots
  the same board for interactive use.
- **Not rehearsed:** USB enumeration and DTR, `stty` on a tty, real flash
  timing beyond the data-sheet numbers, the XIP cache after a program
  (QEMU has none), BOOTSEL/UF2, and the Pico 2's second core. Link speed
  does not carry over either: QEMU moves one UART byte per main-loop
  iteration (~35 KB/s), far below USB CDC.

### Tier 2: `ports/rp2350` (the VM on the Pico 2: amended 2026-12-03)

The Pico 2 firmware links the shared board runtime (`board-runtime`,
ADR 0010) and plugs in the chip. First run on a Pico 2 (RP2350 A4) on
2026-12-03: USB CDC enumeration, the console, the tethered REPL, Ctrl-C,
GPIO output, timers, flash installs with autorun after a reset, the
`bootsel` console command, and `just test-hw` (65/65, flashed with
picotool through `bootsel`, no button). What still needs a board to
confirm (GPIO edges from a real input, safe boot, latency) is listed under
Consequences.

- **Execution model.** Thread mode (`cortex_m_rt::entry`, no thread-mode
  executor) runs the runtime's synchronous main loop
  (`Runtime::run`). Embassy runs in an `InterruptExecutor` on the
  `SWI_IRQ_0` software interrupt (priority P3, as embassy-rp's GPIO
  interrupt): the USB device and CDC task, the HAL timer task and one edge
  task per claimed pin. We rejected running the runtime inside an Embassy
  task: it never awaits (the VM's HAL is synchronous by design), so it
  would block that executor; the interrupt executor preempts it instead.
  Interrupt-level code only moves bytes and pushes events into fixed-size
  rings; it never allocates and never runs Raku. Core 1 is not started.
- **Sleep.** `Platform::wait` asks the timer task for an alarm at the
  deadline (at most 1 s ahead, for the watchdog), then checks the event
  ring and the USB receive ring (when the runtime wants to wake on input)
  and executes WFI inside one critical section (ADR 0005). Every producer
  is an interrupt (TIMER0 alarm, `IO_IRQ_BANK0`, `USBCTRL_IRQ`, then the
  software interrupt), so nothing is missed and nothing busy-spins.
  embassy-rp's critical section also takes SIO spinlock 31; sleeping while
  holding it is fine with one core.
- **Memory** (`build.rs` generates `memory.x` from
  `port_common::layout::RP2350`, the single source of truth for flash; the
  former `src/layout.rs` is gone). Measured on the release build:

  | Region | Address | Size | Holds |
  | --- | --- | --- | --- |
  | `.data` | `0x2000_0000` | 13.3 KiB | the RAM-placed interpreter loop (`vm::run_slice`, 12.0 KiB) and embassy-rp's flash routines |
  | `.bss` | `0x2000_3530` | 8.8 KiB (M3: 9,028 B) | USB rings (1 KiB in, 2 KiB out), descriptors, Embassy task arenas (USB 1.1 KiB, 30 edge tasks 1.9 KiB, 2.6 KiB since the lost-edge check), event ring, timer table |
  | `.uninit` | `0x2000_55A0` | 472 KiB | Rust heap 88 KiB, GC heap 384 KiB, as the tier-1 tether board (128 + 320 KiB since M4, ADR 0012) |
  | stack | `0x2007_B5A0`-`0x2008_2000` | 26.6 KiB | guarded by `MSPLIM`; its top 8 KiB are SRAM8/9; the tether board measures a 16 KB peak; interrupts and the executor share it |

  The linker's `RAM` is the 512 KiB of main SRAM plus the scratch banks
  SRAM8 and SRAM9, which follow it directly: core 1 is never started, so
  (as the Pico SDK does for core 0) the stack's top lives there, and the
  8 KiB went to the Rust heap. The Rust heap (88 KiB) and the largest RAM
  image (`MAX_RAM_IMAGE`, 32 KiB; `Config::max_ram_image`) now match the
  tier-1 tether board, where the runtime's use of them was measured
  (~48 KB with a booted VM, 73.5 KB peak over the test programs); at
  80 KiB with the runtime's 128 KiB default image limit the Pico 2 would
  have had ~8 KB of headroom at peak and an untested limit.

  Flash: firmware ~297 KB in the 1 MiB `FIRMWARE` region (flash-bytes
  357,004 with the 60 KB prelude), plan as in ADR 0010 (slots at
  `0x100000`/`0x180000`, headers at `0x200000`, prelude at `0x202000`,
  littlefs from `0x222000`). The boot ROM blocks are placed as before
  (`.end_block` after `.gnu.sgstubs`, so `_stack_end` stays in RAM).
- **Prelude in the ELF.** `build.rs` runs the host `microraku
  --compile-prelude --blob` (`MICRORAKU_BIN`, else the newest
  `{$CARGO_TARGET_DIR,<repo>/target}/{release,test-fast,debug}/microraku`; a warning when the
  tool is older than its sources; `MICRORAKU_PRELUDE=FILE|none`), checks the
  blob (`PreludeBlob::parse`, size against the region) and links it into
  `.microraku_prelude` at the region's address (`ORIGIN(PRELUDE)` in the
  linker script). One ELF, and so one UF2, carries firmware and prelude:
  they cannot be flashed from different builds by accident. At boot the
  runtime finds it through `Flash::mapped`, checks it and verifies every
  image before running it in place.
- **RAM placement** as tier 1: `vm::run_slice` in `.data.ram_func.*`,
  the firmware crate at `opt-level = "s"`. 72 flash calls from the loop,
  checked by `tools/run-hw` against `ports/rp2350/ram-func-allow.txt`
  (tier 1's list; the panic paths differ slightly, and between the
  default and the `--features defmt` build: entries only one build calls
  are marked optional with a leading `?`, which the stale-entry report
  skips, so both builds pass with no stale entries; 73 calls with defmt).
- **HAL** (`src/picohal.rs`) over `rp2350-logic` (`ports/rp2350/logic`), a
  dependency-free `no_std` crate in the port's workspace with the
  chip-independent decisions, unit-tested on the host (`cargo test -p
  rp2350-logic --target <host>`, 31 tests since M3):
  - *Pins* (`PinBank` over `PinIo`): `hal-fake`'s semantics (GPIO 0-29; an
    output starts low, latched before its driver is enabled; reads of an
    output give its latch; listening only on inputs; stale events purged;
    `$pin.dropped` tracked). A finished program's listening stops and its
    configuration is forgotten, but levels stay. Levels and directions go
    straight to SIO's atomic `GPIO_OUT/OE_SET/CLR` and the pad's pull bits.
    Amended 2026-12-03 (board-mmio) so that `repr('MMIO')` and `Pin` agree,
    as they do on the host and QEMU: an output's latch is read from SIO
    `GPIO_OUT` (no copy in the bank, which an MMIO write would leave
    stale), and every `pin_configure` re-selects SIO in `GPIOn_CTRL` and
    re-enables the pad (`IE` on, `OD` and `ISO` off), not only the first.
  - *Edges*: embassy-rp owns `IO_IRQ_BANK0` (a strong `#[interrupt]`
    symbol; a second handler cannot link) and its handler only wakes an
    embassy-rp input future, so a pin's edges are awaited by an Embassy
    task owning the pin's `Flex` (created at its first `pin_configure`,
    never dropped). When it wakes it reads and clears the edges
    `IO_BANK0.INTR` latched (embassy-rp leaves them latched), stamps them
    with the HAL clock and pushes the listened ones (`decode_edges`: both
    edges of a short pulse are ordered by the level now). Edges latch in
    hardware; an edge between the task's read of the latch and its re-arm
    (which clears the latch) is recovered from the level (amended
    2026-12-03, see "Tier 2: the event path measured"); the timestamp is
    the task's, a few tens of microseconds after the pad changed.
  - *Timers* (`TimerTable`): 16 HAL timers, absolute periodic schedule,
    firings stamped with their scheduled time, ties in id order, as
    `hal-fake`; one task sleeps on `embassy_time::Timer::at` until the
    earliest and pushes the due firings. When the ring rejects a firing, a
    periodic timer skips its missed firings instead of looping through
    them with interrupts masked.
  - *Clock*: embassy-time's 1 MHz TIMER0 count; the HAL clock is re-based
    at each program's start (`Platform::program_start`), as tier 1 and the
    host; the runtime's own timeouts and GC pause timing use time since
    boot.
  - *MMIO* (`rp2350_logic::mmio`): 32-bit access to an allow-list only:
    SIO `CPUID`/`GPIO_IN`/`GPIO_HI_IN` (read), `GPIO_OUT`/`GPIO_OE` and
    their SET/CLR/XOR (bank 0), `IO_BANK0` GPIO 0-29 status (read) and
    control (with atomic aliases), `INTR0-3` (read), `PADS_BANK0` GPIO 0-29
    pads (with aliases) and `VOLTAGE_SELECT` (read), `TIMER0`
    `TIMERAWH/L` (read), and since 2026-12-03 (board-mmio) the 12 `PWM`
    slices' `CSR/DIV/CTR/CC/TOP` and `EN` (with aliases; the firmware uses
    no PWM, and a slice is a stimulus that runs while the CPU sleeps, ADR
    0011 section 7). Not the bank-1 outputs (the QSPI flash pins),
    spinlocks, interrupt enables, forces and status (`IO_BANK0`'s and
    PWM's), alarms or `VOLTAGE_SELECT` writes. One rule looks at the value:
    a `GPIOn_CTRL` write (or XOR/SET alias write) that sets `IRQOVER` is
    `AccessDenied`, because a forced GPIO interrupt ignores `INTE` and
    would re-enter forever, starving the main loop until the watchdog
    resets the board. `hal-fake` and the QEMU board apply the same rule.
    Each entry's RP2350 datasheet section is in the module's docs;
    `t/hw/mmio.raku` exercises every kind of entry and refusal on the
    board.
- **Host link** (`src/usb.rs`): USB CDC-ACM through embassy-usb, as before
  (VID:PID `1209:0001`, `microraku`/`microraku-pico2`, chip ID serial; so
  `--board auto` and `tools/run-hw` find `/dev/serial/by-id/
  usb-microraku_microraku-pico2_<ID>-if00`). `CdcAcmClass::split_with_control`;
  one task joins the device, a receive loop (packets into a 1 KiB ring; when
  full it waits and USB NAKs the host), a transmit loop (a 2 KiB ring in
  64-byte packets, a zero-length packet after a full one) and a control
  loop (`ControlChanged::dtr` is the runtime's `connected`; a drop clears
  the transmit ring). `Transport::write` never blocks: without DTR it
  discards, so an installed program never waits for an absent host.
- **Flash** (`src/flash.rs`): embassy-rp's `Flash::new_blocking`
  (`blocking_read/erase/write`, which run from RAM with interrupts off,
  call the boot ROM, flush the XIP cache and restore XIP through the boot
  ROM's saved setup), confined to the program slots and header copies so
  no store bug can overwrite the firmware or the prelude; `mapped` is the
  XIP alias at `0x1000_0000`.
  After every erase or program the firmware makes XIP fast again
  (`src/xip.rs`, below).
- **Safe boot and crashes** (`src/safeboot.rs`, policy in
  `rp2350_logic::safeboot`): the 8 s hardware watchdog is fed from thread
  mode only (every slice, every sleep step); a panic or HardFault (the
  HardFault vector clears `MSPLIM` and resets SP first, as on tier 1)
  records its cause in watchdog scratch 0 and resets through the watchdog,
  or halts on `bkpt` when a debugger is attached. At boot the record and the
  watchdog's reset reason (`WATCHDOG.REASON.TIMER` alone, as the Pico
  SDK's `watchdog_caused_reboot`: hardware resets and debugger warm resets
  clear `REASON`, and the record's magic, which a power-on or RUN-pin
  reset clears, is required too) count consecutive crash resets. We do not
  use `POWMAN.CHIP_RESET`'s `HAD_WATCHDOG_RESET_*` flags: they describe
  watchdog resets routed through `POWMAN_WDSEL`, ours goes through
  `PSM_WDSEL`, so a hang might never have counted; the count clears after 30 s up or a requested reset. At three,
  autorun is skipped once (`Config::autorun = false`) and the board's name
  in the banner and `HELLO` says so. We chose this over "hold a pin or
  BOOTSEL at boot": the Pico 2 has no reset button, holding BOOTSEL while
  plugging in starts the boot ROM's USB loader instead, and a strap pin
  needs wiring. The watchdog reset selects every PSM stage but the
  oscillators (`0x01FF_FFF3`, the Pico SDK's choice): embassy-rp 0.10's
  `Watchdog` writes the RP2040 layout (`0x0001_FFFC`), which on the RP2350
  selects the oscillators and leaves out the processors, so the firmware
  does not use it.
- `panic-probe` is gone (the firmware has its own handler, above).
  `defmt` + `defmt-rtt` stay an optional `defmt` feature (panics and faults
  are logged there); the console and the tether protocol never use defmt.
- `.cargo/config.toml` runner: `probe-rs run --chip RP235x` for interactive
  `cargo run`.
- **UF2** (`cargo run -p xtask -- uf2 ELF [--out F] [--family F]`,
  `crates/xtask/src/uf2.rs`): every `PT_LOAD` segment with contents at its
  physical address (so `.data`'s load image and the prelude are included),
  256-byte payloads at 256-byte-aligned addresses, family `RP2350_ARM_S`
  (`0xe48bff59`), uncovered bytes of a touched page zero, errors for
  segments outside the 16 MiB XIP window or overlapping. Unit tests check
  the block layout byte by byte against the UF2 specification, the
  addresses and family; the firmware's UF2 is byte-identical to an
  independent implementation's (a throwaway Python script). No external
  tool is needed; picotool is not in the flake.

### Tier 2: the event path measured (added 2026-12-03, M3)

Measured on the Pico 2 above with no wiring and no Debug Probe; the
numbers, how to reproduce them and what is still unverified are in
docs/board.md, "Measured on a Pico 2".

- **Wire-free edges.** `Pins::pin_pull(pin, pull)` (ADR 0005; `Pin.pull`
  in Board.raku) changes an input's pull and keeps it listening. A
  floating pad (GPIO 2 and 3 on a bare Pico 2) follows its pull within
  microseconds, so pulling it the other way is a real pad edge through
  the `IO_BANK0` latch, the GPIO interrupt, the edge task, the EventRing,
  the scheduler and `whenever`. RP2350-E9 (a pulled-down input latching
  at ~2 V) did not show on the A4: down, up, down read low, high, low
  every time. `hal-fake` and the QEMU board model a floating pin the same
  way (the pull sets the level), so `t/spec/board-pull.raku` passes on
  all three tiers with identical output. We rejected letting outputs
  listen to their own edges (simpler stimulus, but a HAL rule change
  and a host model of self-edges) and waiting for `repr('MMIO')` (PWM
  as the stimulus, ADR 0011): the pull API is small and also useful for
  buttons.
- **Lost-edge check.** embassy-rp's input future clears the pin's latch
  when it arms, so an edge between the edge task's read of the latch and
  the re-arm left no trace. The task now compares the level right after
  arming with the level it last reported and reports the difference
  (`rp2350_logic::pins::edges_since`, which also infers the opposite edge
  before a latched one that could not have happened from the last
  level), so a program always ends with the pin's real level.
- **XIP clock** (`src/xip.rs`, decision in `rp2350_logic::xip`). The boot
  ROM leaves XIP in `BBh` dual I/O at `clk_sys / 3` (`QMI.M0_RCMD =
  0xbb`, `M0_TIMING = 0x6000_7203`): its scan found quad mode unusable
  (the flash's QE bit is clear). The firmware asks the ROM
  (`flash_select_xip_read_mode`) for the same mode at `clk_sys / 2`, 75 MHz,
  at boot and after every flash erase or program (embassy-rp restores the
  ROM's setup). A native call went from 52 to 24-32 µs (by build layout). Quad mode would need
  a status-register write; not done without a probe to recover a board
  that no longer boots.
- **WFI counter.** `timers::sleep` adds the time spent in WFI to a
  counter, `Platform::idle_us`, which `INFO` reports as `idle-ms`.
- **Board-only programs** (`t/hw/*.raku`): real time and real pads, so no
  host reference; `tools/run-hw` runs them after the tier-1 set and
  passes one that exits 0 with a complete TAP plan and every `# metric
  TABLE.KEY VALUE` within budgets.toml (`[hw]`, `[gc] max_pause_us`; a
  leading `# hw-info-metric: KEY FIELD` reads a metric from `--info`
  after the run). `xtask budgets --hw-log LOG` reads the same lines from a
  saved log; it never ratchets them (board timings are noisy: each budget
  is the worst of four runs plus 25%).
- **What the numbers say.** The ISR path is fast (pad to `Edge.at` in a
  few tens of µs; the firmware's sleep wakes 25-45 µs after a deadline).
  What costs is the VM's path from the event to the `whenever` body:
  1.4 ms median idle (`.edges`; ~1.06 ms for `.rising`), against 19k
  instructions (0.13 ms at one cycle each) for the same kind of path on
  tier 1. Everything outside the RAM-placed loop runs from flash through
  the 16 KiB XIP cache: 94% hits on an event-heavy program, and with
  ~110 cycles per miss about a third of the time is spent waiting for
  flash. Inside the loop a program runs at 1.3 cycles per instruction,
  native and prelude paths at 2-3, the event and sleep paths at up to 8.
  Ways out, none taken here: more code or the prelude in RAM (the GC heap
  would have to shrink), quad XIP, or a shorter event path in the prelude
  and VM.
- **repr('MMIO') on the board** (2026-12-03). `t/hw/mmio.raku` reads and
  writes every kind of allow-listed register (SIO, `IO_BANK0`,
  `PADS_BANK0`, `TIMER0`'s raw count against `now`) and checks each kind
  of refusal (`BadAddress`, `AccessDenied`, the `IRQOVER` value rule, a
  misaligned instance) without the board noticing. `t/hw/mmio-edges.raku`
  is M3's demo: edges made by one pad-register write (lag 225 µs median),
  then by PWM slice 1 at 100 Hz, a stimulus no Raku code times: the event
  path alone is ~0.8 ms median from an idle board, and `Edge.at` stays
  within tens of µs of the PWM's schedule even during a 23 ms collection.
  `t/spec/mmio.raku` and `t/qemu/mmio-sio.raku` run in the tier-1 set,
  so host, QEMU and silicon print the same for them.
- **Edge storms** (2026-12-03, m3-fix). The edge tasks run in the
  interrupt executor, ahead of thread mode; one that re-arms at once after
  every edge let a listened pin driven at 1 MHz (PWM routed to it through
  MMIO) keep the CPU in interrupts until the watchdog reset the board.
  The tasks now share a re-arm budget (`rp2350_logic::edgebudget`, a
  generic cell rate: a burst of 64 wake-ups, then one per 50 µs, in
  microseconds since boot, as the HAL clock restarts with each program);
  above it edges merge in the pin's latch. `t/hw/edge-storm.raku`
  checks it. Timer events still share the ring with the storm's edges and
  are dropped while it is full (docs/board.md, "Edge storms").

### Runners

- `tools/run-<tier> [ELF]`: without an ELF the runner builds its port
  (profile from `runners.toml`, `MICRORAKU_PROFILE` overrides). It prints TAP
  on stdout, preceded by `# key: value` comments (`firmware`, `flash-bytes`,
  `ram-static-bytes`, `ram-code-bytes`, `ram-func-flash-calls`, `sections`,
  and on tier 2 `board`), and exits 0 when the
  stream is complete and passing, 1 when tests failed or timed out, 2 when it
  could not run (no board, missing tool, build failure). Messages for humans go
  to stderr; the reason is also on stdout as `Bail out! ...`.
- `tools/run-qemu [FILE.raku...]` builds everything and runs the given
  programs (default: `t/qemu/*.raku`, then the spec files selected by
  `t/qemu/spec-list.txt`: globs, `!` exclusions, and an error for a pattern
  that matches nothing; today `t/spec/*.raku` and `examples/*.raku`, so new
  spec files run on the board automatically; `--list` prints the set); `tools/run-qemu FIRMWARE [SUITE]` runs prebuilt
  ELFs. Building means: build the host `microraku` (`port-host`, profile
  `test-fast`; `MICRORAKU_BIN` overrides), compile the prelude bundle and
  each program into images under `<target>/qemu-suite/`, run each program on
  the host from source and from the images under the board's Rust-heap limit,
  with its own arguments as `just spec` passes them (`# microraku-args:`
  lines and a sibling `.events` file; only `--events` and `--event-queue`
  have a board counterpart, anything else fails the program on the host)
  and with `--trace-pins` (the two runs must agree on stdout, exit status
  and pin writes), write the manifest, then build the qemu workspace with
  `MICRORAKU_QEMU_SUITE` set. It adds `# suite-flash-bytes`,
  `# prelude-image-bytes`, `# program-image-bytes` and
  `# flash-bytes-with-images` to the size report, checks the RAM loop's
  flash calls against the allow-list, and fails when a staged program has no
  result line, when host source and image runs disagree, when a program
  does not pass on the host (exit status other than 0 or its
  `# qemu-exit: N` header directive, or a top-level `not ok` without
  `# TODO`: equal output on both sides proves nothing if both are wrong),
  when a program exceeds the host Rust-heap limit, when the board leaves
  less Rust heap free than that limit, or when a call is not allowed or
  cannot be demangled (`# run-qemu: ...` lines, exit 1), besides QEMU's exit
  status and the TAP verdict.
- `tools/test-run-qemu` (run by `just test-qemu` after the suite) is the
  runner's regression test: programs in `t/qemu/selftest/` that fail the
  same way on both sides, an unexpected exit status, a Rust-heap hog, a host
  limit above the board's headroom, icount independence from earlier
  programs, a corrupted image (the diagnostic must name entry, image and
  verifier message), the spec selection list, the demangler against
  `c++filt`, and the event path (a pin timeline that differs while the
  output matches fails, a deadlock is reported on both sides, a per-file
  argument without a board counterpart is rejected on the host).
- `runners.toml` has one table per tier. Environment overrides refine
  design.md's single `MICRORAKU_RUNNER`, because one exported variable must
  not break the other tier (`MICRORAKU_RUNNER=picotool` in a shell would make
  `run-qemu` fail): `MICRORAKU_<TIER>_RUNNER` (`QEMU`, `HW`) wins and must
  name a runner of that tier; `MICRORAKU_RUNNER` applies only when it names a
  runner of the tier being run, otherwise it is ignored with a warning on
  stderr; then `runners.toml`. `timeout` and `profile` follow the same order
  (`MICRORAKU_<TIER>_TIMEOUT`, then `MICRORAKU_TIMEOUT`; likewise `PROFILE`)
  since flashing a board needs a longer timeout than QEMU. Runners known
  today: `qemu` (tier 1); `probe-rs`, `picotool` and `none` (tier 2). The file uses a flat TOML
  subset that the scripts read with awk, so the runners need only bash and
  coreutils-level tools, called by name from PATH (plus `cmp`).
- Firmware size comes from the ELF program headers and symbol table, read
  with `readelf`, else `llvm-readelf`, else the toolchain sysroot's
  `llvm-readobj` (llvm-tools component). `flash-bytes` sums `FileSiz` over
  `PT_LOAD` segments; `ram-static-bytes` sums `MemSiz` over the segments in
  RAM (copied at reset, `VirtAddr != PhysAddr`, or without a file image).
  Berkeley `size -B` is not used: `.data` holding only RAM-placed code is
  flagged `AX`, so `size` counts it as text and under-reports RAM.
- `tools/run-qemu` runs QEMU under `timeout` with `-nographic -monitor none
  -serial none`, semihosting and `-icount shift=7,sleep=off`, and checks QEMU's exit
  status as well as the TAP plan.
- `tools/run-hw [--list] [ELF] [FILE.raku...]` (amended 2026-12-03) builds
  the host `microraku` (`MICRORAKU_BIN` overrides) and the firmware with it
  (so the baked-in prelude matches), prints the size report and checks the
  RAM loop's flash calls against `ports/rp2350/ram-func-allow.txt` (and that
  there is code in RAM). It takes a per-board `flock`
  (`<lock_dir>/microraku-board-<name>.lock`): it tries every board in
  `[hw.boards.*]` and takes the first free one, or waits up to `lock_wait`
  seconds for the first; `MICRORAKU_BOARD` pins one. With no board tables it
  auto-detects exactly one probe from `probe-rs list`. It flashes with
  `probe-rs download` + `probe-rs reset`, `picotool load -v -x <elf> -t elf
  [--ser S]` (board in BOOTSEL), or not at all (runner `none`: a board
  flashed by UF2), waits until the by-id console (or a configured `tty`, or
  `MICRORAKU_HW_PORT`, any `--board` port) answers `microraku --board PORT
  --info` (test 1), then runs each program with `microraku FILE` on the host
  and `microraku --board PORT FILE` on the board and compares stdout and exit
  status (one test each; a difference prints the first differing line, both
  statuses and the board's stderr; `program_timeout` per program), and one
  tethered REPL exchange against the host REPL. Programs default to
  `tools/run-qemu --list`; those with an event script or `# microraku-args:`
  are skipped (a board run cannot take arguments yet). No board: `Bail out!`
  with the reason, exit 2. The old `tap` console command is gone with the
  skeleton's console.

### New dependency crates

| Crate | Version | Used by | Why |
| --- | --- | --- | --- |
| `cortex-m` | 0.7 | both | Core peripherals, `MSPLIM`, `critical-section` impl (qemu) |
| `cortex-m-rt` | 0.7 | both | Reset, vector table, `link.x` |
| `cortex-m-semihosting` | 0.6 | qemu | Console and exit status under QEMU |
| `embedded-alloc` | 0.7 (`llff`) | both | Global allocator (pulls `linked_list_allocator`) |
| `embassy-rp` | 0.10 | rp2350 | RP2350 HAL, `IMAGE_DEF`, time driver, USB driver, OTP chip ID |
| `embassy-executor` | 0.10 | rp2350 | Async executor (an interrupt executor since 2026-12-03) |
| `embassy-sync` | 0.8 | rp2350 | `Signal` between the runtime and the tasks (already a dependency of embassy-rp and embassy-usb) |
| `embassy-futures` | 0.1 | rp2350 | `select`, `join4` (already a dependency of embassy-usb) |
| `critical-section` | 1.2 | rp2350 | shared state with the tasks (already used by both ports and `hal`) |
| `embassy-time` | 0.5 | rp2350 | Timers |
| `embassy-usb` | 0.6 | rp2350 | USB device stack, CDC-ACM class |
| `static_cell` | 2.1 | rp2350 | `'static` buffers for USB without `static mut` |
| ~~`panic-probe`~~ | 1.0 | removed 2026-12-03 | the firmware's own handler records the crash for safe boot |
| `defmt`, `defmt-rtt` | 1.0 | rp2350, optional | Debug logging behind the `defmt` feature |

None of these reach the core crates; `port-common` has no dependencies. The
tier-1 VM integration added none (the core crates are path dependencies, and
the suite crate's only build dependency is `port-common`), nor did the
tether board (`board-runtime` is a path dependency; the prelude crate's
only build dependency is `port-common`).

## Consequences

- `just test-qemu` (calls `tools/run-qemu`) builds the host interpreter, the
  firmware and the suite, and runs every `t/qemu` program and every listed
  spec file on the M33: about ten seconds of QEMU (~2.5e9 guest
  instructions) after the first build, then `tools/test-run-qemu` (a few
  seconds). Its output is the evidence that the same images
  produce byte-identical output on the host and on a Cortex-M33.
- `just test-qemu` then runs `tools/test-qemu-tether`: the M2 workflow
  (tethered REPL, run, install, autorun, power cuts, uninstall) through the
  real host client against the shared board runtime on the M33, about
  26 s, before any Pico 2 is attached. What it cannot rehearse is listed
  in "Tier 1: the tether board".
- `flash.vm_bytes_max` (from the firmware ELF) is the VM alone: core crates,
  builtins, HAL, port. The suite ELF is reported beside it without a budget.
  The firmware build and `xtask budgets` only see each other when the
  firmware is built into `ports/qemu/target` (no `CARGO_TARGET_DIR`).
  Superseded: `xtask budgets` takes `flash.vm_bytes_max` from the
  `# flash-bytes` line of the `tools/run-qemu` run that also gives the
  icounts (same build, wherever it went), and its ELF scan looks in
  `` too and prefers the newest ELF. The scan of
  `ports/*/target` alone had read a stale ELF for weeks of agent builds and
  hid a +23.8 KB regression (225,836 -> 249,636 B).
- `budgets.toml [qemu]` holds exact instruction counts of the `t/qemu`
  programs and `vm-boot`; any change to the VM's code paths moves them, so
  they are re-measured (`cargo run -p xtask -- budgets --ratchet`) after
  core changes.
- Superseded (2026-12-03): tier 2 runs on an attached Pico 2 (`just
  test-hw`, 80 tests with t/hw, about 80 s including build and flash).
  Was: tier 2 can only be built here, not run: no board is attached. `run-hw`
  was exercised end to end against the simulated board over TCP (runner
  `none`, `MICRORAKU_HW_PORT`): 61 programs and the REPL pass, a board
  that differs fails with the first differing line, no board exits 2. The
  probe-rs and picotool command lines are unchanged from the skeleton and
  untested (picotool is not in the flake).
- Confirmed on the Pico 2 on 2026-12-03 (M2, M3): USB enumeration and
  by-id name, DTR, CDC flow control under 3,000 lines of output during
  pin events, the interrupt executor and WFI sleep (93.6% of an idle
  program's run asleep, no lost events), GPIO edges through embassy-rp's
  handler and the latch, their latency, timer accuracy, flash writes from
  the store while XIP runs, `picotool load` of the ELF. Still needs a
  board (and partly a Debug Probe) to confirm: idle current; edges from a
  real (bouncing) button; the watchdog reset selection (`0x01FF_FFF3`),
  that a hang ended by the watchdog sets `REASON.TIMER` (banner:
  "restarted after a hang") and that the scratch register survives it, for
  safe boot; the stack running into SRAM8/9; the HardFault vector on a
  stack overflow; the UF2 drag-and-drop (the boot ROM must accept the
  family and the prelude blocks far from the firmware).
- The gate covers the port workspaces' host-testable parts and the Pico 2
  build: `just check` type-checks `ports/rp2350` (built without a prelude,
  `MICRORAKU_PRELUDE=none`), and `just unit` runs `cargo test` in
  `ports/common` (protocol, program store and its power-loss tests, board
  runtime) and `rp2350-logic`'s host tests.
- Bumping Embassy is a lock-file change per port, checked against the pinned
  toolchain by the MSRV-aware resolver.
