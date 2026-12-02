# ADR 0006: Firmware ports, tier runners and their dependencies

Status: accepted (2026-12-02); amended 2026-12-02 (tier 1 runs the VM:
program suites, memory budget, exact instruction counts); amended
2026-12-02 (tier 1 board event path: alarm interrupt, simulated pins and
timers, event scripts, pin timelines; suite format version 2); amended
2026-12-02 (alarm punctuality check, `late-alarm` self-test flag, pure
event-path ratchets)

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
print exactly what the host printed. Tier 2 (`ports/rp2350`) is still a
skeleton that boots, proves the allocator and RAM-placed code, and reports
TAP; it is structured so the VM drops in the same way.

## Decision

### Layout

```
ports/common/        port-common: TAP writer, line editor, smoke cases, program
                     suite format, streaming output check (no deps)
ports/qemu/          microraku-qemu: the VM on a Cortex-M33, QEMU mps2-an505 (tier 1)
ports/qemu/suite/    microraku-qemu-suite: the program partition as a data-only ELF
ports/qemu/ram-func-allow.txt  flash calls the RAM-placed loop may make
ports/rp2350/        microraku-rp2350: Pico 2 on Embassy (tier 2)
t/qemu/              tier-1 programs; spec-list.txt selects t/spec files
runners.toml         runner selection and settings
tools/run-qemu       tier-1 runner
tools/run-hw         tier-2 runner
tools/lib/runner.bash  helpers shared by the runners
```

- Each port directory is its own cargo workspace (`[workspace]` in its
  `Cargo.toml`) with its own `Cargo.lock`, `.cargo/config.toml` (target
  `thumbv8m.main-none-eabihf` and the `cargo run` runner), `build.rs` and
  profiles. `release` and `size` match the root workspace: LTO,
  `opt-level = "z"`, `panic = "abort"`, one codegen unit; debug info stays in
  the ELF only. Exception: the tier-1 firmware crate itself is built at
  `opt-level = "s"` (see "RAM placement").
