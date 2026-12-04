# ADR 0012: The standalone REPL: the compiler on the board

Status: accepted (2026-12-03), implemented the same day (M4) after two
reviews; what the reviews and the implementation changed is in "Review
and implementation" at the end, and the decisions below are marked where
they changed. Amends ADR 0004 (the board's `max_depth`, the stack table),
ADR 0006 and ADR 0010 (the RAM split of the M33 firmwares, the plain
console). Verified on a Pico 2 the same day (tier 2): see "Verified on a
Pico 2" at the end, and a third review's fixes in "Second review".
Amended by ADR 0016 D7 and D8 (M7, 2026-12-04): compile-time values are
written into the line's image (no `ConstVal` copy, R21's `to_const` is
gone), and the tethered REPL evaluates constants on the computer.
Amended by ADR 0017 D1 (M8 step 2, 2026-12-04): the runtime also compiles
whole programs from source (`Runtime::run_source`, `install_source`), with
this ADR's compile path, for the browser playground's editor.
Amended by ADR 0018 D3 and D7 (M9 steps 2-5, 2026-12-04): on the ESP
boards the stack floor and its guard come from a layout carved at boot
(`esp_logic::boards::carve`), not a linker symbol of our own.

## Context

M4 ("Standalone REPL", `docs/milestones.md`) puts the compiler on the
board: "Compiler on the board within its flash budget; regex literals
decided for on-device REPL". Until now the board's plain console only
explains how to connect `microraku --board` (ADR 0010), the host compiles
every line, and `budgets.toml` carries a provisional, unmeasured
`vm_compiler_bytes_max = 307200` ("VM + compiler, ~300 KB") although the
VM alone is already 309,900 B.

What the board has (Pico 2, RP2350, 520 KiB SRAM, 4 MiB flash; the QEMU
tether firmware mirrors it with 512 KiB):

* Flash (`port_common::layout::RP2350`): firmware 1 MiB at 0, slots A/B
  512 KiB each, two header sectors, the prelude region 128 KiB at
  `0x202000` (the blob is 60,528 B), littlefs 1,912 KiB.
* RAM: GC heap 384 KiB, Rust heap 88 KiB (~47.5 KB in use once a VM has
  booted), `.data`/`.bss` 22,960 B on the Pico (16,944 B on QEMU; `.data`
  holds the RAM-placed interpreter loop), and the stack gets the rest:
  **26,192 B on the Pico, 24,016 B on the QEMU tether firmware**, guarded
  by `MSPLIM`. The VM's own run path peaks at ~16 KB.
* The watchdog resets the Pico after 8 s without a slice (`safeboot`).

Constraints: core crates stay `no_std` + target-neutral; the compiler
never depends on `vm-core` (Evaluator trait); no new dependency crates;
images are verified before they run; the tether protocol and the host
tool keep working unchanged; the standalone REPL prints the same
transcript as the host REPL for the same input.

## Measurements (2026-12-03)

All probes were throwaway changes in a scratch worktree of 7ca6044 (none
is committed): `board-runtime` with `parser` and `compiler` as
dependencies and a minimal REPL path in the plain console (parse with
`parse_repl`, compile against an `Env` built from the session VM's global
names, load as a REPL job), reporting Rust-heap peak (the ports' tracking
allocator, peak reset before each phase), stack peak (painted, repainted
before each phase) and time per line. Builds: `thumbv8m.main-none-eabihf`,
release (`opt-level = "z"`, LTO, `codegen-units = 1`, the firmware crate
at `"s"`), as the firmwares ship.

### Flash

| Firmware | HEAD | + parser + compiler | Δ |
| --- | --- | --- | --- |
| QEMU tether (`microraku-qemu-tether`) | 330,400 | 564,944 | +234,544 |
| Pico 2 (`microraku-rp2350`, incl. the 60,528 B prelude blob) | 372,404 | 595,652 | +223,248 |

(Absolute values come from a worktree at a longer path, whose panic
locations make `.rodata` ~2.5 KB larger than a build in the repository;
compare the deltas.) Of the tether delta, by symbol (`llvm-nm
--size-sort`): `compiler` 90,182 B (`decl` 28.5 K, `expr` 26.6 K, `stmt`
13.4 K, `func` 6.9 K, `call` 6.8 K, `native` 2.9 K, `scan` 2.5 K, `fold`
1.4 K, `mmio` 0.9 K); `parser` 72,946 B (`expr` 16.8 K, `term` 12.9 K,
`regex` 12.6 K, `decl` 9.3 K, `stmt` 7.4 K, `quote` 5.8 K, `sig` 3.9 K,
`cursor` 3.9 K); generic code instantiated for them ~41 KB (B-tree
collections 12.6 K, drop glue 5.5 K, slices 5.4 K, `Clone` of AST nodes
5.3 K, ...); `.rodata` +19.2 KB (messages, tables); the probe's REPL glue
3.6 KB. The firmware code of the Pico 2 with the compiler is 535,124 B:
**51% of its 1 MiB firmware region**.

### RAM: the Rust heap

On the QEMU tether firmware (88 KiB Rust heap, real M33 data layout):

* Idle after boot: 47,304–47,644 B of 90,112 used; GC heap 59,984 B of
  393,216 used (the prelude's objects).
* A separate compile environment (`compiler::Env`, a `BTreeSet<String>` of
  the 355 global names, 3,305 B of names) costs **12,632 B** and 557k
  instructions to build. The VM already holds the same names in its own
  `BTreeMap` (`Vm::global_names`).
* Typical REPL lines (5–94 B of source: arithmetic, `my`, `sub fib`, a
  class with a method, `for`, `try`/`CATCH`, `given`, an MMIO class):
  compile peak **+1.3 to +6.0 KB** above idle, AST 0.3–1.9 KB, images
  120–772 B.
* A dense 517 B class (5 attributes, 5 methods, typed over 12 lines):
  AST 13.4 KB, compile peak **+22.3 KB (43 B per source byte)**, image
  2,300 B.
* A 1,037 B class in a fresh session, and the 517 B class after 18
  typical lines (Rust heap then 67 KB used: the session's images and VM
  tables grow by ~7 KB): **`Bail out! panic: memory allocation of 48
  bytes failed`** — the board dies; today's allocators panic on failure.
* Host (x86_64, counting allocator) over every `t/spec`, `t/qemu` and
  `examples` file (1.2–9.1 KB): compile peak 18–48 B per source byte;
  the largest single allocation is 1,216 B for REPL lines and 2–4× the
  source size for whole files (Vec doubling of code and image buffers).
* Compiling the prelude itself (host, x86_64): `core.raku` (33 KB) peaks
  at **845 KB**, `Test.raku` at 241 KB.

### RAM: the stack

Every pathological nesting shape of `crates/parser/examples/stack.rs`
plus closures (`sub {`), `try`, `given`/`when`, anonymous classes,
interpolated blocks, ..., 28 shapes, each nested as deep as `max_depth`
allows (the deepest input that parses, then compiled) and one level
deeper (must fail with "Nesting too deep"), on the QEMU tether probe with
a larger stack (M33, painted). Bytes from the top of the stack, including
the probe's ~8 KB runtime call path (`step` → `service` → `line` →
compile; parsing `1` peaks at 8,580, compiling it at 7,932):

| `max_depth` | worst parse | worst compile |
| --- | --- | --- |
| 16 | 22,372 (anon class) | 18,364 (method chain) |
| 24 | 29,468 (anon class) | 23,804 (method chain) |
| 32 | 37,432 (anon class; closures 37,144) | 29,244 (method chain; closures 28,180) |
| 48 | 51,164 (anon class; closures 50,780; `try` 45,532) | 40,124 (method chain; closures 37,860) |

About 0.9 KB per level for the worst parse paths and 0.7 KB per level for
the worst compile path (method chains: cheap to parse, one recursion per
link to compile). ADR 0004's table (≤ 34 KiB at 48) did not cover
closures, `try` blocks or anonymous classes. **On today's firmware 22
nested parentheses (depth 44 < 48) end in `Bail out! HardFault: stack
overflow`** on the tether board: the default `max_depth` is not safe on
the boards' stacks.

Found on the way: an input that exceeds `max_depth` by exactly its last
node (`$x` followed by 47 `.abs` at depth 48) is reported as
`Incomplete`, so a REPL reads the next line into it and reports the error
there (the next line is lost). "Nesting too deep" must never be
`Incomplete` (host REPL and the boards alike).

### Time

QEMU with `-icount shift=0` (exact guest instructions): typical lines
56k–301k instructions (parse 6k–135k), the 517 B class 1.86M (parse
0.94M: the scannerless parser costs ~2k instructions per source byte),
building a separate `Env` 557k. The Pico 2 ran GC code at ~1.5 cycles
per instruction (ADR 0011); with 1.5–3 cycles for the larger, branchier
compiler running from XIP flash, a typical line compiles in **0.6–6 ms**
at 150 MHz, the 517 B class in 12–37 ms. Not measured on the board: its
console (`/dev/ttyACM0`, `root:dialout`) was not accessible to this
session; the plan measures it (`[hw]` budget below).

## Decision

### (a) Flash: the compiler comes along whole; a real budget

The parser and compiler link into both board-runtime firmwares unchanged
(no board-only subset, no feature flags): **+224 to +235 KB**. That is a
lot next to the VM, but the firmware region is 1 MiB and flash is not
the constraint: with the compiler the Pico 2 firmware uses 51% of it, and
the program slots, prelude region and littlefs are untouched.

* `budgets.toml [flash] vm_compiler_bytes_max` becomes **589,824 B (576
  KiB)**: the tether firmware (VM, builtins, board runtime, parser,
  compiler; no prelude, which has its own region and ratchet) measured
  564,944 with the probe, plus 24,880 B for M4's console code (line
  editing, history, commands, the allocation guard, the evaluator). The
  implementation ratchets it down to what it measures, and `xtask budgets`
  reads it from the tether firmware (plan step 9). The design ceiling is
  768 KiB of firmware code: three quarters of the RP2350's firmware
  region, leaving a quarter for M5+ (regex compiler, drivers) without
  touching the flash plan.
* `microraku_qemu_tether_bytes` and `microraku_rp2350_bytes` rise by the
  measured deltas when M4 lands, with dated comments, as every ratchet.
* Cheap reductions, measured but not needed against 1 MiB: AST `Clone`
  (5.3 KB; used by the evaluator path to copy statements, avoidable by
  compiling from a borrowed slice); `core::fmt` Debug for `char` (0.8
  KB); shorter messages (`.rodata` +19 KB); the regex front end behind a
  feature (12.6 KB + 1.3 KB; rejected by (e)).

### (b) RAM: a new split, a board `max_depth`, an allocation guard

**RAM split** of every M33 firmware (the QEMU suite firmware, the QEMU
tether firmware, the Pico 2), so "a program that fits tier 1 fits the
board" stays true:

| Region | Before | After | Why |
| --- | --- | --- | --- |
| GC heap | 384 KiB | **320 KiB** | 260 KB free for programs after the prelude's 60 KB |
| Rust heap (tether, Pico) | 88 KiB | **128 KiB** | idle 47.6 KB + REPL images (`repl_budget` 16 KiB) + a 1 KiB input's compile (≤ 48 KB at the densest measured 43–48 B per byte) + the guard's 8 KiB reserve |
| Rust heap (suite) | 80 KiB | 80 KiB | no runtime, no compiler |
| Stack | 25.6 / 23.5 KiB | **49.6 / 47.5 KiB** (Pico / tether) | the worst parse at `max_depth` 32 (37.4 KB) with ≥ 10 KB to spare |

The suite firmware's stack grows by 64 KiB instead (it only needs the VM's
16 KB). The `[qemu]` instruction counts that depend on the GC heap's size
(`vm-boot` zeroes it, `gc-churn` collects at different points) are
re-baselined in the same change; `[gc] max_pause_us` and the `[hw]`
latencies only get better (a smaller heap to sweep).

Rejected: lending free GC-heap space to the compiler as a second arena of
the global allocator during a compile (keeps 384 KiB; but anything the
compile leaves allocated — the image, a `ParseContext` commit, an error
message — must be moved out before the arena goes back, the arena
fragments the GC heap's free tail, and it does nothing for the stack);
a fixed input-size cap alone (no guarantee: adversarial inputs exceed any
measured ratio); making the parser and compiler fallible throughout
(hundreds of allocation sites).

**`max_depth` 32 on the board** (`board_runtime::Config::max_depth`; the
host keeps 48). Every file under `t/`, the prelude and the parser corpus
need ≤ 19 (ADR 0004); deeper input gets "Nesting too deep", never a
fault. The runtime calls the compiler from a shallow frame (its main
loop, not inside `service` → `line`), with a target of ≤ 4 KB for that
path. Code nested 33–48 deep compiles on the host and the tethered tool
but not on the board: a documented divergence.

**Out of memory while compiling is an error, never a panic.** The board's
global allocator (one wrapper in `board-runtime`, used by both ports
around their `LlffHeap`) gets a compile budget: while a compile runs,
an allocation that takes the heap's use above `size − reserve` (reserve
8 KiB) still succeeds if it fits but sets a sticky flag. `parser::
ParseOptions` and `compiler::CompileOptions` get `abort: Option<fn() ->
bool>` (a plain function pointer: target-neutral), polled by the parser
at every depth check (`enter_n`, i.e. every recursive step) and each
statement, and by the compiler at every `stmt` and `expr`; when it
returns true they stop with an `Aborted` error and everything is dropped
on the normal `Result` path. The reserve covers what is allocated between
two checks: inputs are capped at 2 KiB (below), so the largest single
allocation is ≤ 8 KiB (2–4× the source); the few large buffers (code,
constants, the image) use `try_reserve` as well. The runtime prints