- Workspaces use `resolver = "3"`: the lock files only contain versions whose
  `rust-version` admits the pinned toolchain (1.90). Example: `fixed` 1.31
  needs 1.93, so embassy-rp resolves to 1.30.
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
  | GC heap | 384 KiB static in `.uninit` | `gc::Heap::from_static` (1/65 of it is the allocation bitmap); every Raku value |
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
  of the body) and `# icount KEY-gc-max-pause`, ratchets in
  `budgets.toml [qemu]`. `t/qemu/react-idle.raku` (a body that toggles and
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
  was silently skipped. A name it cannot decode now fails the run. Indirect calls (natives through `fn` pointers) are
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
  `# stats KEY: insns=N heap-peak=B gc-runs=C gc-max-pause-insns=P`; a
  failing one adds the first differing line (`#     host: ...` /
  `#     qemu: ...`), the exit statuses and its stderr. Boot reports
  `# icount vm-boot N` (fresh VM plus prelude), its breakdown
  `# stats vm-boot: new-vm-insns=N prelude-image-insns=A/B/C` (building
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

### Tier 2: `ports/rp2350`

- Embassy: `embassy-rp` 0.10 (`rp235xa`, `time-driver`,
  `critical-section-impl`), `embassy-executor` 0.10 (`platform-cortex-m`,
  `executor-thread`), `embassy-time` 0.5, `embassy-usb` 0.6. embassy-rp emits
  the RP2350 `IMAGE_DEF` block (Secure executable) into `.start_block`.
- `src/layout.rs` is the single source of truth for memory: `build.rs`
  includes it and generates `memory.x` (FLASH = the firmware partition), and
  the firmware includes it as `mod layout`. Compile-time assertions check that
  the partitions tile the 4 MiB flash, are sector aligned, and that image slots
  are 64 KiB aligned. The plan:

  | Offset | Size | Region |
  | --- | --- | --- |
  | `0x000000` | 1 MiB | `FIRMWARE` (this ELF) |
  | `0x100000` | 512 KiB | `PROGRAM_SLOTS[0]` (image A, XIP) |
  | `0x180000` | 512 KiB | `PROGRAM_SLOTS[1]` (image B, XIP) |
  | `0x200000` | 8 KiB | `PROGRAM_HEADER` (two copies, one per sector) |
  | `0x202000` | 2040 KiB | `LITTLEFS` (4 KiB blocks) |

  Install writes the slot the current header does not name, verifies it,
  then writes a header with a higher sequence number into the sector holding
  the older header copy; boot picks the valid copy with the highest sequence.
  The header format belongs to the `bytecode` crate. The RP2350 boot ROM's own
  partition tables are not used. A program slot can hold a
  `port_common::suite` blob, which is how tier 2 will run the tier-1 suite.
- The boot ROM blocks (`.start_block`, `.bi_entries`, `.end_block`) are
  placed as in embassy's rp235x examples, except `.end_block` goes after
  `.gnu.sgstubs` instead of after `.uninit`: the latter moves cortex-m-rt's
  `_stack_end` into flash and silently disables the stack guard.
- Heap: 400 KiB linked-list allocator in `.uninit`; stack guard via
  `MSPLIM`, rounded up as on tier 1. Not
  `embassy_rp::install_core0_stack_guard`: on rp235x it writes `_stack_end`
  to `MSPLIM` unrounded (it is not an MPU region there). `heap::init` takes
  effect once (an `AtomicBool` guard), so a second call cannot re-initialise
  the allocator under live allocations; the same holds on tier 1. When the
  VM lands, split it like tier 1 (384 KiB GC heap, 80 KiB Rust heap).
- Console: USB CDC-ACM, VID:PID `1209:0001` (pid.codes test PID, private use
  only; a real PID is needed before distributing boards), manufacturer
  `microraku`, product `microraku-pico2`, serial number = the chip ID in hex,
  so Linux names it `/dev/serial/by-id/usb-microraku_microraku-pico2_<ID>-if00`.
  Input is echoed as typed; a line `tap` prints the smoke-test TAP; any other
  line is echoed back. This is the stand-in for the tethered REPL.
- GPIO25 (the Pico 2 LED) blinks at 1 Hz from an Embassy task as a heartbeat.
- `panic-probe` is the panic handler. `defmt` + `defmt-rtt` are an optional
  `defmt` feature (off by default); test output never goes through defmt.
- `.cargo/config.toml` runner: `probe-rs run --chip RP235x` for interactive
  `cargo run`.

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
  today: `qemu` (tier 1); `probe-rs` and `picotool` (tier 2). The file uses a flat TOML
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
- `tools/run-hw` takes a per-board `flock` (`<lock_dir>/microraku-board-<name>.lock`):
  it tries every board in `[hw.boards.*]` and takes the first free one, or
  waits up to `lock_wait` seconds for the first; `MICRORAKU_BOARD` pins one.
  With no board tables it auto-detects exactly one probe from `probe-rs list`.
  It flashes with `probe-rs download` + `probe-rs reset` (or `picotool load
  -v -x <elf> -t elf [--ser S]` with the board in BOOTSEL), finds the console
  by its by-id name (or a configured `tty`), sends `tap`, and reads TAP until
  the plan is complete. If the console drops mid-stream (re-enumeration) the
  attempt is discarded to stderr and retried until the deadline; only the
  final attempt reaches stdout and the verdict, so stdout carries one plan.

### New dependency crates

| Crate | Version | Used by | Why |
| --- | --- | --- | --- |
| `cortex-m` | 0.7 | both | Core peripherals, `MSPLIM`, `critical-section` impl (qemu) |
| `cortex-m-rt` | 0.7 | both | Reset, vector table, `link.x` |
| `cortex-m-semihosting` | 0.6 | qemu | Console and exit status under QEMU |
| `embedded-alloc` | 0.7 (`llff`) | both | Global allocator (pulls `linked_list_allocator`) |
| `embassy-rp` | 0.10 | rp2350 | RP2350 HAL, `IMAGE_DEF`, time driver, USB driver, OTP chip ID |
| `embassy-executor` | 0.10 | rp2350 | Async executor (thread mode) |
| `embassy-time` | 0.5 | rp2350 | Timers |
| `embassy-usb` | 0.6 | rp2350 | USB device stack, CDC-ACM class |
| `static_cell` | 2.1 | rp2350 | `'static` buffers for USB without `static mut` |
| `panic-probe` | 1.0 | rp2350 | Panic handler (fault visible to probe-rs) |
| `defmt`, `defmt-rtt` | 1.0 | rp2350, optional | Debug logging behind the `defmt` feature |

None of these reach the core crates; `port-common` has no dependencies. The
tier-1 VM integration added none (the core crates are path dependencies, and
the suite crate's only build dependency is `port-common`).

## Consequences

- `just test-qemu` (calls `tools/run-qemu`) builds the host interpreter, the
  firmware and the suite, and runs every `t/qemu` program and every listed
  spec file on the M33: about ten seconds of QEMU (~2.5e9 guest
  instructions) after the first build, then `tools/test-run-qemu` (a few
  seconds). Its output is the evidence that the same images
  produce byte-identical output on the host and on a Cortex-M33.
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
- Tier 2 can only be built here, not run: no board is attached. `run-hw` was
  exercised against a fake probe and a pseudo-terminal console (pass, fail,
  stalled stream, console dropped mid-stream then back). The picotool command
  line is untested until `picotool` is in the flake.
- Integrating the VM into tier 2 means: depend on the core crates by path,
  implement the `hal` traits over Embassy, call `run_loop` inside its
  `vm::run_slice`, read a suite (or the installed program) from a program
  slot, and reuse `port_common::suite` / `expect` / `timeline` to report
  TAP. The HAL's event side is rehearsed on tier 1: the RP2350 port pushes
  into an `EventRing` from embassy-rp's timer alarm and GPIO interrupts,
  and sleeps exactly as `ports/qemu/src/board.rs` does.
- `just check` does not cover the port workspaces yet; it should build them
  (and `cargo test` in `ports/common`) so core-crate changes that break the
  embedded build are caught at the gate.
- Bumping Embassy is a lock-file change per port, checked against the pinned
  toolchain by the MSRV-aware resolver.