```
===SORRY!=== Error while compiling <repl-7>
Out of memory while compiling: this input needs more RAM than the board has free (N bytes).
Split it, or run it with `microraku --board`.
at <repl-7>:1
```

and the session goes on with the Rust heap back where it was (a test
checks the byte count). Out-of-memory in a native while a line *runs* is
unchanged (ADR 0010: it still panics); not M4.

**Guarantee, tested:** an input of up to 1 KiB of source compiles at any
point of a session within its `repl_budget`; larger inputs compile when
RAM allows and otherwise get the message above. *(Changed: the guarantee
is for code shaped like the corpus, and `repl_budget` gave way to a heap
reserve; see "Review and implementation", R1 and R4.)*

### (c) The compile environment: a view of the VM's globals

The compiler's environment on the board is **the session VM's global
table itself**, read through a trait; nothing is built, stored or
serialised:

| Option | Flash | RAM | Boot / session start | Verdict |
| --- | --- | --- | --- | --- |
| Compile the prelude sources at boot | +44 KB sources | `core.raku` alone peaks at 845 KB (host) | ~100M instructions (est.: ~2k per source byte to parse) | impossible |
| Build an `Env` from `Vm::global_names()` per session | 0 | 12,632 B | 557k instructions (~6–11 ms) | works, but takes 30% of the Rust heap free after boot today |
| Serialise the name table into the prelude blob | ~4.7 KB, a blob format bump | 0 for the base names (the VM still holds its own copy) | 0 | no gain over the next row |
| **The VM's `global_names` through a `compiler::Globals` trait** | a few hundred bytes | **0** | **0** | **chosen** |

`compiler::Globals` has the three queries the compiler makes (`knows`,
`with_prefix`, `redefinable`); `Env` implements it (host, tether front
end and tests unchanged), and the board runtime implements it over the
session (`Vm::global_names` plus a `vm-core` prefix range query, and the
set of names earlier REPL lines defined). The environment therefore is,
by construction, exactly what the VM links: the builtins, the prelude
blob that passed its checks at boot (magic, CRCs, format, build id: ADR
0010, unchanged), earlier lines, and an installed program's globals when
the REPL continues in its VM. No new identity rule and no blob format
change; the tethered tool's `HELLO` checks (build id, prelude CRC) stay
as they are. The prelude exports no operators or terms, so the
`ParseContext` needs no seeding (as on the host).

### (d) The REPL on the plain USB serial console

What a user sees after `picocom /dev/ttyACM0` (or screen, minicom, tio):

```
microraku 0.1.0 on pico2 (bytecode 1.2, tether protocol 1)
no program installed
Type Raku code; :help for commands. Ctrl-C interrupts, Ctrl-D starts a new session.
> use Board
> my $led = Pin.new(25, :out)
Pin(25, :out)
> sub blink($n) {
*     for ^$n { $led.toggle; sleep 0.2 }
* }
&blink
> blink 4
> react { whenever Supply.interval(0.5) { $led.toggle } }
^C
Interrupted
> say "a" ~~ /a/
===SORRY!=== Error while compiling <repl-5>
regexes are not supported yet
at <repl-5>:1
>
```

(the banner after the existing 150 ms delay; framed mode and host tools
that start a frame within it get no banner, as today).

* **Prompts**: `> `, and `* ` while the input is incomplete
  (`parse_repl` → `Incomplete`: unclosed brackets, blocks, strings,
  heredocs, a dangling operator), the host REPL's prompts.
* **Commands** are `:help`, `:info`, `:run` (the installed program, in a
  fresh VM), `:new` (a new session: as Ctrl-D), `:reset` (reboot),
  `:bootsel` (reboot into the USB bootloader). A colon prefix because
  every bare word is a valid Raku statement (`info` is a call of `&info`),
  while `:word` as a whole line is a colonpair nobody types into a REPL to
  see; only these exact words are taken. For compatibility (`tools/run-hw`
  sends `bootsel\r`, and older notes say `help`), a line that is exactly
  one of the bare words `help`, `info`, `run`, `reset`, `bootsel` is that
  command **unless** the session knows `&word` (then it is Raku, as typed).
  Commands also work while a program runs. *(Changed: commands count
  only at the primary `> ` prompt; while a line or program runs, typed
  input waits. R7.)*
* **Line editing** (`port_common::line::LineEditor`, extended): printable
  bytes and UTF-8 are inserted and echoed; Backspace/DEL erase (`\b \b`);
  Ctrl-U erases the line; Ctrl-C discards the line and any continuation
  lines (`^C`, new prompt) or interrupts the running job; Ctrl-D on an
  empty line ends the session (like EOF on the host REPL: `END` phasers
  run, then a fresh VM, `[new session]`); Up/Down recall the last 8 inputs
  (a 1 KiB ring in the Rust heap; a recalled multi-line input comes back
  joined); Tab inserts a space *(changed: history keeps physical lines,
  Tab is stored as a Tab; R9)*; every other escape sequence (`ESC [ ...`
  final byte, `ESC O x`) is consumed so arrow keys never insert `[A`.
  Cursor movement inside a line is later. A physical line holds 256 bytes
  (`LINE_MAX` 160 today), a whole input 2 KiB ("input too long: 2048
  bytes at most on the board; use `microraku --board` for larger
  programs").
* **CR/LF**: `\r`, `\n` and `\r\n` end a line (as today); output `\n` is
  sent as `\r\n`; the echo of a line end is `\r\n`.
* **Type-ahead**: input typed while a line runs is echoed and edited as
  usual; a completed command runs at once, a completed Raku line waits
  (in order, at most 2 KiB) until the job ends, then runs as if typed at
  the prompt. Ctrl-C interrupts the job and discards the waiting lines.
  USB CDC flow control means pasted text is never dropped (the USB task
  NAKs when its ring is full).
* **Values**: a line that wrote nothing to standard output shows its
  value's `.gist` unless it is Nil or empty, as `port-host` does (the
  runtime's `show_value`, already used by the tethered REPL). Today both
  format the value in Rust (`Vm::format`), which cannot call a `gist`
  written in Raku: `Pin.new(25, :out)` (whose `gist` is in `Board.raku`)
  and an object of a class with its own `gist` show *nothing* in the host
  REPL. Both REPLs therefore call `.gist` through the VM instead, as a
  follow-up call of the line's job (the way `exception_message` calls a
  user `message`), and print its result.
* **Lexicals persist**: each line is a `UnitKind::Repl` unit named
  `<repl-N>` (N counts compiled inputs, as on the host); its exported
  definitions are globals of the session VM, which the next line's
  environment sees (c); a redeclaration reuses the slot
  (`redefinable`). The `ParseContext` (user operators, declared terms)
  and the REPL state live in the `Session`, so they end with its VM.
* **`use` persists** for the rest of the session, as in Rakudo's REPL.
  Today `use Board` (or `use Test`) imports into its own line only: the
  next line's `Pin` is "Undeclared name" in the host REPL. The REPL state
  keeps the modules `use`d so far and each later line is compiled as if it
  began with them (`CompileOptions::imports`); host, tethered and
  standalone REPL alike.
* **`BEGIN` and `constant` run at compile time** through an Evaluator
  implemented by the board runtime over the session VM (load the image,
  run it synchronously in budgeted slices, convert the value to a
  `ConstVal` as `port-host` does, MMIO refused with an `X::MMIO` as on
  the host). *Amended by ADR 0016 D7: the value is written straight into
  the line's image (`Vm::write_const`) within a byte budget.* The host REPL switches to its `HostEval` in the same change:
  today it compiles REPL lines without one, so `say "a"; BEGIN say "b"`
  prints `a b` there but `b a` as a program and in Rakudo. The tethered
  REPL (host compiles, board runs) cannot evaluate on the host and keeps
  running them in place (ADR 0010); transcripts that depend on it are
  marked host-and-board only. *Amended by ADR 0016 D8: the tethered REPL
  evaluates constants on the computer too (not against its earlier lines,
  and not a `BEGIN` in statement position).* An evaluation nested so deep that the stack
  left (a `Platform::stack_free` hook: SP − MSPLIM) is below the VM's run
  path plus margin (20 KiB) is a compile error, never a fault.
* **`react`/`whenever`, `sleep`, `start`** run in the REPL job like any
  line (the runtime's job loop, WFI between events); Ctrl-C ends them
  with `Interrupted` (exit 130 on the job), the session and its lexicals
  survive.
* **Errors**: parse errors as `===SORRY!=== LINE:COL: message`, compile
  errors as `===SORRY!=== Error while compiling <repl-N>` / message /
  `at <repl-N>:LINE`, uncaught exceptions with their message and
  backtrace (`in block <unit> at <repl-N> line 1`): the host REPL's
  texts. The board has one stream, so standard error is interleaved in
  order.
* **The installed program** still autoruns at boot (unless safe boot);
  the prompt appears when it ends or is interrupted, and the REPL then
  continues **in its VM**: its top-level variables, subs and classes are
  visible (`$led.toggle` after Ctrl-C), as MicroPython keeps `main.py`'s
  globals. `:run` restarts it in a fresh VM; Ctrl-D / `:new` gives a clean
  session.
* **Framed mode is unchanged**: a `0x00` still starts a frame capture
  (typed text never contains one), the protocol version and every command
  stay; a host tool that takes over discards a half-typed input, and any
  request that replaces the session (`REPL_RESET`, a program, an install)
  ends the plain REPL's session with it.
* The banner's `info` keys gain `repl-compile-us-last`,
  `repl-compile-us-max` and `repl-heap-peak` (measurement, `:info` and
  `microraku --board PORT --info`). *(Changed: `INFO` gets
  `repl-compile-us-max`, `repl-compile-ns`, `repl-heap-peak` and
  `repl-stack-peak`; `:info` adds the session's state. R13.)*

### (e) Regex literals: the same compiler on the board

Regex literals get **no board-only treatment**: the board runs the same
`parser` and `compiler` crates, so a regex literal behaves on the board
exactly as in `microraku` on the host. Today both say "regexes are not
supported yet" (regexes are not implemented anywhere; the parser already
parses them into `RxNode` trees, 12.6 KB of the board's flash). When
regexes are implemented (a later milestone, not M4), their compiler goes
into the `compiler` crate (RxNode → matcher bytecode) and comes to the
board with it; the VM's small backtracking matcher serves host- and
board-compiled images alike. Expected cost +10–20 KB of flash, inside
the 768 KiB ceiling of (a); the matcher is VM code the board needs for
host-compiled regexes anyway.

Rejected: rejecting regex literals on the board with a pointer to the
tethered tool (saves ~14 KB now, but splits the language into a board
dialect and a host dialect for a cost flash can easily carry); deferring
the decision (M4's exit criterion). `PROFILE.md` and `docs/design.md`
record this.

### (f) Tests

**Shared transcripts**: `t/repl/*.txt`, each a transcript as the user
sees it (prompt-prefixed input lines `> `/`* `, then the output, comments
`#` at the top: purpose, and `# tethered: no` for evaluator-dependent
ones). `port-host` gets `--repl-echo` (prints prompts and echoes input
when stdin is not a terminal), so `microraku --repl-echo < input` must
reproduce the file byte for byte; boards' output is normalised (CRLF →
LF, banner dropped) and compared the same way. The first set: values and
`.gist` (also of a class with a Raku `gist`, and of a `Pin`), lexicals
and redefinition across lines, `use` across lines, multi-line `sub`/`class`
input, `BEGIN`/`constant` order, compile and parse errors, uncaught
exceptions with backtrace, `try`/`CATCH`, `react` with `done`, `sleep`,
`Pin`/MMIO on the fake board, Ctrl-C (`^C` lines in the transcript are
sent as 0x03), Ctrl-D (new session: an earlier lexical is gone), the
colon commands, a regex literal, "Nesting too deep", the input-length
error.

* **Tier 0** (`just gate`): `board-runtime` drives its plain console in
  the simulator (loopback transport, `hal-fake`) through every transcript
  and compares with the file and with `port-host`; unit tests for the
  extended line editor (escape sequences, history, Ctrl-U/C/D, Tab, UTF-8,
  overflow), command dispatch and the bare-word rule, type-ahead,
  framed-mode switching in the middle of an input, the `abort` path (a
  hook that trips after N checks: error text, heap back to its baseline,
  next line works), the method-chain `Incomplete` bug, and every nesting
  shape of the stack table failing cleanly at `max_depth` 32 and 48.
* **Tier 1** (`just test-qemu`, `tools/test-qemu-tether`, plain console
  over the UART's TCP socket, no host tool): the transcripts; the 28
  nesting shapes at the board's `max_depth` and one level deeper (no
  fault; a `[qemu]` ratchet `repl-stack-peak` from the board's painted
  stack, reported through `:info`); out of memory: inputs of 1, 2 KiB
  (dense class generator) — the 1 KiB one compiles after a 16 KiB session,
  a too-large one gives the message, the Rust heap returns to its value
  and the next line runs; Ctrl-C during `loop {}` and during a `react`;
  the installed program's VM continuing as the REPL; then the existing
  tether checks in the same boot (framed mode unharmed). With `-icount`,
  `[qemu] repl-compile` = instructions to compile the transcript set
  (deterministic), next to the existing counts.
* **Tier 2** (`just test-hw`, `tools/run-hw`): after the tier-1 programs,
  the transcripts over the real USB CDC console (bash + `stty`, as
  `run-hw` already sends `bootsel`), then `:info`'s
  `repl-compile-us-max` as `[hw] repl_compile_us_max` (first measured
  worst line + 25%, the `[hw]` rule) and the out-of-memory and
  deep-nesting checks once each.

None of these needs seconds: transcripts are a few lines each; the QEMU
section boots once.

## Implementation plan

1. **parser**: "Nesting too deep" is never `Incomplete`; `ParseOptions::
   abort`; `examples/stack.rs` gains the shapes of the stack table and
   ADR 0004's table is re-measured (this ADR's numbers).
2. **compiler**: `Globals` trait (`Env` implements it), `CompileOptions::
   abort` and `imports` (modules a REPL line starts with), `try_reserve`
   for code/constant/image buffers, the evaluator's statement copy
   borrowed instead of cloned.
3. **vm-core**: a prefix query over the global names (BTreeMap range).
4. **port-common**: `LineEditor` escape sequences, history ring, Ctrl-U/D,
   Tab; `LINE_MAX` 256.
5. **board-runtime**: `repl` module (`ReplState` inside `Session`, input
   assembly and the 2 KiB cap, commands and the bare-word rule,
   type-ahead, Ctrl-D, the `Globals` view, `BoardEval`, persistent `use`,
   `show_value` calling `.gist` through the VM, timing and `INFO` keys), the allocation-guard wrapper, compile called
   from the main loop; `Config::max_depth` (32); `Platform::stack_free`;
   new banner and `:help`. Dependencies `parser`, `compiler`: update
   `AGENTS.md`'s crate table.
6. **ports** (qemu suite + tether, rp2350): the RAM split, the guarded
   allocator, `stack_free`; re-baseline `[qemu]` for the GC heap.
7. **port-host**: the REPL uses `HostEval`, persistent `use`, `.gist`
   through the VM; `--repl-echo`. The tethered front end
   (`crates/tether`) gets persistent `use` too.
8. **tests**: `t/repl/*.txt` and the three tiers above.
9. **budgets**: `xtask budgets` reads `vm_compiler_bytes_max` from the
   tether firmware; raise `microraku_qemu_tether_bytes` and
   `microraku_rp2350_bytes` with dated comments; new `[qemu]
   repl-compile`, `repl-stack-peak` and `[hw] repl_compile_us_max`.
10. **docs**: `docs/board.md` (console section), ADR 0010's console
    paragraph points here; this ADR gets its implementation notes.

## Consequences

* The board is usable with nothing but a serial terminal; the tethered
  tool stays the way to run files, install programs and compile inputs
  larger than the board's RAM allows.
* The firmware grows by ~230 KB (to ~565 KB of the 1 MiB region on the
  tether build); the prelude region, slots and littlefs are unchanged.
* Programs get 320 KiB of GC heap instead of 384 KiB (260 KB free after
  the prelude) on the boards and tier 1 alike.
* The board compiles at most 32 levels deep and, per input, what fits in
  its Rust heap (≥ 1 KiB of source guaranteed); both limits are errors,
  never crashes.
* Every REPL (host, standalone) evaluates `BEGIN`/`constant` at compile
  time; the tethered REPL is the documented exception.
* Regex literals behave identically on host and board, now (an error)
  and once implemented.
* Not covered: cursor movement inside a line, tab completion, `EVAL`
  (now possible, still Later in `PROFILE.md`), compiling files stored on
  the board (littlefs), running out of Rust heap in a native while a line
  runs.

## Review and implementation (2026-12-03)

Two reviews (resources; REPL UX and semantics) checked this design before
it was built. This section records what changed and why, what was
rejected, and what the implementation measured. Numbers are from the QEMU
tether board (`tools/test-qemu-tether`, group `repl`) and the host
simulator; nothing ran on a Pico 2 yet.

**Flash, as built:** the QEMU tether firmware is 574,616 B (+246,768 over
its M3 budget; `vm_compiler_bytes_max` ratcheted from 589,824 to it), the
Pico 2 firmware 608,244 B with its 60,528 B prelude (+235,000; about
547 KB of code in the 1 MiB firmware region). The suite firmware (no
compiler) grew 24 B. `[qemu]` counts that depend on the GC heap improved
with 320 KiB (vm-boot −0.5%, gc-churn −5.6%, its longest pause −10%) and
were ratcheted.


### Changed (adopted from the reviews or found while building)

* **R1. Out of memory must not depend on a reserve covering the largest
  allocation.** The review was right: a `Vec<Stmt>` (80 B per statement
  on the M33) doubles to 80 KB for 1,000 statements, far over the 8 KiB
  reserve. Every list whose length follows the input now grows fallibly:
  the parser's statements, arguments, list and chain elements, string
  parts, parameters, `elsif` clauses and regex atoms (`Parser::push`, an
  `ErrorKind::Aborted` error), the compiler's code and line buffers (a
  sticky flag checked at every statement and expression; a jump whose
  word was dropped fails at `patch`), and every buffer of
  `bytecode::ImageBuilder` (a sticky flag, `BuildError::OutOfMemory`;
  `finish` writes the image straight into one exactly reserved buffer
  instead of building it twice). The heap guard
  (`board_runtime::heap::GuardedHeap`) also trips when any allocation
  fails while armed, so a fallible growth that failed because the heap
  is fragmented ends the compile too. Tested: nine 2 KiB flood shapes at
  160 down to 10 KiB of free heap under a guarded system allocator (never
  an abort; nothing left on the heap after a repeated failure), and on
  QEMU's real `LlffHeap` a 1,000-statement block three times near the
  session's limit (heap 72,068 → 72,717 → 72,717 bytes: high-water marks,
  no leak).
* **R2. The 1 KiB guarantee is for code shaped like the corpus.** Dense
  floods reach 70-80 B of heap per source byte (review); on x86 a 2 KiB
  string of interpolated blocks needs over 160 KB. What is tested: a dense
  1 KiB class (8 attributes, 9 methods) compiles 20 lines below the
  session's limit on QEMU; any input may instead get the out-of-memory
  error, never a reset.
* **R3. A stack guard backs `max_depth`.** The abort hook also compares
  the stack pointer with a floor set for each compile (`Platform::
  stack_free` = SP − MSPLIM, minus a 6 KiB margin for what runs between
  two polls): "Nesting too deep for the board's stack" instead of a fault
  for shapes the table did not measure. Tested in the simulator with no
  depth limit (8 MiB thread stack). Compile-time code needs 20 KiB more
  (the VM's run path), else it is a compile error on the board only.
  Measured on QEMU over every transcript, the nesting one included (every
  recursive shape of the parser, closures, `try`, anonymous classes,
  method and operator chains, interpolated blocks, signatures, at their
  deepest at 32 and one level deeper): **35,381 B** of the tether
  firmware's 48,576 B stack (`[qemu] repl-stack-peak`).
* **R4. The session's RAM limit is the heap, not 16 KiB of images.**
  Images grow the VM's tables by about 1.5× their size, which
  `repl_budget` did not count. The standalone REPL now refuses a new
  input when the Rust heap in use leaves less than `Config::
  repl_heap_reserve` (48 KiB) for compiling, with an actionable message
  (`:new` starts a new session, its definitions are lost);
  `repl_budget` still limits the tethered REPL's images and the
  simulator (no guarded heap). Measured: a session holds about **70
  short definitions** (`my @f = 1..20; sub f { ... }`, ~430 B of heap
  each). Reclaiming the images of lines that define nothing is later
  work.
* **R5. One object behind both compiler interfaces.** `compiler::compile`
  holds the environment (`&dyn Globals`) and the evaluator (`&mut dyn
  Evaluator`) for the whole compile, and both are the session VM: the
  board puts the session in a `RefCell` that both borrow briefly (`View`,
  `BoardEval`). Names that only compile-time code defined are hidden from
  the environment, as the host's never learns them; a global in a slot
  after the prelude's is redefinable (the host: names earlier lines
  exported).
* **R6. Compile-time code serves the board.** `BoardEval` runs slices
  through the port's `run_slice` (which feeds the Pico's watchdog),
  serves `POLL`/`INTERRUPT`/`HELLO`/`BYE` and Ctrl-C between them
  (`RtHal::pump_input`; Ctrl-C ends the compile with "Interrupted"), sleeps
  through `Platform::wait` while it waits for timers, and refuses MMIO
  (`HalError::Unsupported`, the host's `X::MMIO`). A compile clears the
  session's "fresh" flag.
* **R7. Typed-ahead input is held, not echoed, until the next prompt.**
  The design echoed lines while the previous one ran, so a paste printed
  prompts without their input. The console now holds plain input from an
  Enter (or a job's start) until the runtime prompts again; bytes typed
  meanwhile wait unechoed (2 KiB; on overflow the whole rest of the paste
  is discarded and counted in a notice: R17)
  and are replayed through the editor after the prompt, so a pasted
  session prints byte for byte like a typed one (every transcript is
  checked both ways). Ctrl-C and a frame's `0x00` still act at once.
  Commands count only at the primary prompt (`$dev.configure(⏎:reset⏎)`
  is Raku); a disconnect or a host tool's first frame drops a half-typed
  input; `tools/run-hw` sends Ctrl-C before `bootsel`. While the
  installed program runs, the first typed byte prints a hint (Ctrl-C
  stops it; what you type runs after it).
* **R8. Plain output is not dropped while a terminal reads it.** Output
  over 8 KiB used to be cut silently; now the writer waits for the
  terminal (`out_full` in plain mode) and drops only after 2 s without
  progress or without a connection.
* **R9. Line editor.** Backspace erases a whole UTF-8 character (a lone
  continuation byte used to make the line invalid and vanish); a line
  over 256 bytes rings the bell and is refused whole ("line too long")
  instead of running its prefix; history keeps physical lines; Tab is
  stored; `ESC` + another byte drops the `ESC`; Ctrl-D only on an empty
  line at `> `.
* **R10. Semantics.** `exit` in a standalone line runs the `END` phasers
  and starts a new session (`[exit 3: new session]`); Ctrl-D does the
  same with `[new session]`. When the installed program ends or is
  interrupted, the REPL continues in its VM with the modules it imported
  (seeded from the program image's `Module::name` imports, so `Pin.new`
  works after `use Board` in the program). "Nesting too deep" names the
  board's limit and the tethered alternative.
* **R11. Regex and EVAL messages.** The regex error points to `.contains`,
  `.index`, `.starts-with`, `.split(Str)` and `.subst(Str, Str)`; the
  PROFILE row separates the regex compiler's estimate from grammars (not
  estimated); EVAL's error no longer says "out of profile on the board".
* **R12. Transcripts.** `t/repl/*.txt` carry a `# targets:` header (`host`,
  `board`, `tethered`); control keys and colon commands are board-only
  (a pipe cannot send Ctrl-C, EOF ends the host REPL, `:help` is a
  colonpair on the host). `--repl-echo` starts prompts and error reports
  on a fresh line, as the board's `end_line` does; the tethered REPL got
  the same flag.
* **R13. `INFO` must fit one reply.** The reply holds 512 bytes; the
  design's keys did not fit behind the existing ones and were cut off.
  `INFO` carries `repl-compile-us-max`, `repl-compile-ns`,
  `repl-heap-peak`, `repl-stack-peak`; `:info` adds the session's state.
  A test checks that every key arrives with an installed program.
* **R14. Recursion depth.** The resources review found no corpus
  difference at 320 KiB; tier 1 found one: `t/spec/recursion.raku`'s
  10,000-deep recursion needs about 368 KiB of GC heap. With 320 KiB
  about 8,700 levels of that sub fit; the test now recurses 8,000 deep.
  This is the cost of the split, accepted with it.
* **R15. Compile time.** The estimate of 0.6-6 ms per line assumed the GC
  loop's 1.5 cycles per instruction; branchy parser code from XIP flash
  was unknown until measured on a Pico 2 (see "Verified on a Pico 2":
  2-6.5 ms for typical lines, about 5 cycles per instruction). On QEMU the
  transcripts' inputs (typed, those without control keys) cost 18.74M
  instructions (`[qemu] repl-compile`, reproducible to a few hundred).
  The 118.6M-166.6M first recorded here were host nanoseconds: the
  `-icount shift=0` of the `repl` group never reached QEMU (R18).
* **R16. BEGIN's statements are borrowed.** The evaluator compiles the
  `BEGIN` body from a slice of the unit (`Compiler::compile_stmts`)
  instead of cloning it; `constant` still clones its one expression.

### Rejected

* **A cheaper RAM split** (GC 352 KiB, Rust heap 112 KiB): with ~56 KB of
  the Rust heap in use after boot and 48 KiB kept for compiling, a session
  would hold about 20 lines. The REPL's usefulness wins over 32 KiB of GC
  heap (R14 is the cost).
* **One `max_depth` everywhere** (host 32): the host's 48 is what every
  existing program was tested against; the divergence is reported in the
  error message instead. Chain links still count one level each.
* **Re-weighting `guarded_n`** so a level costs the same stack everywhere:
  the stack guard (R3) makes unmeasured shapes safe; the weights stay.
* **Commands while a program runs** (the design): only Ctrl-C acts at once
  (R7).
* **`:help` and `:new` in the host REPL**: `:help` is a valid Raku
  colonpair there; transcripts with commands are board-only.
* **Unifying the parse-error format** (`===SORRY!=== LINE:COL: message`
  vs. compile errors with `<repl-N>`): it is the host REPL's format and
  the transcripts must match it.
* **Sending source to the board from the tethered REPL** (it would remove
  the BEGIN exception and the 32/48 split): a protocol change, and inputs
  larger than the board's RAM are exactly what the tethered tool is for.
  Later, if wanted.
* **Dropping bytes that echo the board's own output** (a terminal in
  cooked mode): the banner delay already covers the usual case; not done.
* **Announcing on BYE that a tethered `REPL_RESET` replaced the plain
  session**: not done.

### Known gaps

* `crates/parser/examples/stack.rs` was not extended; the nesting shapes
  are measured on the M33 itself (`t/repl/nesting.txt`, R3).
* The runtime's own call path into the compiler (the design's 4 KB
  target) is not measured separately; the stack peak above includes it.
* A session's images are never freed before the session ends (R4).
* Known divergences from Rakudo's REPL: a redeclared top-level variable
  reuses its slot, so a sub that captured it sees the new value (checked
  against Rakudo 2026.09, which prints the old value: each line is a new
  scope there; known-divergences.txt); Rakudo echoes `Nil`, MicroRaku
  shows nothing.

## Verified on a Pico 2 (2026-12-03)

The M4 firmware ran on a Pico 2 (RP2350 A4) through its plain USB CDC
console, without the tethered protocol; `tools/run-hw` now does this on
every `just test-hw` (checks 2-4, about 7 s; docs/testing.md).

**What runs there.** Every board transcript of `t/repl` typed and pasted
(27 runs, the same bytes as on the host and in the simulator), with
three added: `keys.txt` (it was an empty file: Ctrl-C at both prompts,
of a busy loop and of a react; Ctrl-D with an `END` phaser),
`mmio.txt` (the LED through SIO's registers and through its `Pin`, on
the host, the simulator, the tethered REPL and the chip) and
`run-blink.txt`/`run-none.txt` (`:run`, which depends on the installed
program: a transcript header `# installed:` selects the board). Then,
driven from bash: Ctrl-C of `sleep 30` (real time: the simulator's clock
is virtual), a 300-byte line refused, a 2 KiB flood twice (out of memory
while compiling, the session goes on, the Rust heap 48,767 then 49,009
bytes, peak 80,549 of 131,072); then `microraku --board -e` and
`--install` after the REPL, and the 80 tethered programs after that (two
skipped: they need an event script).

**Found and fixed on the board.**

* The banner came in the middle of a scripted session: it waits 150 ms
  after the port opens (`BANNER_DELAY_US`), and a script had typed two
  commands by then. Plain input before the banner is due now cancels it
  (nothing was sent yet, so it is not the host's tty echoing it).
* A REPL line that died or was interrupted, and the installed program's
  end, left every pin unconfigured on the Pico 2 (`quiesce` reset the
  pin bank), so the session's `$led` failed ("pin is not configured")
  where the simulator and QEMU kept it. `quiesce` now only stops
  listening; the configuration is forgotten when a program starts in a
  fresh VM (`Platform::program_start`), as on the host.
* `Session::close` leaked the REPL's state (`mem::forget` of the whole
  session): about 33 bytes of Rust heap per session with a class, seen
  with `:new` cycles and `:info`. `close` now drops the session normally
  (the VM first, then its images); `crates/tether/tests/board_oom.rs`
  checks 20 cycles.
* `keys.txt` was empty (it passed trivially); `commands.txt`'s `:run`
  assumed no installed program.
* The transcript driver's drain after Ctrl-C waited 0.1 s per transcript
  on a USB tty (its reads wait that long for data); removed, the 29 runs
  take 5 s instead of 8.

**Measured** (four runs, `budgets.toml [hw]`): a typed line from Enter to
the next prompt over USB, median 5.7-5.8 ms, slowest 57.6 ms (a `sleep
0.05`); the slowest compile of the transcripts 14.1-14.3 ms; a compile's
own Rust heap at most 12,501 bytes; the Rust heap's peak 69,712 of
131,072; the deepest compile's stack 34,565 of the Pico's 50,736 bytes.
Single compiles: `1 + 2` 2.1 ms, `my $x = 41` 3.0, a one-line sub 4.9, a
40-byte line of two statements 6.4, a 70-byte class 11.5, a dense
645-byte class 57 ms. Against QEMU's instruction counts that is about 5
cycles per instruction (the GC loop's 1.5 came from code that fits the
XIP cache; the compiler's ~160 KB does not), so the design's 0.6-6 ms
holds for typical lines, and dense classes are slower than its 12-37 ms
(still well under a typed line's pace). A session filled after 55 lines
of `my @fN = 1..20; sub fN { @fN.sum }` (QEMU: 70); a 2 KiB flood of
statements runs out of memory after about 730 bytes near that limit.
Flash: the Pico 2 firmware is 608,356 bytes with its prelude.

**What the RAM split cost on the board.** With 320 KiB of GC heap,
`t/hw/latency-gc.raku` collects 8 times instead of 5 (pauses 20.6 ms
instead of 23.2: less to sweep; `[gc] max_pause_us` measured 20,650, was
22,732), so the CPU sleeps 10.1-11.5% of that run instead of 12.7-12.9%
(the M3 firmware, HEAD 2589d39, the same day) and PWM edges under that
load wait longer (median 2.0-2.4 ms instead of 1.6). An A/B build of the M4
firmware with the old 384 KiB heap collected 5 times but slept only
9.4-9.5%: the rest is the larger firmware's flash layout (as in M3, a
~100-byte change moves these figures by 5-10%), not profiled further.
`[hw] edge_gc_idle_pct_min` and `edge_pwm_gc_latency_median_us` were
re-baselined with that record. The worst PWM edge under that load
(`edge_pwm_gc_latency_max_us`) went from 24.3-26.3 ms (M3) to 30.1-31.5
ms in ten M4 runs, at its old budget of 30.9 ms (`just test-hw` failed
on it 3 times in 10); re-based to 39.4 ms in the second review (worst +
25%), not attributed further than the two causes above.

## Second review (2026-12-03)

Three reviewers drove the implementation on the host simulator, the QEMU
board and the Pico 2. Every finding was reproduced first; what changed:

* **R17. A paste never runs past a gap.** An overflowing type-ahead used
  to drop single bytes and replay what was left, joining the start of one
  line to the end of another (`say te"` from a 5.5 KB paste on the Pico);
  a line over 256 bytes or an input over 2 KiB cleared the input but
  replayed the paste's remaining lines, so the body of a half-pasted sub
  ran at top level. Now all three discard the rest of the paste: the
  type-ahead at once, and every byte that arrives until the link has been
  seen empty for 100 ms (two empty polls that far apart: a long compile
  leaves the paste's rest waiting in the transport, so a gap in what the
  board reads proves nothing); Ctrl-C or a host tool's `0x00` ends it.
  The prompt waits until then (a `> ` always means input is read again),
  the unfinished input is dropped, and a notice counts the bytes. A
  paste over the type-ahead therefore runs only the lines read before it
  filled (on the Pico, a 5.5 KB paste of `say` lines ran its first line).
  Typed lines refused for a limit are left out of the `[hw]` line timings
  (their prompt waits on purpose).
* **R18. `[qemu] repl-compile` counts instructions.** `qemu_boot` never
  passed `tether_qemu_extra` to QEMU; it does now. The budget is 18.76M
  (was 145M); docs/testing.md and budgets.toml say what the old figure was.
* **R19. A terminal's unfinished line dies with it.** A line half-typed
  before the tty closed reached the next terminal's first input,
  unechoed (`say "stalesay 4`, 5 times in 11 on the Pico). The console
  still reads what a closing terminal sent (whole lines run: `printf
  'bootsel\r' > PORT` is how tools/run-hw reboots the board, and the first
  attempt to clear the USB ring on DTR drop broke exactly that), then
  drops the unfinished line and the type-ahead and reports the
  disconnect; a new connection starts clean again. tools/run-hw keeps the
  port open until the board has left for BOOTSEL.
* **R20. A host tool takes over from compile-time code.** While `BEGIN`
  or `constant` code ran, the replies to HELLO and POLL sat unsent and
  every other request was BUSY until the tool gave up. The evaluator's
  loop flushes the console, and a request other than POLL, HELLO, BYE or
  INTERRUPT interrupts the compile-time code (as it stops a running
  line); the host's retry finds the board free.
* **R21. Compile-time values cannot reset the board.** (*Superseded by
  ADR 0016 D7*: `to_const` is gone; `Vm::write_const` measures a value
  against a budget before it writes it into the line's image.) `to_const` copied
  them into the Rust heap with infallible allocations
  (`constant S = "a" x 200000` panicked). Copies are now reserved
  fallibly and charged to a budget of a tenth of the free heap (a
  5,000-byte constant took 6.6 copies' worth at its compile's peak on the
  Pico; with a quarter, a 10,000-byte one still found an infallible copy
  in the compiler without room). Larger values are an error that says to
  use `my`. Checked by size sweeps on QEMU and the Pico.
* **R22. Large output streams.** Program output is queued in 512-byte
  pieces (a 100 KB `say` was copied whole into the Rust heap); `note`
  writes strings to standard error piece by piece, and the VM's
  standard-error buffer is bounded on boards (4 KiB between slices, then
  a notice) and grows fallibly. Inherited from M2 (`microraku --board`
  reset the board the same way), but one REPL line reached it.
  Still a reset (checked on QEMU): `die` with a message larger than the
  free Rust heap (`die "a" x 100000`: the exception's message is copied
  there; ADR 0010: natives build big data on the GC heap, and not every
  path does yet). `say (^20000).list` streams and works.
* **R23. Smaller fixes.** Names a `BEGIN` defined first are visible once a
  later line defines them (`BEGIN { our sub hh {1} }` / `sub hh {2}` /
  `hh()` said "Undeclared routine" on the board); a bare-word command is
  Raku when the session has a constant, type or term of that name, not
  only a sub (`class reset {}` / `reset` rebooted the board); an error in
  a `constant`'s evaluation is reported at its line, not line 0 (also in
  programs); `repl-compile-ns` is 64-bit decimal text (a u32 of
  nanoseconds saturated after 4.3 s on a board); a takeover in the middle
  of a typed line ends that line before the next prompt; `keys.txt`
  holds the control-key cases (it was empty again) and
  `crates/port-host/tests/repl.rs` refuses an empty transcript;
  tools/run-hw runs `run-none.txt` (blink uninstalled for the moment),
  pastes a sub with an over-long line, and checks the third of three
  floods against the second (+16 bytes, not +256 against the first).

**Rejected after checking:** giving a redeclared REPL `my` a fresh slot
(the board matches the host; it is an intended divergence, now verified
against Rakudo and recorded). **Known gaps:** `die` with a message larger
than the free Rust heap still resets a board (R22); the cause of the worse worst-case PWM latency is not
profiled.

**Verified on the Pico 2** (`just test-hw`, 85/85, twice after the
fixes): the transcripts typed and pasted (26 runs, `run-none.txt` in
check 4), the reviewers' reconnect scripts (11 cycles, no stale input),
their 5.5 KB paste (one line ran, 5,466 bytes discarded, the next typed
line ran), `microraku --board -e` while `BEGIN { loop { } }` ran (exit 0,
the console usable after), constants of 1,000-19,000 bytes (compiled or
refused, no reset), a 100 KB `note` (cut) and `say`.

