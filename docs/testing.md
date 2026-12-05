# Testing

How MicroRaku is tested, what each tool does, and the file formats the tools
read. The tiers and the reasons behind them are in `docs/design.md`
("Development and test environment"); the entry commands are in `AGENTS.md`.

All tooling is in `crates/xtask` (std only, no dependencies, unit-tested)
plus thin shell wrappers in `tools/`. Run it through the flake environment
(`direnv exec . <cmd>` or `nix develop --command <cmd>`); scripts find tools
on `PATH` and never use `/nix/store` paths.

## Output conventions

Every tool prints short, machine-readable output:

| Line | Meaning |
| --- | --- |
| `FAIL <suite>:<id>  <summary>` | a blocking failure; indented excerpt lines follow |
| `FLAKY <suite>:<id>  ...` | failure listed in `flaky-tests.txt`; does not fail |
| `KNOWN difftest:<id>  ...` | divergence listed in `known-divergences.txt`; does not fail |
| `note <suite>:<id>  ...` | information, never a failure |
| `SKIP <suite>: <reason>` | the suite cannot run yet (exit 0) |
| `# ...` | summary lines |

Excerpt lines: `#N description (line L)` names a failing test, `- ...` is the
expected value, `+ ...` what we got, `! ...` non-TAP output (usually the
uncaught exception).

Test ids: `spec:t/spec/a.raku#adds two numbers` (a test of a spec file, by
description) or `spec:t/spec/a.raku#3` (the same test by number),
`spec:t/spec/a.raku` (the file, for file-level problems such as a crash or
plan mismatch), `roast:S02-types/array.t`, `difftest:t/diff/hashes.raku`,
`unit:<crate>:<test path>` (or `unit:<test path>` when cargo did not name the
crate; `unit:<crate>:<lib|doc|test name>` for a crashed test binary),
`budgets:<metric>`.

Exit status: 0 success (or SKIP), 1 failures, 2 usage or setup errors.

## Tier 0 on the host

`just test-host` runs `unit`, `spec`, `roast`, `difftest`, `image-lists`
and `wasm-spec` (the browser playground's spec files and board
transcripts, below). `just gate` is
`just check` + `just test-host`. `just check` also type-checks the core
crates for every embedded target (`thumbv6m-none-eabi` included), the
shared board code for `thumbv6m-none-eabi` (`board-runtime` with and
without `standalone-repl`, the tethered profile of ADR 0014), and the rp2
firmware (`ports/rp2`) for the Pico 2 (`thumbv8m.main-none-eabihf`) and
the Pico (`thumbv6m-none-eabi`), each in both size profiles (built
without a prelude), and `just unit` also runs the port workspaces' host
tests: `cargo test` in `ports/common` (including both rp2 flash plans,
`layout::PICO` and `layout::RP2350`), once more for `board-runtime`
without `standalone-repl` (`tests/console.rs`, the tethered-only
console) and `cargo test -p rp2-logic --target
<host>` in `ports/rp2`, which checks both chips' tables (MMIO allow-lists,
watchdog reset selection and load with RP2040-E1, the pin function) and
the three board definitions (`pico`, `pico2`, `nano-rp2040`: their `const` checks, the
Rust-heap contract, the board selection `build.rs` makes from the Cargo
features, the Pico's split-stack addresses and GC heap arithmetic) in one
run, plus what the RP2040 firmware decides without the chip: its MPU
guard registers (`mpu`), which double operations its boot ROM may do and
the ROM version check (`romfloat`), and how a stack paint turns a
watchdog reset into a likely stack overflow (`stackpaint`, `safeboot`).
What the ports share is tested in `ports/common` (ADR 0018 D3): the
run-time half of a board definition (`port_common::board`: named pins
with `TEST0`/`TEST1`, the Rust-heap contract), the safe-boot policy over
a port-neutral reset kind (`port_common::safeboot`), and the console
drop policy for transports that cannot sense the host
(`board_runtime::txdrain`, on `hal-fake`'s virtual clock).
`just check` also checks the browser playground's port (`ports/wasm`) for
`wasm32-unknown-unknown`, and `just unit` runs its host tests (`cargo test`
in `ports/wasm` with the host's prelude blob in `MICRORAKU_PRELUDE_BLOB`;
the JS imports are stubs there: a per-thread clock and output capture).

The ESP port (ADR 0018, `ports/esp`; no ESP chip has run anything yet):
`just unit` runs `cargo test -p esp-logic --target <host>` in `ports/esp`,
which checks the three chips' tables (RAM and the reclaimed region, the
mask-ROM windows that hold the measured ROM float routines, the MMU
windows, GPIOs, USB and strapping pins, the `SocResetReason` codes mapped
onto the safe-boot policy's `ResetKind`), the eight board definitions (six
boards, `esp32c3-qemu` and `esp32s3-qemu`: their `const` checks, ADR 0018 D3's values, the
Rust-heap contract, the boot-time RAM carve with D7's splits, the board
selection `build.rs` makes), the program partition's MMU map (entries
16-34, the app below entry 16; on the S3's 8 MiB plan entries 32-50 and
PSRAM after them), the partition table
generated from the flash plan (CSV and binary with its MD5 entry, round
trips, ESP-IDF's own test bytes; the checked-in `ports/esp/partitions.csv`
and the S3's `partitions-8mb.csv` are the generated ones, and `espflash
partition-table --to-binary` turned the first
into the same bytes, measured once in step 3), and the esp-config keys
`ports/esp/.cargo/config.toml` must set (D9: esp-rtos's and esp-hal's
stack watchpoints off, forced) with no rustflags there; since step 5 also
the HAL pin semantics on every board (`esp_logic::pins`: the refused pins,
the WS2812 and active-low `LED`, edges from a one-bit latch), the MMIO
allow-lists of the three chips (`esp_logic::mmio`, with `FUNCy_IN_SEL_CFG`
by input signal; the S3's second bank of pin bits), the stack backstop's
trigger values and NAPOT ranges, the S3's DBREAK0 word and region bounds
(`esp_logic::guard`), the crash record's check word (`esp_logic::crash`)
and the boot-time partition-table check. `just check` builds (links) the
ESP firmware with its prelude (`tools/build-esp -q`) for the C6
(`riscv32imac`), the C3 (`riscv32imc`, both size profiles) and
`esp32c3-qemu` with the stable compiler, each followed by
`tools/check-esp-elf -q` (ADR 0018 D8, D12): no float or 64-bit helper
(`__*df*`, `__*sf*`, `__*di3`) may be absolute or in the chip's mask-ROM
window, and `__adddf3` must be defined (the port's `rom-functions.x`
shadows esp-rom-sys's only because cargo passes the port's `-L` first);
every call from `.rwtext` into flash must be in
`ports/qemu/ram-func-allow.txt` or `ports/esp/ram-func-allow-rv32.txt`,
and the interpreter loop's (`vm::run_slice`) alone in ports/qemu's list
plus `ports/qemu-esp/ram-func-allow.txt`; no RAM function may dispatch
through a jump table in flash; a C3 firmware has no atomic instruction.
Then the app image (`espflash save-image`) must fit the 960 KiB app
partition (D6), and the C6's `test-commands` build is checked.
Then `tools/check-xtensa`: with Espressif's esp toolchain
1.97.0.0 (`nix develop .#esp`, or espup's `esp` toolchain at that
version) it checks the 8 core crates, `port-common` and `board-runtime`
(both profiles) for `xtensa-esp32s3-none-elf` with `-Zbuild-std` in the
`ports/esp` workspace (as dependencies of its member `esp-core-check`),
checks the DevKitC's `test-commands` build (with the SP-monitor probe),
and builds every S3 firmware through `tools/build-esp -q` (ADR 0018 step
6: `esp32s3-devkitc` in all three profiles, full, tethered and `psram`,
the v1.0, the XIAO, the PaperS3, the Nano ESP32 and `esp32s3-qemu`),
each followed by `tools/check-esp-elf -q` as on RISC-V: the float
helpers; the RAM code's flash calls against `ports/qemu/ram-func-allow.txt` and
`ports/esp/ram-func-allow-xtensa.txt` (the loop's against ports/qemu's
and `ram-func-allow-xtensa-loop.txt`); no jump table in flash. No Xtensa
disassembler is in the flake or the esp toolchain, so the Xtensa checks
decode `.rwtext` themselves (`xtensa_ram_scan` and `xtensa_ram_decode` in
`tools/lib/runner.bash`, self-tested on synthetic code by
`tools/test-xtensa-scan`): every function linearly from its symbol
(16-bit density instructions by their op0), xtensa-lx-rt's size-0
assembly (`Reset`, the exception and interrupt entries) up to the next
symbol, a decode error failing the check; every `l32r` literal that
holds a flash function's address (from IRAM a call into flash can only
go through one; `Reset`'s four boot calls are allowed); and every `jx`
through a register that holds, or was loaded through, a flash data
address (a jump table), tracked over the function's branches and loops.
A boot-time table is allowed by a `jump-table:` line of
`ram-func-allow-xtensa.txt` (esp-hal's `esp32_init`, which runs before
`.data` is copied). The esp toolchain mangles in v0, so the allow-list checks
compare inherent methods in one form (`<Type>::method` and legacy
`module::<impl Type>::method` alike), and closures and integer const
generics are demangled as c++filt prints them. The S3's app image must
fit its 1,984 KiB app partition (the S3 boards' 8 MiB plan, D6).
Without that toolchain, or with another version, it prints `skipped: xtensa-esp32s3
(no esp toolchain 1.97.0.0 (8ea53bcd7): nix develop .#esp, or espup install
--toolchain-version 1.97.0.0)` and passes, unless
`MICRORAKU_REQUIRE_ESP=1`. The default shell never fetches that toolchain
(180 MB from GitHub), so the gate does not depend on it.

`just firmware-esp BOARD [full|tethered|psram]` (`tools/build-esp`, ADR
0018 steps 5 and 6) does the same for one ESP board: the ELF as
`microraku-<board>[-tethered|-psram].elf` with its prelude, `tools/check-esp-elf`
(the float helpers, RAM placement, jump tables, atomics), and the app image from `espflash
save-image` as `.bin`, which must fit the app partition (960 KiB; the
S3's 1,984 KiB); an S3 board needs the esp shell (`tools/esp-cargo`
refuses any other compiler). `xtask budgets` builds the C6's, the
C3-RUST's (both profiles) and `esp32c3-qemu`'s itself, and under
`MICRORAKU_REQUIRE_ESP=1` the S3's (every board's, the DevKitC's tethered
and `psram` ones; ADR 0018 D13), which it otherwise reports as skipped.
ESP firmware runs in tier 1 on Espressif's QEMU since step 7 (the
`esp32c3` and `esp32s3` firmware lanes of `just test-qemu` in the esp
shell, "Tier 1: the ESP firmware lanes" below), and on the boards in
step 10 (`tools/run-hw` is ready for them since step 8: espflash, boards
by MAC; docs/board.md). Where each of ADR 0018 D14's M9a criteria stands
is in docs/milestones.md.

`just firmware BOARD [full|tethered]` (`tools/build-rp2`) builds one rp2
firmware without a board: the ELF as `microraku-<board>[-tethered].elf`
(what `xtask budgets` measures as `flash.microraku_<board>_bytes`; its
flash group builds the Pico 2's and both of the Pico's itself, so it
never measures a stale ELF), its
UF2, the size report and the RAM-placed loop's flash calls checked
against `ports/rp2/ram-func-allow.txt`, as `tools/run-hw` does. Nothing
runs RP2040 firmware in a tier yet: the Pico 1 is tier 2 (ADR 0014 D8,
M6 step 7), and rp2040js stays later work as a tier-1 smoke test (it has
no flash writes, and its USB model needed fixes to run embassy-usb;
ADR 0014 "M6 status notes").

**Which firmware is built (ADR 0024 D3).** `xtask board --builds gate`
lists the firmware builds of `just check` and `tools/check-xtensa`, and
`xtask board --builds budgets` the ones `xtask budgets` measures, one
`BOARD PROFILE[+FEATURE...] [check]` line each: every board's default
profile, plus the extras of a chip's reference board (`EXTRA_BUILDS` in
`crates/xtask/src/board.rs`: the tethered and `psram` builds, the
`test-commands` checks). A `check` line is only type-checked: the build
tool runs `cargo check` without a prelude in the port's target
directory. Every rp2 line of the gate is one, as is every
`test-commands` build. `just check` builds the host `microraku` once,
then pipes `--builds gate --port rp2` into `tools/build-rp2` and
`--port esp --toolchain stable` into `tools/build-esp -q`;
`tools/check-xtensa` pipes `--toolchain esp` into `tools/build-esp -q`.
The ESP lines run through `xargs -P`, `MICRORAKU_FW_JOBS` builds at a
time (default 2), and `xtask budgets` builds its list on as many
threads. A build's `Bail out!` line names it (`build-esp BOARD PROFILE`,
`check-esp-elf ELF`), so interleaved output still says which build
failed.

**Where firmware is built (ADR 0024 D4).** `tools/build-rp2` and
`tools/build-esp` are the only firmware builds: `just firmware`,
`just firmware-esp`, `just check`'s firmware lines, `xtask budgets` and
`tools/run-hw` (its firmware and its overflow test's, `--test-commands`
on both) all call them. Each board builds in a cargo target directory of
its own, `<port target>/board/<board>/` (`<port target>` is
`ports/<port>/target`, or `$CARGO_TARGET_DIR`), so builds of different
boards never wait for each other's cargo lock and can run at the same
time. The build, the copy of cargo's one binary name (`microraku-rp2`,
`microraku-esp`) to the board's (`microraku-<board>[-profile].elf`), the
UF2, the post-link checks and the app image all run under that
directory's `flock` (`.microraku-build.lock`), so two builds of one
board run one after the other and never copy each other's ELF.
`MICRORAKU_TARGET_SPLIT` picks the directories: `board` (the default),
`chip` (`<port target>/chip/<chip>/`: less disk and one cold build of
esp-hal per chip, the boards of a chip then build one at a time) or
`port` (`<port target>`, with the S3's in its `xtensa`, as before ADR
0024). `MICRORAKU_TARGET_SPLIT=port` restores the old paths for tools that
expect them; `tools/run-hw`'s dry run prints the directory and lock of
each pool (`tools/test-run-hw` check 14). `xtask budgets` measures the
newest copy of each board under every one of these directories. The
`check` lines stay in the port's target directory (they write no ELF),
the S3's in `ports/esp/target/xtensa` with `tools/check-xtensa`'s
`esp-core-check`. A firmware `build.rs` looks for the host
`microraku` under `CARGO_TARGET_DIR` first: the tools always pass
`MICRORAKU_BIN`, so a hand-run `CARGO_TARGET_DIR=… cargo build` in a
port should too.

Measured when the default was chosen (16 cores, the default shell, every
other build warm, `just check`'s five RISC-V ESP builds one after
another; each new directory builds esp-hal and the core crates again, no
compiler cache): with `board`, `just check` took 124 s cold and 21.3 s
warm, its four directories 3.3 GB (about 0.8 GB per board); with `chip`
113 s and 21.5 s, two directories, 1.7 GB; with `port` 21.3 s warm. The
warm gate is the same in all three, so `board` is the default. In the
esp shell (`MICRORAKU_REQUIRE_ESP=1`) the six S3 boards' directories add
about 0.8 GB each; `just check` took 365 s with all of them cold, 33 s warm.
Four boards built at once from cold (`tools/build-esp esp32c6-devkitc`,
`esp32c6-nesso`, `tools/build-rp2 pico`, `nano-rp2040`, each with its
own esp-hal or Embassy build) took 69 s.

**Speed.** The gate takes about 10 s on a warm build (16 cores); keep it
there. With `cargo-nextest` on `PATH` (the flake has it), `just unit` runs
the root workspace's tests through `tools/nextest-libtest`: every test of
every binary at once, about 4 s instead of 12 s with `cargo test`, which
runs the binaries one after another. Doctests run separately with `cargo
test --doc` (nextest does not run them). `tools/nextest-libtest` prints
nextest's results as `cargo test` does, so `tools/summarize-cargo-test` and
`flaky-tests.txt` work unchanged; a test that dies without a panic message
reports as a crash. Without nextest, `just unit` falls back to `cargo test`.

Tests run concurrently, so a test must not rely on timing that only holds
on an idle machine. Two such races in the tether end-to-end tests showed
up under nextest: reading until a marker that arrives in two pieces, and
reading plain text that the client had already pulled in behind a reply.

Exhaustive tests whose cost is quadratic in the input go behind
`#[ignore]`, with a sampled version in the gate: the parser's
`mangled_corpus_never_panics` mutates 400 evenly spaced positions per
corpus file (1 s, on every core), and `mangled_corpus_never_panics_exhaustive`
mutates every position (20 s; run it after parser changes with `cargo test
-p parser --test corpus -- --ignored`). It used to take 196 s of the gate.

### Unit tests: `tools/summarize-cargo-test`

Filters `cargo test` output to failing test names, the first lines of their
panic messages, compile errors, and `# unit: P passed, F failed, I ignored`.

```
cargo test --workspace 2>&1 | tools/summarize-cargo-test    # filter mode
tools/summarize-cargo-test cargo test --workspace            # command mode
```

Failures listed in `flaky-tests.txt` print as `FLAKY` and do not count. The
exit status is 0 when nothing but flaky tests failed. In filter mode under
`set -o pipefail` the pipeline still fails when cargo does, so command mode is
the one to use in recipes (the gate's stop hook relies on it: see below). The
crate of a failing test comes from cargo's `Running ... (deps/<crate>-<hash>)`
lines (printed without `--quiet`) or its `to rerun pass -p <crate>` hint.

A test binary that fails without a failing test of its own, typically killed
by a signal (a SIGSEGV in unsafe GC code, an abort), prints
`FAIL unit:<crate>:<target>  test binary crashed (signal: 11, SIGSEGV: ...)`,
where `<target>` is `lib`, `doc` or the test/bin name from cargo's rerun hint.
A crash is never treated as flaky.

### Spec tests: `tools/run-host` / `xtask spec`

```
tools/run-host [--json] [--timeout SECS] [-j N] [--bin PATH] [PATHS...]
cargo run -p xtask -- spec ...                 # same thing
just spec [files]                              # builds port-host first
just spec-stress [files]                       # MICRORAKU_GC_STRESS=1
just spec-incremental [files]                  # the same on ADR 0015 D8's prototype
just image-lists                               # MICRORAKU_IMAGE_LISTS=1: spec and difftests
```

- Runs every `.raku` (also `.rakutest`, `.t`) file under `PATHS` (default
  `t/spec`), in parallel, as `microraku [args] FILE` from the repo root, with
  stdout and stderr merged, and parses the TAP. Paths may be given relative to
  any directory; they are made absolute before the run.
- Binary: `--bin`, else `$MICRORAKU_BIN`, else `test-fast/microraku` then
  `debug/microraku` under `$CARGO_TARGET_DIR` (when set) and under `target/`.
- Per-file timeout: `--timeout`, else `$MICRORAKU_TEST_TIMEOUT`, else 30 s.
- Per-file arguments: `# microraku-args: ...` lines in the first 20 lines of a
  test, plus `--events <name>.events` when that hal-fake event script exists
  next to the test.
- The TAP parser understands the plan (before or after the tests,
  `1..0 # Skipped: reason`), `ok`/`not ok`, `# TODO` / `# SKIP` (Raku escapes
  `#` in descriptions as `\#`), diagnostics, subtests (4-space indentation;
  the parent's summary line is what counts, failing inner tests are named as
  `outer > inner`), and `Bail out!`. Any other output, indented or not, is
  kept as non-TAP output for the `!` excerpt lines.
- A file fails when a test fails, the plan does not match, it bails out, it
  times out, or it exits non-zero with no failing test.
- Modules (ADR 0013): `t/spec/modules/*.raku` use modules from
  `t/spec/modules/lib/` (the project `lib/` of their directory: the project
  root walk stops at the repository's `.git`), and
  `t/spec/modules/pkg-app/` is a project with a hand-made
  `microraku.lock` and `.microraku/dists/<sha256>/` cache (the tarball
  hashes are made up; each dist directory has the `.microraku-files` list
  of SHA-256s that the compiler checks, as `microraku pkg` writes it).
  Packages (`microraku pkg`) are tested offline against the fixture
  registry generated from `t/pkg/src` (`docs/packages.md`, "Tests and
  fixtures"): `cargo test -p pkg -p dist` (including hostile input: a
  committed `.microraku` link, odd index elements, terminal escapes in
  registry text), and `crates/port-host/tests/pkg.rs` from `pkg install`
  to the app running on the host and on a simulated board. Their compile
  errors (transitive names, tags, redeclarations, duplicate definitions
  across modules, cycles, missing modules, module-file rules) are
  checked by `crates/port-host/tests/modules.rs`, which runs the binary in
  temporary projects; the search order and the lock reader by the
  `modules` crate's unit tests; the board side (a linked program
  installed, the REPL continuing after it, the tethered REPL) by
  `crates/tether/tests/modules.rs` on the simulated board.
- Output: a `FAIL` line per failing file plus the excerpt, then
  `# files: X passed, Y failed; tests: A passed, B failed, T todo, S skipped`.
  `--json` prints one object with per-file status, counts, failures and
  problems, and totals.

### Roast

Roast (the Raku spec suite) is fetched into `third_party/roast` (gitignored)
at the commit pinned in `roast.lock`:

```
cargo run -p xtask -- roast-fetch            # shallow clone/fetch the pinned commit
cargo run -p xtask -- roast-fetch --update   # pin the current upstream HEAD
cargo run -p xtask -- fudge [--stdout] [FILES...]
cargo run -p xtask -- roast [--ratchet]      # = just roast
```

`roast` fudges every file in `roast-whitelist.txt` into `target/roast-fudged/`
(with a `packages` link to the checkout so roast's test helpers resolve), runs
them, and counts results **per test**, not per file. The number of passing
tests (plain `ok`, not TODO or SKIP) is compared with `[roast] passing_min` in
`budgets.toml`: lower is a `FAIL roast:passing-count`, higher prints a hint to
raise the budget (`--ratchet` writes it). Files with failures are listed as
`note` lines.

It prints `SKIP roast: ...` and exits 0 without a roast checkout, without a
`microraku` binary, or when the binary is not functional yet: before running
anything, `roast` and `difftest` probe it with `microraku -e 'say 1'` (10 s
timeout) and skip unless it prints `1` and exits 0. `just spec` always builds
`port-host`, so the probe, not the binary's absence, is what keeps the gate
green while port-host is a placeholder (before M1).

`roast-whitelist.txt`: one roast-relative path per line (a leading `./` is
ignored); `#` starts a comment (milestone sections are headed `# M1`,
`# M2`, ...).

#### Fudging roast

`xtask fudge` is a line-for-line port of roast's Perl `fudge` script for the
implementation name `microraku` and language version `v6.d`; directives for
other implementations (`#?rakudo`, `#?rakudo.jvm`) are ignored. Directives
apply to the next statement(s) or column-0 `{ ... }` block(s):

| Directive | Effect |
| --- | --- |
| `#?microraku [N] skip 'reason'` | comment out the next N test statements/blocks and emit `skip('reason', count)`; a block's count is its number of test-function calls (`is`, `ok`, `is-deeply`, `throws-like`, ...) |
| `#?microraku [N] todo 'reason'` | prefix the next N test calls with `todo('reason');` (a column-0 block counts as one and every test call in it is marked) |
| `#?microraku [N] try 'reason'` / `eval 'reason'` | wrap in `try` / `EVAL` (kept for completeness) |
| `#?microraku emit CODE` | replace the directive with `CODE` and no newline, so `emit #` comments out the next line |
| `#?DOES N` | the next statement or block counts as N tests; before a `sub`, registers that sub as a test function counting N |
| `#!microraku ...` | negated: applies to every implementation except MicroRaku |
| `#?v6.e+ [N] [verb] ['reason']` | language-version gating (skip by default when the version does not match) |
| `#?NAME ...` (uppercase) | applies when environment variable `NAME` is true |

Quirks of the Perl script are kept on purpose because roast's counts depend
on them: a statement directive only consumes statements that start with a test
function (others pass through); `#?DOES` inside a block counts only in
column 0; a version directive takes the first number anywhere in its
arguments as N; a column-0 `}` while a directive is pending ends processing.
Unlike the Perl script's default, a fudged file does not end with `exit(1)`
(the equivalent of `--keep-exit-code`), since we count per test.

#### `roast-fudges.txt`

Roast is upstream, so MicroRaku's directives live in a side file and are
injected into the source before fudging:

```
<file> <anchor> skip|todo [count] "reason"

S02-types/array.t  42                  skip 2 "needs Rat"
S02-types/array.t  /is-deeply @a.sort/ todo   "sort stability"
S02-types/array.t  /EVAL/g             skip   "EVAL is out of profile"
```

- `<file>`: roast-relative path, as in the whitelist (a leading `./` is
  ignored). `roast` and `fudge` reject an entry whose file does not exist in
  the checkout (a typo, or a file moved upstream) and warn about an entry
  whose file is not whitelisted, since such an entry is never used.
- `<anchor>`: a 1-based line number of the original file, `/text/` (first line
  containing the literal text, not a regex), or `/text/g` (every such line).
  Point it at the first line of a test statement, or at a column-0 `{` to
  cover the block.
- `count`: statements/blocks covered (default 1). `reason`: a quoted string.
- Each entry becomes `#?microraku [count] verb reason` (indented like the
  anchored line) right before the anchor. Use one directive per anchor: a
  directive read while another is pending is ignored, as in roast.
- An anchor that matches nothing is an error, so stale entries surface when
  `roast.lock` moves.

### Differential tests: `xtask difftest`

```
cargo run -p xtask -- difftest [--check-refs] [--no-cache] [--ref NAME=PATH]... [FILES...]
just difftest
```

Each program in `t/diff/*.raku` runs on every installed reference
(`rakudo` or `raku`, and `mutsu`, found on `PATH`; `--ref` overrides) and on
MicroRaku. Stdout and success/failure are compared after normalisation.

- One reference installed: it is the oracle. References agreeing: their output
  is the oracle. References disagreeing: Rakudo decides if present (a `note`
  says who dissented); otherwise the case is *parked* and fails until a human
  lists it in `known-divergences.txt`.
- Mismatches listed in `known-divergences.txt` print as `KNOWN` and do not fail.
- No reference installed, no MicroRaku binary, or a binary that fails the
  `say 1` probe (see Roast): `SKIP difftest: ...`, exit 0.
- `--check-refs` runs only the references and checks they succeed: use it when
  writing a new program.
- Reference outputs are cached in `target/difftest-cache/`, keyed by the
  program, the reference binary and every file under the program's
  `lib/` (`t/diff/lib`, the modules of `t/diff/modules-*.raku`;
  `--no-cache` to bypass). References run with
  `RAKUDO_NO_PRECOMPILATION=1`: a cold precompilation cache would print
  module mainline output once per precompiling process, and no `.precomp/`
  is written next to the modules (ADR 0013).

Normalisation: CRLF to LF, trailing whitespace and trailing blank lines
dropped. Programs opt into more with header lines:

- `# difftest: sort-lines` — sort output lines (for hash iteration order).
- `# difftest: num-digits=N` — round every number with a fraction or exponent
  to N significant digits (integers and dotted versions are left alone).

Unknown options are errors. Programs must be in-profile and deterministic.

### List files

`flaky-tests.txt` and `known-divergences.txt` hold one id per line; `#` at the
start of a line or after whitespace starts a comment (so `a.raku#3` is an id).
An entry matches an id when equal, when it names the file of a per-test id
(`spec:t/spec/a.raku` covers `spec:t/spec/a.raku#3`), or as a prefix when it
ends in `*` (`unit:gc:*`). The `<suite>:` part may be omitted
(`t/diff/strings.raku`).

List a single TAP test by its description, `spec:t/spec/timer.raku#fires once
after 500ms  # races the virtual clock`: the entry is matched against the TAP
description, which stays put when tests are added above it. The number form
(`spec:t/spec/timer.raku#3`) also works but silently moves to another test
when the file is renumbered. A description containing ` #` cannot be listed
(it would start a comment); use a `*` prefix entry instead.

## The browser playground: `just test-wasm` / `xtask test-wasm` (M8)

ADR 0017 D9. `just test-wasm` is its own entry (run it before a commit that
touches `ports/wasm`, `board-runtime`, `hal-fake` or `web/`); its spec and
transcript parts are also in the gate (`just wasm-spec`, `xtask test-wasm
--gate`, skipped with a note when node is not on `PATH`). Node (the
flake's) is a test runtime only: no npm, no packages.

1. **Build** (D8): the host `microraku` (test-fast), which compiles the
   prelude blob into `target/wasm/prelude.mrpl` (rewritten only when its
   bytes change, and given to `ports/wasm/build.rs` as
   `MICRORAKU_PRELUDE`, so a change that only relinks the host tool does
   not relink the wasm), then `cargo rustc --release --target wasm32-unknown-unknown --lib
   --crate-type cdylib` in `ports/wasm` with `RUSTFLAGS` set to
   `--remap-path-prefix=<checkout>=microraku
   --remap-path-prefix=<CARGO_HOME>=cargo` (which also drops the
   justfile's mold link flags), then `wasm-opt` with D8's flags into
   `target/wasm/microraku.wasm`. It fails if the wasm contains `/home/`,
   `/tmp/` or `/nix/store/`. Its size and `gzip -9n` size are printed and
   checked against D8's ceilings (1,179,648 B and 471,040 B since
   2026-12-04; not in the gate part). Every node tool the run starts
   gets `MICRORAKU_WASM` set to this file, so a stale value in the
   environment cannot test another wasm.
2. **Spec**: every `t/spec` file but those in `wasm-skip.txt` (the module
   tests: no module files in the page) through the spec runner with
   `tools/microraku-wasm` as the binary, in virtual time, in parallel.
   `tools/microraku-wasm FILE` is a node script that runs a program as the
   page's Run does (compiled on the board, a fresh session) and prints the
   console as the host prints it; it takes the host's `--events`,
   `--event-queue` and `--heap-limit` (through the module's test exports),
   and `--real-time`, `--stop-after SECS`, `--heap-report`,
   `--compile-peak FILE...`. `tools/run-host --bin tools/microraku-wasm
   FILES` runs spec files on it by hand.
3. **Transcripts**: `node tools/wasm-console.mjs --socket PATH` serves the
   board on a Unix socket, stepped as the page's Worker steps it (input
   only between two `mr_step` calls, real time), and `microraku --board
   unix:PATH --repl-transcripts t/repl/*.txt` runs every board transcript,
   typed and pasted, through `tether::transcript::run_board`; those with
   `# installed: NAME` once more on a board that installed `examples/NAME`
   from source (`--install`). Without `--socket` the console is a
   terminal for the board (Ctrl-] quits). The socket is in the temporary
   directory, or in `/tmp` when that path would be too long for a Unix
   socket. These runs are in **real time** (the page's clock; blink would
   end before its Ctrl-C in virtual time), unlike the simulator's in tier
   0, so a run may be listed in `flaky-tests.txt` as
   `repl:wasm:<file> (typed)` or `repl:wasm:<file> (pasted)`.
4. **Examples**: `examples/*.raku` (with their `.events`) print what the
   host prints, with its exit status.
5. **Real time** (wall-clock bounds; list a flaky one in `flaky-tests.txt`
   as `wasm:<name>`): `sleep 0.2` takes 0.2–2 s (`sleep-real-time`), a Stop
   (Ctrl-C) of `loop { }` prints `Interrupted` with exit 130 (`stop-loop`),
   a 1 s toggle loop keeps the Rust heap's peak under 256 KiB
   (`toggle-heap`).
6. **Worker** (D9): `node tools/wasm-worker-check.mjs [--native-channel]
   [NAME...]` runs the page's own `web/worker.js` under node's
   `worker_threads` and `web/control.js` as the page, acknowledging
   output as a terminal would. `tools/wasm-worker-shim.mjs` gives the
   Worker a Worker's globals and, by default, a MessageChannel built on
   `setImmediate`: it interleaves the Worker's ticks with the page's
   messages in posting order, which is how browsers are expected to run
   posted-message tasks (UNVERIFIED until the by-hand browser check;
   node's own channel hands a port up to 1,000 messages per turn). The
   shim therefore changes the primitive the page uses; `worker.js` sends
   every ninth consecutive tick through a zero timer so that the page's
   messages get a turn even with an unfair channel, and the scheduler's
   checks (`keys-during-sleep`, `toggle-heap-and-duty`,
   `flood-backpressure`, `run-while-running`) run a second time with
   `--native-channel`, node's own (ids `wasm:worker-native:<name>`). The
   checks:
   - `keys-during-sleep`: at most 2 `mr_step` calls per key, plus the
     wake-up, while `sleep 1` runs and 100 keys arrive;
   - `toggle-heap-and-duty`: a 5 s toggle loop keeps the Rust heap peak
     under 256 KiB and shows GP25's median duty at 40-60 %; Stop then
     gives exit 130;
   - `flood-backpressure`: a 1 M-line `say` flood against a terminal
     rendering 128 KiB per frame keeps at most 1 MiB unacknowledged,
     and every line arrives;
   - `stop-when-idle`: Stop at the prompt is answered at once;
   - `run-while-running`: Run during `loop { }` interrupts it and runs
     the new program, without a power cycle; only the new program's
     outcome reaches the page;
   - `queued-run-without-acks`: the same with a page that renders and
     acknowledges nothing (a hidden tab): the Worker starts the queued
     Run by itself;
   - `compile-time-loop-power-cycle`: Stop of `BEGIN { loop { } }`
     power-cycles the board after 1 s;
   - `stop-cancels-a-queued-run`: Stop right after a Run queued behind a
     running job, or behind compile-time code (a power cycle), runs
     nothing;
   - `slice-flood`: 2,000 lines of 1,000 characters keep the Rust heap
     under 256 KiB and the Worker's held output under 512 KiB;
   - `big-input`: a 600 KB paste is cut to the board's 64 KiB queue with a
     note, a 360 KB program gets `Out of memory while compiling`, a 2 MB
     one a note that the board has no room, and the REPL goes on;
   - `long-sleeps-do-not-poll`: `sleep Inf` and `sleep 3_000_000` step
     the board at most 5 times a second;
   - `reset-is-not-a-pause`: Reset after 2.5 s at the prompt posts no
     `paused`, and the new board's `now` starts near 0;
   - `idle-rust-heap`: the page's board uses at most 20,000 B of Rust heap
     at its prompt;
   - `fast-forward-button`: in fast-forward a `react` on a pin waits for a
     panel press instead of a deadlock;
   - `crash-keeps-output`: the output before a crash is not discarded;
   - `crash-ends-the-run`: a crash while `loop { }` runs tells the page
     the run ended (`ended`, no outcome comes) and the new board's
     `ready` carries the crash notice (the status line keeps it);
   - `stop-during-a-flood-drops-old-output`: Stop of a 1 M-line `say`
     flood ends with exit 130; output of the old epoch is dropped and
     reported (`dropped`, so the terminal ends a half-drawn line);
   - `jank-is-not-a-missing-answer`: a page blocked for 1.5 s right after
     a Stop does not power-cycle the board;
   - `crash-loop-halts`: four crashes in a row right after start-up end in
     "the board keeps crashing at start-up", not a restart loop;
   - `install-survives-a-crash`: a program installed before a panic
     (`mr_panic`, whose message must reach the crash notice) runs by
     `:run` after the safe boot, and by autorun after Reset.

   List a flaky one in `flaky-tests.txt` as `wasm:worker:<name>` (or
   `wasm:worker-native:<name>`).
7. **Terminal and panel**: `node tools/wasm-term-check.mjs` runs
   `web/term.js` against a DOM stub (`tools/wasm-dom-stub.mjs`): a 1 M-line
   `say` flood keeps its 5,000 lines in about 80 chunk elements, each
   line right; empty lines and notes survive chunk boundaries; output
   thrown away by a Stop ends a half-drawn line (`^C` once overwrote
   one), while a Stop at the prompt keeps `> ^C`; 10 MiB of one line
   wraps at 4,096 columns; a frame renders and acknowledges at most
   128 KiB; and Ctrl-C/D/U (by key and, for non-Latin layouts, by
   `e.code`), Enter, Backspace, the arrows and a soft keyboard's
   `beforeinput` Backspace reach the board. `node
   tools/wasm-panel-check.mjs` runs `web/panel.js` on the same stub: Hold
   drives the pin (pull-up: low, pull-down: high) and back, presses and
   Hold combine into one edge each way, a pin without a pull is a switch,
   and the "No pins configured yet" line hides once a pin is configured
   (with `style.css`'s `[hidden] { display: none !important }` rule
   checked, which `.pins li { display: flex }` once overrode). Flaky
   ids: `wasm:term:<name>`, `wasm:panel:<name>`.
8. **Compile peaks** (D7): each spec file and example compiled in a fresh
   board; the guarded Rust heap's peak above idle (the source's buffer
   included), and which would not fit a Pico 2's Rust heap (128 KiB minus
   `[ram] pico2_rust_heap_idle_bytes` minus the compile guard's 8 KiB).

The output ends with the build's, the spec part's and the transcripts'
times.

`just playground` (`xtask playground`) builds the same wasm into the
static site `target/playground/` (`docs/playground.md`), and `xtask
budgets` builds it again for `[wasm]` (`playground_wasm_bytes` and
`playground_wasm_gzip_bytes`, the `wasm` group; `--skip wasm` leaves it
out). Those two keys may exceed their budgets by 1,024 B and 256 B
(`budgets::tolerance`): the size depends a few hundred bytes on the
checkout's path.

## Budgets: `xtask budgets`

```
cargo run -p xtask -- budgets [--skip GROUP]... [--qemu-log FILE] [--hw-log FILE] [--ratchet]
just budgets
```

Measures what it can, diffs it against the budget files and prints a table
(`metric budget measured delta status`), a `FAIL budgets:<metric>` line per
regression and a summary; exits 1 on any regression. A key ending in `_min`
must not drop below its budget; every other key must not rise above it; a
`_max` of 0 means "no budget yet". Unmeasurable metrics show
`not measured: <why>`. `--ratchet` writes improved values (and values for
metrics without a budget) back into the file that owns each key, except the
noisy `cycle.*` timing. Groups for `--skip`: `cycle roast heap flash qemu`.

The budgets live in one file per owner (ADR 0024 D2). A board's keys are in
`boards/<board>/budgets.toml`: `flash.microraku_<board>…` and `ram.<board>_…`
(the longest board name the key starts with, `_` for `-`: `ram.pico2_…` is
the Pico 2's, not the Pico's, and `ram.esp32s3_devkitc_v10_…` the
DevKitC V1.0's), and its `[hw.<board>]` and `[gc.<board>]` tables, including
a size profile's (`[hw.<board>-tethered]`, `[hw.<board>-psram]`). Every
other key is in the root `budgets.toml`: `[roast]`, `[heap]`, `[qemu]`,
`[wasm]`, `[cycle]`, `flash.vm_*` and `flash.microraku_qemu_*`; its `[ram]`
header says what the boards' `[ram]` keys mean. `xtask` reads the root file
and every board's and refuses a key in a file that does not own it (so also
a key in two files) and a `boards/<dir>` that names no board (`xtask
board`); a tier-0 test loads the checked-in files. The rows follow the
files: the root's first, then each board's in `xtask board` order. A
ratchet creates a board's file when it writes its first key. The shell
tools read a budget with `budget_of BOARD TABLE.KEY`
(`tools/lib/runner.bash`): the board's file first, then the root's.

| Metric | How it is measured |
| --- | --- |
| `roast.passing_min` | the roast run above |
| `cycle.incremental_test_seconds_max` | in a dedicated target directory (`<$CARGO_TARGET_DIR or target>/budgets-cycle`): build `port-host` (profile `test-fast`), `cargo clean -p vm-core` (as if vm-core had been edited), then time the rebuild plus the spec suite. No source file is touched |
| `heap.peak_bytes_max` | `microraku --stats FILE` for each `t/bench/*.raku`; the largest `"peak_bytes"` in the JSON printed on stderr |
| `flash.vm_bytes_max` | the `# flash-bytes` line of `tools/run-qemu` (`PT_LOAD` file sizes of the firmware it just built and ran: VM core only) when the qemu group runs; otherwise the ELF sections that occupy flash (`SHF_ALLOC`, not `NOBITS`) of the newest `microraku-qemu`, `vm` or `*-vm` under `ports/*/target/<triple>/{size,release}/` or `$CARGO_TARGET_DIR/<triple>/{size,release}/` |
| `flash.vm_compiler_bytes_max` | the `# tether-flash-bytes` line of `tools/test-qemu-tether` (the tether firmware: VM, board runtime, parser, compiler); otherwise the newest `microraku-qemu-tether`, `vm-compiler` or `*-vm-compiler` ELF, as above |
| `flash.vm_bytes_v6m_max`, `flash.vm_compiler_bytes_v6m_max` | the same two firmwares on the thumbv6m lane (ADR 0014 D8; see "Tier 1: two lanes" below): the lines of runs with `MICRORAKU_QEMU_TARGET=thumbv6m-none-eabi`, or the ELFs under a `thumbv6m-none-eabi` target directory |
| `flash.vm_bytes_rv32_max`, `flash.vm_compiler_bytes_rv32_max`, `flash.vm_bytes_rv32imc_max`, `flash.vm_compiler_bytes_rv32imc_max` | `ports/qemu-esp`'s two firmwares on the RISC-V lanes (ADR 0018 D13; see "Tier 1: the RISC-V lanes" below): runs with `MICRORAKU_QEMU_TARGET=riscv32imac-unknown-none-elf` (`_rv32`, the C6's ISA) and `riscv32imc-unknown-none-elf` (`_rv32imc`, the C3's), or the ELFs under those target directories |
| `flash.<name>_bytes` | other firmware ELFs, reported without a budget |
| `qemu.<bench>` | `# icount <bench> <n>` TAP comments printed by `tools/run-qemu` (or read from `--qemu-log`): exact instruction counts of the `t/qemu` programs and `vm-boot`, and of the tier-1 event path, `<program>-event-poll-max` (alarm interrupt to the scheduler's drain), `<program>-event-latency-max` (alarm interrupt to the first pin write of a `whenever` body) and `<program>-gc-max-pause` (ADR 0006, "The board's event path"), with `<program>-gc-max-mark` and `<program>-gc-overflows` (ADR 0015 D9), and `<program>-heap-added` for a program with `# qemu-flags: heap` (the GC heap it left in use above the booted VM's: `const-table`, a constant table in the image, ADR 0016; `const-table` and `const-table-heap` are D10's benchmark, 10,000 reads from the image table and from a heap copy); `repl-compile` and `repl-stack-peak` from the `repl` group of `tools/test-qemu-tether`. The thumbv6m lane's keys end in `-v6m`, plus `stack-peak-v6m` (the tethered run path of every t/qemu, t/spec and examples program on the Pico's split, the tether's `board` group), `heap-free-boot-v6m_min` (the GC heap free after boot on the Pico's split: D3's floor and the `gc-free` tags) and `rust-heap-idle-v6m` (the Rust heap in use after boot; tether check 1 also fails when it exceeds `port_common::board::RUST_HEAP_IDLE`, the figure the boards' Rust-heap contracts are validated with). The RISC-V lanes' keys end in `-rv32` (rv32imac, the C6's split) and `-rv32imc` (the C3's), with the same board keys (`stack-peak-`, `heap-free-boot-…_min`, `rust-heap-idle-`, ADR 0018 D13: `rust_heap_idle` per architecture); `xtask budgets` runs every lane |
| `qemu.<bench>-mmu-1m_min` | MMU at 1M instructions of virtual time, permille (a minimum), computed by `xtask budgets` (`crates/xtask/src/mmu.rs`) from the `# gc-trace` and `# gc-interval` lines `tools/run-qemu` prints for every t/qemu program that collected (ADR 0015 D9); `-mmu-1m-v6m_min` on the thumbv6m lane, `-mmu-1m-rv32_min` and `-mmu-1m-rv32imc_min` on the RISC-V lanes. `xtask mmu FILE` prints the MMU and BMU curve of a log |
| `qemu.<bench>-alloc-max`, `-alloc-sweep-max` | react-blink and gc-churn: the longest allocation search off the fast path and the most lazy sweeping inside one allocation, in instructions, timed by the heap while the suite traces them (ADR 0015 D9) |
| `qemu.gc-idle-idle-share_min` | permille of `t/qemu/gc-idle.raku`'s collections made at idle (`GC::idle` on), from its GC log (`-idle-share-v6m_min` on the v6m lane) |
| `hw.<board>.*`, `gc.<board>.*` | tier 2: the `# metric TABLE.<board>.KEY VALUE` lines of a saved `tools/run-hw` log, passed as `--hw-log FILE` (`crates/xtask/src/hwlog.rs`); one table per board definition in its `boards/<board>/budgets.toml` (`[hw.pico2]`, `[hw.pico]`; ADR 0014 D8) and per non-default size profile (`[hw.esp32s3-papers3-psram]`, `[hw.<board>-tethered]`: a run with `MICRORAKU_HW_SIZE_PROFILE=tethered` or `psram` prints its metrics under that name, so the full build's budgets never judge it, M9 step 10); never ratcheted, board timings are noisy. A key of a board the log has no lines for reports `not measured: no pico board in LOG`: the Pico's tables are declared with 0 (not set) until a Pico 1 is on the runner, the Nano RP2040 Connect's (`[hw.nano-rp2040]`, `[gc.nano-rp2040]`) until its first run |
| `flash.microraku_<board>[_tethered]_bytes` | the rp2 firmware ELFs, which the flash group first builds without a board (`tools/build-rp2`: the Pico 2's, the Pico's in both size profiles, and the Nano RP2040 Connect's full one) |
| `ram.<board>[_tethered]_static_bytes`, `ram.<board>[_tethered]_thread_stack_min`, `ram.<board>[_tethered]_ram_code_bytes` | the newest `microraku-<board>[-tethered].elf` (written by `tools/build-rp2`, which `tools/run-hw` runs) under `ports/*/target` or `$CARGO_TARGET_DIR` (and their `board/*`, `chip/*` and `xtensa`): `.data` + `.bss`, the thread stack from its linker symbols (`__microraku_thread_stack_bottom`/`_top`, else `_stack_end`/`_stack_start`), and the RAM-placed interpreter loop (the functions between `__sdata` and `__edata`: `vm::run_slice`, what is inlined into it, its long-branch thunks; `elf_report`'s `ram-code-bytes`; ADR 0016 D10's ratchet, the Pico 2's v8m and the Pico's v6m code); a `--hw-log`'s lines for them win |
| `flash.microraku_<esp-board>[_tethered]_bytes`, `ram.<esp-board>[_tethered]_static_bytes`, `_thread_stack_min`, `_gc_heap_min`, `_ram_code_bytes` | the ESP firmwares (ADR 0018 D13; board names with `_` for `-`, e.g. `esp32c6_devkitc`), which the flash group first builds without a board (`tools/build-esp`: the C6, the C3-RUST in both size profiles and `esp32c3-qemu`, and under `MICRORAKU_REQUIRE_ESP=1` the S3 boards, the DevKitC also tethered and `psram`, each in its board's target directory, `<target>/board/<board>`; it fails when an app image does not fit its partition): the ELF's flash sections; the statics are main RAM up to esp-hal's `_stack_end_cpu0` (on the C3 including `.rwdata_dummy`, the shadow of the RAM code), the thread stack and the GC heap are the boot-time carve's (`esp_logic::boards::carve` from that symbol), the RAM code is `.rwtext` (`_rwtext_start` .. `_rwtext_end`: `vm::run_slice` and esp-hal's and esp-rtos's RAM functions). A `psram` build (`ram.<board>_psram_*`) has no `_gc_heap_min`: its carve is the Rust heap |
| `ram.<board>_gc_free_after_boot_min`, `ram.<board>_rust_heap_idle_bytes` | a `--hw-log`: `--info`'s `heap-free-boot` and `rust-heap-idle` right after the flash (`tools/run-hw` test 2). `[ram]` figures are deterministic, so their budgets are the measured values and `--ratchet` writes them |

Tier 2 (`just test-hw`, `tools/run-hw`) runs once per board definition
attached or configured (`runners.local.toml`, `MICRORAKU_HW_BOARDS`;
docs/board.md, "Which boards"; a configured board that is not attached
is a `Bail out!` before the first pool is built), each with its own
firmware, in one TAP stream. Its board selection, locks and runners are
tested without a board by `tools/test-run-hw` (`just run-hw-selftest`,
in the gate since M9 step 8: fake `/dev/serial/by-id`,
`/sys/bus/usb/devices` and `/dev` directories, `MICRORAKU_HW_DRY_RUN=1`;
the Picos, the RP2040 in BOOTSEL that names no board, and ESP boards by
MAC, ADR 0018 D12; 13 checks). An RP2040 in BOOTSEL (USB `2e8a:0003`)
names no board since the Nano RP2040 Connect (`nano-rp2040`) shares the
Pico's chip and boot ROM: a run without tables leaves it out and says how
to name it, so **a Pico in BOOTSEL now has to be named too**
(`MICRORAKU_HW_BOARDS=pico`, or a `[hw.boards.NAME]` table with its USB
serial in `runners.local.toml`); one running MicroRaku is still found by
its USB product string (`microraku-pico`, `microraku-nano-rp2040`). A
pool named by `MICRORAKU_HW_BOARDS` takes a board of its own definition
on its console before an RP2040 in BOOTSEL, and one RP2040 in BOOTSEL
that would be the board of two named pools is a bail-out
(`tools/test-run-hw` check 13). ESP boards (ADR 0018)
flash with espflash, are found by their MAC through sysfs after every
reset, and run one more test of their own: the console's open and close
leave the chip running and `--hard-reset` restarts it (docs/board.md,
"An ESP board on the computer"). Every board then gets a `test-commands`
firmware for a deliberate stack overflow and a deliberate hang (checks
10 and 11, "The deliberate overflow" and "The deliberate hang" below:
safe boot's report after the stack guard's fault and after the
watchdog's reset). The skips by requirement tag of a run of the
default set must be exactly the board's lines of
`boards/<board>/expected-skips.txt` (ADR 0014 D8: on a Pico, the 18
files of D8's table; `<board>-tethered` and `<board>-psram` for those
size profiles); any other is a failed runner check. The programs that
need an event script or arguments are left out of a board run, not
skipped. It
ends with the board-only programs
in `t/hw/*.raku` (the board's test pins `TEST0` and `TEST1`, GPIO 2 and 3
on the Picos, GPIO25 and GPIO15 (D2, D3) on the Nano RP2040 Connect, must
be unconnected). They have no host
reference: each passes when it exits 0 with a complete, passing TAP plan
and every metric it prints is within `boards/<board>/budgets.toml`
`[hw.<board>]`/`[gc.<board>]`, the board definition's tables (a `_min` key is a lower
bound; 0 is not set); a leading `# hw-info-metric: TABLE.KEY
FIELD` comment adds a metric from `microraku --board --info` after the
run (`idle-pct`: the share of the run the CPU slept). Measure one effect
per program, in a fresh VM: a phase that runs after another in the same
program inherits its heap and timing (see boards/pico2/README.md, "Measured on a
Pico 2"), and a load whose period divides the stimulus's always lands at
the same place against it (`t/hw/mmio-edges.raku`).
The idle-collection programs (ADR 0015 D5) need a heap that fills:
`t/hw/gc-idle.raku` (`gc-free 200000`) first takes a ballast string
that leaves 256 KiB free, just above the Pico 2's 261,520 B (which gets
none), and `t/hw/gc-idle-40k.raku` one that leaves 160 KiB (no board
with its GC heap in internal RAM gets one), so a `gc-psram` build's
8 MiB heap is collected as often as an internal one and the metrics
stay comparable. A tag has no upper bound, so gc-idle-40k is for the
chips whose boards have less than gc-idle's 200,000 B free: `chip
rp2040|esp32c3|esp32s3` (a `gc-psram` build runs both). Such ballasts
(`'x' x N`, also `t/qemu/freelist-link-wrap.raku`'s of the whole heap)
copy by doubling (`Vm::repeat`): a copy a byte at a time took 2.7 µs a
byte on the PaperS3's PSRAM, past the 8 s watchdog for 8 MB.

`boards/<board>/expected-skips.txt` lists the skips by requirement tag
(`# requires:`, ADR 0014 D8) tools/run-hw expects on that board
definition when it runs its default set: programs and t/repl
transcripts. A run that skips anything else by tag, or runs one of
these, fails a runner check, so "passes" can never be met by skipping.
One `BOARD FILE` per line; `BOARD-tethered` for the tethered size
profile (no transcripts of the board compiler run there at all, so only
programs are listed), `BOARD-psram` for an ESP board's `gc-psram` build
(MICRORAKU_HW_SIZE_PROFILE=psram). `#` comments. A board without the
file expects no skips. `tools/test-run-hw` checks every such file: each
line's BOARD is the directory's name, alone or with `-tethered` or
`-psram`, and each FILE exists (ADR 0024 step 5).

After the tethered REPL check, tier 2 runs packages end to end (ADR 0013,
about 6 s): `t/pkg/app` copied to a temporary directory, `microraku pkg
install` from the fixture registry (`xtask pkg-fixtures`, offline), its
`main.raku` on the host and with `--board` (same stdout and status); then
a 4-second program of the app (it uses the package) is installed, the
board reset and the console opened as soon as it is back on USB (output
nobody reads is dropped), which must show the banner with the program
running, the package's output and `done`; the standalone REPL that
continues in its VM must call the program's import, `use` a module linked
into the program, and refuse a module that is not linked, an adverb, and
after `:new` the program's module. The board's previous program
(`blink.raku`, or none) is restored; another program skips the install.

Then constant tables (ADR 0016 D10, about 30 s): the program
`t/hw/install/const-table.raku` runs from RAM twice, with its 4096-entry
table in the RAM image and with a 2-entry one; then it is installed (its
table computed here and stored in the image, read in place from flash),
the board reset (the program waits 5 s for the console) and the program
run once more with `:run` (at the reset, USB's enumeration holds up its
first line). The `:run`'s `# metric` lines are read on the console:
`hw.<board>.const_table_first_line_us` (`now` at its first statement),
`const_read_flash_us` and `const_read_heap_us` (10,000 reads at scattered
indices from the table in flash and from a heap copy, microseconds per
iteration), `const_table_runtime_build_us` (the same table built at run
time, for the record) and `const_table_gc_heap_delta_bytes` (the GC heap
it holds at its start, after a collection, against the 2-entry run's: at
most 16 B); the RAM run's reads are `const_read_ram_us` (the same image
path without XIP: flash minus RAM is the XIP cost, RAM minus heap the
image path's). In the standalone REPL after it, ten lines that each
declare a 256-entry table: the Rust heap they keep,
`repl_const_tables_rust_heap_bytes` (their line images and evaluation
images, ADR 0016 D7), recorded only when all ten ran. A board whose REPL
session has less than 32 KiB of room (`--info`'s `rust-heap-bytes` less
`xtask board`'s `repl_heap_reserve`: the Pico's, the C3's and the C6's
24 KiB) may fill it with these lines, as with check 5's large
constants ("this REPL session has filled the board's RAM", `:new` asked
for, never a reset); on any other board that fails. The previous program is restored, as above.

Each budget file is parsed by a small TOML subset parser (tables, `key = value`
with integers, floats, booleans and strings, comments).

`just budgets` is a whole-machine measurement: the cycle timing builds in its
own target directory (a full build the first time) and competes for CPU, and
roast and the heap benches run the interpreter. Do not use it for numbers
while other agents are building in the same checkout; the timing will be
noisy (it is never ratcheted for that reason).

## Gate and stop hook: `tools/stop-hook`

The harness-neutral wrapper that Claude Code's Stop hook runs
(`.claude/settings.json`; other harnesses call the same script):

1. Runs `just gate` (falling back to `nix develop --command just gate`).
2. Success: exit 0 and reset the counter in `.gate-state`.
3. Failure: block the stop: exit 2 with the `FAIL`/`FLAKY` lines, their
   excerpts, compile errors, `xtask:` errors and the recipe `just` stopped at
   on stderr (plus the output tail when none of those explains the failure),
   and increment `.gate-state`.
4. After 3 consecutive blocked stops the next stop is allowed, the summary is
   written to `agent-blocked.md` for a human, and the counter resets.

Flaky tests are handled inside the gate: every gate tool exits 0 when only
tests listed in `flaky-tests.txt` failed. The hook does not second-guess a
failing gate from its output, because `just` stops at the first failing
recipe: a gate that failed with only `FLAKY` lines stopped before its later
stages ran. This is why the `unit` recipe must use
`tools/summarize-cargo-test` in command mode (in filter mode cargo's own exit
status fails the recipe even when every failure is flaky).

It exits 0 immediately when `MICRORAKU_NO_STOP_HOOK=1` or when a
`.gate-disabled` file exists at the repo root (used while the tree is being
bootstrapped). `.gate-disabled` is a local switch: never commit it (it would
disable the hook in every clone); delete it once the gate is green.
`MICRORAKU_GATE_CMD`, `MICRORAKU_ROOT` and `MICRORAKU_STOP_HOOK_MAX_BLOCKS`
exist for tests.

## Interface expected from the interpreter

The tools are written against this `microraku` CLI (crate `port-host`):

- `microraku FILE.raku` runs a file, output on stdout; `microraku -e CODE`.
- Exit 0 on success, 1 on an uncaught exception (message on stderr).
- `MICRORAKU_GC_STRESS=1` collects before every allocation, and (in debug builds such as `just spec`'s, or with `vm-core`'s `gc-stress` feature) checks every heap invariant after every collection with `Heap::verify`, including the exact remembered set of the sealed boot objects (ADR 0015 D7): a store into a sealed object that bypassed the store check fails the run at the next collection.
- `MICRORAKU_GC_INCREMENTAL=1`, in a `microraku` built with the `incremental` feature (ADR 0015 D8's prototype; `just spec-incremental` builds one under `target/incremental`), collects incrementally after the seal; with `MICRORAKU_GC_STRESS=1` every allocation runs one small increment instead of a collection, and every end of marking checks that each root is marked and the marked set is closed (so everything reachable is marked), then every heap invariant. `tools/run-qemu` builds the tier-1 suite with `MICRORAKU_QEMU_FEATURES=incremental` (the barrier compiled in, off: the gate's fast-path cost), `incremental-run` (on for every program: `# inc KEY ...` lines, slices, fallbacks, and the GC interval log for the MMU) and `heap-pico` (the GC heap limited to the Pico's usable bytes); none is a budget, and the flash calls of those builds' RAM loop may include `ports/qemu/ram-func-allow-incremental.txt`.
- `MICRORAKU_IMAGE_LISTS=1` compiles literal Lists, Pairs and `.Map`s of
  literal Pairs as image constants (ADR 0016 D10, `CompileOptions::image_lists`):
  `just test-host` runs the spec suite and the difftests in this mode too.
  The two modes combine (`MICRORAKU_GC_STRESS=1 MICRORAKU_IMAGE_LISTS=1
  just spec`): `t/spec/constant-gc.raku` stores image constants and the
  heap copies of Array and Hash constants into objects sealed at boot (the
  Test module's variables), and `crates/port-host/tests/cli.rs` checks its
  output in each mode and in both.
- `--heap-limit BYTES`, `--events FILE` (hal-fake event script),
  `--event-queue N` (hal-fake's event queue capacity, default 32: a spec
  file that provokes overflow uses `# microraku-args: --event-queue 8`),
  `--trace-pins` (the pin write log on stderr at exit, one
  `<µs> pin.set pin=<n> level=<0|1>` line per write) and
  `--hal-trace FILE` (hal-fake's full trace, ADR 0005).
- `--stats` prints one line of JSON heap statistics to stderr, including
  `"peak_bytes": N` and `"rust_heap_peak_bytes": N` (the Rust-heap growth
  while the program ran: natives must keep big data on the GC heap, because
  a board's Rust heap is small).
- `--rust-heap-limit BYTES` (or `MICRORAKU_RUST_HEAP_LIMIT`) makes Rust-heap
  growth beyond BYTES abort, as on the board; `just spec` runs with 32 KiB,
  the Rust heap a booted VM leaves free on the board minus slack
  (`runners.toml [qemu] rust_heap_limit`, which `tools/run-qemu` also
  applies to its host reference runs).
- `--compile FILE -o OUT.mrbc` writes the verified bytecode image of a program,
  `--compile-prelude -o OUT.mrbc` the prelude image bundle, and
  `--run-image IMAGE...` runs precompiled images (`--no-prelude` when the
  bundle supplies the prelude); see `docs/adr/0007-bytecode-and-image-format.md`.
- `MICRORAKU_PRELUDE_DIR=dir` reads the prelude sources from disk instead of
  the embedded copies (no Rust rebuild when editing the prelude).
- `--compile-prelude --blob -o OUT.mrpl` writes the prelude blob a board's
  flash holds (format 2: the prelude images, then the sorted table of the
  global names the prelude defines, which the board reads in place from
  flash; ADR 0014 D3), and `--board PORT [FILE.raku | -e CODE | --install FILE |
  --uninstall | --info | --reset | --hard-reset]` compiles on the host and runs on a board
  (REPL without a program; exit status = the program's, 2 when the board
  cannot be used); see `docs/board.md`.

## Testing the tooling

`cargo test -p xtask` covers the TAP parser, the runner (timeouts, merged
output), spec judging and reports (with fake interpreters written as shell
scripts), the fudger (unit tests, the golden fixture
`crates/xtask/tests/fixtures/fudge/roast-style.t`, and, when
`third_party/roast` is fetched, every case of roast's own golden tests for the
Perl script, `t/fudge.t`), the side file, roast counting, the difftest
normaliser and oracle rules, the TOML subset and budget comparison, ELF
sizing, the `xtask` binary end to end (`tests/cli.rs`: relative paths, the
`say 1` probe, side-file checks), and the shell tools (`tests/tools.rs` runs
`summarize-cargo-test` on captured cargo output, including crashed test
binaries, and `stop-hook` against fake gates), and `usb-reset`'s sysfs
lookup by MAC with a fake device tree (the `USBDEVFS_RESET` `ioctl` itself
only on a file, where it must fail cleanly).

## The tethered board on the host (M2)

The board runtime, the tether protocol and the program store are tested
on the host with the real VM; no board is needed
(`docs/adr/0010-tethered-protocol-and-install.md`):

| Where | Command | What |
| --- | --- | --- |
| `ports/common` (`port-common`, `board-runtime`) | `cargo test` in `ports/common` | COBS, CRC-32, frames (every single-bit flip rejected), `HELLO`/`POLL`/`INFO` payloads, flash plans, the NOR flash simulator, the prelude blob (format 2, with its name table), the console state machine (plain lines, frame capture, reply cache, NAKs, idle return to plain text, `POLL` packing), the console drop policy (`txdrain`), board pin names and the Rust-heap contract (`board`), the safe-boot decision per reset kind (`safeboot`) and the **power-loss tests** of the program store |
| `crates/tether` | `cargo test -p tether` | the modem-line rules against a fake tty (`lines::FakeUsj` models an ESP USB-Serial-JTAG's reset and download states: `--hard-reset` resets and boots the app, every set changes both lines in one `TIOCMSET`, the other modem bits survive), the real `ioctl` on a file that is no tty, USB identities from a fake sysfs (`usb`), `--board auto` with a fake `HELLO` probe of ESP ttys and `--hard-reset`'s refusals (`transport`, ADR 0018 D5); end to end: the host client drives the runtime on a simulated board (`board-runtime` feature `sim`: `hal-fake`, simulated flash, in-process loopback); `tests/source.rs`: programs compiled on the board (`run_source`, `install_source`, ADR 0017 D1) print, exit and fail as the host-compiled image run with `EXEC` does for every `t/qemu` program (`modules.raku` aside: no module files on a board), survive the install power cuts, and refuse oversized RAM programs and a second run while one runs |
| `crates/port-host` | `cargo test -p port-host --test board` | the `microraku --board` CLI against a simulated board on a TCP or Unix socket |

All three run in `just unit`: the last two in `cargo test --workspace`,
the `ports/common` unit tests with `cargo test` in that directory (the
root workspace builds `board-runtime` and `port-common` only as path
dependencies, so their own tests do not run there).

**Power-loss tests** (`port-common::store`): the flash simulator
(`flash::SimFlash`, feature `sim`) counts erase and program operations and
can cut the power during operation N after K bytes (the next byte half
done, every later operation failing until a reboot). The tests run an
install (and an uninstall) once to record its operations, then for every
operation (and several tear points inside each erase and page program,
every byte of the header program) restore the flash, cut the power there,
reboot, and require the old or the new program (exactly the old one
before the header write starts), then a successful install. The simulator
also fails a test that programs a byte without erasing it first. Real NOR
need not tear in order, so the simulator can also tear an operation all
over its range (`SimFlash::set_scattered_tears`: a torn erase sets random
bits, a torn program clears a random subset of its bits); the store is
cut that way at every operation of an install and an uninstall with
several seeds, and after each cut again at every operation of the
recovery install (a double fault), with the same old-or-new rule.

**End-to-end tests** (`crates/tether/tests/e2e.rs`): plain console (banner,
echo, `help`, `info`) then framed mode and back; programs with output,
stderr, uncaught exceptions with backtraces, `exit`/`END` statuses,
deadlocks, 3000 lines of output through `POLL` backpressure, blink on the
fake HAL's pins; the tethered REPL (globals, multi-line input, errors,
`exit`) printing exactly what the host REPL prints; Ctrl-C of an infinite
loop and of a sleeping `react`; install, simulated power-off, reboot and
autorun, `RESET`, safe boot, uninstall; power cuts during an install
through the whole stack; missing, corrupt and mismatched preludes, another
protocol version, no board at all; RAM limits; a host that stops polling;
a host that dies in the middle of a transfer (the next `HELLO` abandons
it); an install refused because the program would not leave enough RAM in
a booted VM;
and a **fuzzed link** (bit flips, dropped bytes, duplicated frames and
garbage in both directions, six seeds) that must give exactly the clean
results.

**Tethered compile-time evaluation** (`crates/tether/tests/consteval.rs`,
ADR 0016 D8): after the handshake a constant table is computed on the
host and sent as image data (no `map` in the listing); a RAM run whose
tables exceed the board's `max_ram_image` (`HELLO`) is compiled again
with them left to the board, with the warning, and gives the same
output; a `BEGIN` in statement position and code that defines a global
run on the board, a used `BEGIN` value on the host, compile-time output
appears once; `Board::chip()`/`name()` answer for the `HELLO` board and
pins are refused; a prelude mismatch evaluates nothing; a tethered REPL
line naming an earlier line's sub runs on the board. `tools/test-qemu-tether`
check 14 does the table end to end on both lanes (`--install --disasm`,
then a RAM run: within the M33 lane's 32 KiB, over the v6m lane's 16 KiB
with the warning); check 4 drops that warning line before comparing a
program's stderr with the host's (`t/spec/constant-tables.raku` falls back
on the v6m lane).

**CLI tests** (`crates/port-host/tests/board.rs`): every program in
`t/qemu`, `t/spec` and `examples` without an event script or
`# microraku-args:` runs through `microraku --board tcp:...` and must print
the same standard output and exit with the same status as `microraku
FILE`; `--install`/`--info`/`--uninstall`, `-e`, compile errors, host-only
options, unreachable ports; the tethered REPL over a Unix socket against
the host REPL; `--compile-prelude --blob` against the board's checks.

The simulated board gives each program a fresh `hal-fake` HAL (virtual
clock from 0, like a fresh `microraku` process), so timing assertions in
spec files hold as on the host.

**Rust heap of image loading.** The verifier's and loader's tables
(bitmaps over the image, global links, inline caches) are reserved
fallibly, so a board too small for an image gets `not enough RAM to load
the image` rather than an allocation-failure abort. The host counts them
in its Rust-heap model: `--rust-heap-limit` / `MICRORAKU_RUST_HEAP_LIMIT`
(`just spec`'s 32 KiB) apply from just before the program's image is
loaded, not only once it runs (`crates/port-host/tests/cli.rs`,
`loading_a_big_program_counts_and_fails_cleanly`). `tools/test-qemu-tether`
installs a 190 KB program (it runs in place) and one whose inline caches
would not fit (refused at install).

## Tier 1: two lanes (M6)

`just test-qemu` runs tier 1 twice (ADR 0014 D8): the M33's own code
(`thumbv8m.main-none-eabihf`), then the RP2040's instruction set
(`thumbv6m-none-eabi`) on the same `mps2-an505`, chosen with
`MICRORAKU_QEMU_TARGET` (`tools/run-qemu`, `tools/test-qemu-tether`,
`tools/qemu-board`; `build_port` passes the target). On the v6m lane
(`cfg(v6m)` in `ports/qemu`):

* CCR.UNALIGN_TRP is set, so any unaligned access faults as on a
  Cortex-M0+; the M33 that runs the code still has `MSPLIM`/`PSPLIM`,
  whose `msr` instructions are written as encodings (the v6-M assembler
  rejects the names);
* the suite firmware keeps the M33 lane's heaps, so its instruction
  counts measure code, not RAM (`budgets.toml [qemu]` `<key>-v6m`);
* the tether firmware runs with the Pico's board definition
  (`rp2_logic::boards::PICO`, profile `full`; `ports/qemu/build.rs` writes
  `tether-v6m.x`): 258 KiB of RAM (the Pico's 264 KiB less the 6 KiB of
  statics the Pico has more), a 32 KiB thread stack on PSP at the bottom
  guarded by `PSPLIM`, a 4 KiB handler stack on MSP at the top guarded by
  `MSPLIM` (standing in for the RP2040's MPU guards), a 64 KiB Rust heap,
  the GC heap the rest; `max_depth` 20, a 2 KiB stack margin,
  `EVAL_STACK` 15 KiB, 16 KiB RAM images; UART0's receive line (32, past
  ARMv6-M's 32 vectors) is added to a copy of the vector table in RAM.
  `trace-mem` lines add `handler-stack-peak=N/4096`.

Measured on the v6m lane (M6 step 3, 2026-12-03): 79,296 B of GC heap
free after boot; idle Rust heap 11,885 B; the deepest compile at
`max_depth` 20 (`nesting-d20.txt`) 27,836 B by the stack check's polls,
27,924 B painted, of 32,768; compile-time code needs up to 11.2 KB of
stack once it starts (64-deep `cmp`/flattening, recursion, a class:
`EVAL_STACK` = that + 4 KiB); the tethered run path 12,380 B; the
handler stack 336 B; formatting (`say`, `.raku`) costs ~368 B of stack
per nesting level, so on the 32 KiB thread stack the VM's stack check
stops it at about 55 levels ("Nesting too deep for the board's stack"),
below the 64 levels of the language limit, while 64-deep `eqv`, `cmp`
and flattening fit (14-18 KB).
After the M6 review (2026-12-03) the formatter keeps the leaf cases out
of its recursive frame (`vm_core::fmt`): 216 B per level (264 B for a
Hash), so the 64 levels fit and `t/spec/deep-data.raku` passes on the
Pico's split. The v6m tether's check 4 runs every t/qemu, t/spec and
examples program there (the lane's default; `MICRORAKU_QEMU_TETHER_PROGRAMS
=qemu` for t/qemu alone), so a program that a Pico must run and does not
fit its split fails tier 1; check 1 fails when an `INFO` key is missing
(the M5 REPL keys once fell off page 0) or when the booted Rust heap
exceeds `RUST_HEAP_IDLE`.

## Tier 1: the RISC-V lanes (M9)

`just test-qemu` then runs tier 1 twice more (ADR 0018 D12), as
stand-ins for the ESP32-C6 and -C3 cores: `ports/qemu-esp` on upstream
`qemu-system-riscv32 -M virt -m 16M -bios none`, built for
`riscv32imac-unknown-none-elf` (`-cpu rv32`, the C6's instruction set;
keys `-rv32`) and `riscv32imc-unknown-none-elf` (`-cpu
rv32,a=false,zawrs=false`, the C3's: any atomic read-modify-write traps;
keys `-rv32imc`), chosen with `MICRORAKU_QEMU_TARGET` like the v6m lane,
with runners.toml's `[qemu.rv32]` (`icount = "shift=8,sleep=off"`: the
CLINT's `mtime` counts every 100 ns, so 256 ns per instruction keeps the
counts exact). The port compiles `ports/qemu`'s machine-neutral modules
(the suite runner, simulated board, HAL, VM session, tether platform,
flash, safe boot and debug channel, `#[path]`) against its own
`src/arch.rs`: start-up and the trap entry, `wfi`, RISC-V semihosting
(the `slli`/`ebreak`/`srai` sequence), the reset (`virt`'s test device);
its own clock (`mtime`, never wraps), alarm (`mtimecmp`) and 16550 UART
behind the PLIC. These lanes never run `ports/esp` code: Espressif's QEMU
(the firmware lanes below) and the boards (step 10) do.

* The memory map (`ports/qemu-esp/memory.x`): the firmware at the start
  of DRAM (the reset vector of `-bios none` jumps there), the program
  partition, 1 MiB of RAM, then the tether's emulated flash (QFLASH, 4
  MiB at offset 8 MiB). The tether lanes back all of DRAM with the flash
  file; `tools/lib/qemu-tether.bash` zeroes all but QFLASH before every
  boot, as a power-on clears SRAM (a reset keeps it, the safe-boot word
  included).
* The suite firmware keeps the M33 suite firmware's 512 KiB (its 320 KiB
  GC and 80 KiB Rust heaps), so instruction counts compare with the
  M33's; an 8 KiB guard sits between the statics and the stack.
* The tether firmware runs with the board definition's settings
  (`esp32c6-devkitc`, `esp32c3-rust`: `max_depth` 32, a 6 KiB stack
  margin, 16 KiB RAM images) and its carve (`build.rs`,
  `layout-tether.x`, with `esp_logic::boards::STATIC_ALLOWANCE` of
  statics): the GC heap (C6 344,064 B, C3 212,992 B), the 8 KiB guard,
  the stack (56 KiB plus the guard's rounding at the chip's stack top:
  58,896 and 58,368 B), and a 64 KiB Rust heap as a static.
* The guard (both firmwares) is PMP entry 0, NAPOT, no access, locked,
  so machine-mode code that touches it takes a precise access fault:
  the stand-in for the boards' NAPOT debug trigger (ADR 0018 D9), which
  upstream QEMU does not model. The trap entry moves the stack pointer
  to the stack's top before the report (`Bail out! trap: stack
  overflow`). Check 20's deliberate overflow ends there; the software
  floor (the standalone REPL's stack check, ADR 0012) is check 17's.
* The RAM-placement check: RISC-V has no linker thunks, so
  `tools/lib/runner.bash` (riscv_ram_targets) disassembles the functions
  between `__sdata` and `__edata` with llvm-objdump (the Rust
  toolchain's llvm-tools), by address range, and lists the calls and
  jumps that leave RAM; they are checked against
  `ports/qemu/ram-func-allow.txt` plus `ports/qemu-esp/ram-func-allow.txt`
  (`memcpy`).

Measured on 2026-12-04 (M9 step 4): every lane passes the 98 tier-1
programs and the 20 tether checks; the suite firmware's flash 436,904 B
(rv32imac) and 436,928 B (rv32imc) against the M33's 365,836, the loop
in RAM 14,960 B calling 77 flash functions (the M33's: 14,366 B, 76
thunks): the callees of ports/qemu's list but two of its optional ones,
plus `memcpy`; the tether
firmware 827,308 B. GC heap free after boot 277,648 B (C6) and
148,592 B (C3); idle Rust heap 12,971 B on both (the Thumb figure
12,973: `RUST_HEAP_IDLE` holds); the deepest compile at `max_depth` 32
34,525 B on both (the M33's 35,333), the tethered run path 16,244 B. On
the C3's split `t/qemu/gc-churn.raku`, `t/spec/big-strings.raku`,
`t/spec/recursion.raku` and `t/spec/limits.raku` are skipped by their
`gc-free` tags.

## Tier 1: the ESP firmware lanes (M9 step 7)

In the esp shell (`nix develop .#esp`: Espressif's QEMU
`esp_develop_9.2.2_20261109` as `$MICRORAKU_ESP_QEMU`, and the esp
toolchain), `just test-qemu` ends with `tools/test-qemu-esp`: the real
`ports/esp` firmware of the two QEMU board definitions on Espressif's
machines (ADR 0018 D12), each driven by the whole tier-2 runner. In the
default shell it prints one line, `1..0 # SKIP test-qemu-esp: no
Espressif QEMU ...`, and passes; `MICRORAKU_REQUIRE_ESP=1` makes a
missing QEMU (or, for the S3, a missing esp toolchain) a bail-out.

| Lane | Machine | Firmware | Runs |
| --- | --- | --- | --- |
| `esp32c3` | `qemu-system-riscv32 -M esp32c3 -icount 3` | `esp32c3-qemu` (stable Rust) | `tools/run-hw`: 119 tests |
| `esp32s3` | `qemu-system-xtensa -M esp32s3 -m 8M -global ssi_psram.is_octal=true` | `esp32s3-qemu` (esp toolchain) | `tools/run-hw`: 119 tests |
| `esp32s3 psram` | the same | its `gc-psram` build | the GC heap is all of PSRAM; the `gc-free` programs and blink |

* **How a lane runs.** `tools/test-qemu-esp LANE` builds the host tool
  and the firmware (`tools/build-esp`: its post-link checks and app
  image), then runs `tools/run-hw ELF` with runner `none`,
  `MICRORAKU_HW_PORT=tcp:127.0.0.1:PORT` (QEMU's `-serial
  tcp:…,server=on,wait=off`: UART0, the QEMU boards' console) and
  `MICRORAKU_HW_FLASH_HOOK`, run-hw's way to "flash" a simulated board:
  `tools/test-qemu-esp --flash STATE ELF` stops QEMU, writes the ELF's
  merged image (`espflash save-image --merge`, the board's partition
  table at `0x8000`, the plan's flash size: 4 MB for the C3, 8 MB for the
  S3) over the flash file's firmware region only, so the program store
  survives as on a board, and starts QEMU again on that file (`-drive
  if=mtd`). The run starts with an erased store; the machine's own
  runners.local.toml is not read (its real boards are not this run's).
  Settings: runners.toml `[qemu.esp32c3]`, `[qemu.esp32s3]` (`icount`,
  `timeout`).
* **What run-hw does there.** Everything it does on a board but the
  console's modem lines (test 9: a TCP port is no tty): the RAM figures
  (`[ram]`, the after-boot keys of both QEMU boards included), the
  standalone REPL on UART0 (the transcripts typed and pasted, the
  50-line programs, Ctrl-C, over-long lines, out of memory while
  compiling: the plain-console tests open a `tcp:` port as bash's
  `/dev/tcp`), `-e` and the install of `examples/blink.raku`, the tier-1
  programs against the host, the tethered REPL, packages with an
  installed program's autorun, constant tables installed, and the
  deliberate overflow (the `test-commands` firmware through the hook):
  on the S3 DBREAK0 stops it ("restarted after a stack overflow");
  Espressif's `esp32c3` has no guard that can (two triggers, no NAPOT
  match, no ASSIST_DEBUG: `xtask board`'s `overflow_guard none`), so the
  test is skipped there. The deliberate hang (test 11) is skipped on
  both (`emulated yes`): told to hang, the S3 lane's board had not been
  reset by the RTC watchdog 70 s later (2026-12-04), so Espressif's QEMU
  is taken not to model that reset; its firmware is flashed back all
  the same. Output the board prints while no client is
  connected is lost (QEMU's socket), so after an install the runner
  resets a `tcp:` board by typing `:reset` on its open console, not with
  `--reset`.
* **Emulated boards** (`xtask board`'s `emulated yes`): Espressif's
  machines model no pad (`GPIO_IN` reads 0 whatever a pin drives or its
  pull) and keep no real time, so run-hw skips `t/hw/*.raku` there (not
  by tag) and the programs tagged `# requires: pads`. Both QEMU boards
  have an `LED` (C3 GPIO7, S3 GPIO21: a plain output, nothing reads it),
  so blink and the packages test run; the files that end with the LED
  off read the same from an unmodelled pad. Their expected skips are in
  `boards/esp32c3-qemu/expected-skips.txt` and
  `boards/esp32s3-qemu/expected-skips.txt` (18 files each).
* **The `gc-psram` lane** is not a whole run-hw: in step 7
  `t/qemu/freelist-link-wrap.raku`'s ballast of the whole 8 MiB heap was
  one VM step of about 14 s, past the tether's 9 s for a reply, and
  run-hw's `1;` flood did not exhaust the build's 209 KiB Rust heap.
  Since M9 step 10 both are fixed (`'x' x N` copies by doubling, about
  1 s for that program on this lane, run by hand; run-hw floods nested
  blocks on such a heap), but the lane has not been widened. It checks `--info` (`heap-bytes` 8,388,608) and runs, against the
  host, the default set's programs whose `gc-free` the internal build
  does not have, and `examples/blink.raku`.
* **No Xtensa core lane.** ADR 0018 D12's `-M sim -cpu esp32s3` lane
  (the VM-core suite with the S3 split) does not exist: the machine runs
  code (it starts at the core's reset vector `0x5000_0000`, not the ELF's
  entry, and `simcall` semihosting writes and exits), but a port needs
  our own Xtensa assembly (`simcall`, the reset entry, the window
  vectors), which needs `asm_experimental_arch` in a crate of ours (ADR
  0018 D1 allows no `#![feature]` there). The `esp32s3` firmware lane
  carries the S3's compiler check: the same tier-1 programs through the
  tether, on the real firmware.
* Measured on 2026-12-04 (M9 step 7): see ADR 0018's "Step 7" note
  (times, the firmware's compile stack peaks, the after-boot `[ram]`
  keys).

**Requirement tags.** A program or transcript declares what the device
must have in its leading comment lines: `# requires: chip rp2350` (the
register map; the host and QEMU are `rp2350`; `chip rp2350|rp2040` names
alternatives), `# requires: gc-free N`
(GC heap bytes free after boot, `INFO` `heap-free-boot`), `# requires:
max-depth N` (the board compiler's `max_depth`, matched exactly: the
transcripts print it), `# requires: pads` (no value, programs only:
the program reads back what a pin drives or its pull sets; every board
and simulated board has that but Espressif's QEMU, whose board
definitions say `emulated`), `# requires: led` (no value: the program or
transcript opens the board's `LED` pin by name; the host, the QEMU
boards and the playground have one, and so does every board but those
whose definition says `led none` (`xtask board`), the Nesso N1, whose
green LED is behind an I/O expander; tools/run-hw learns it from that
key, `--repl-transcripts` cannot (`:info` does not say, so the
transcripts tagged `led` are tagged by chip too); on such a board
run-hw's test 6 installs a counter instead of examples/blink.raku and
the packages test's package blinks `TEST0`); several may share a line, comma-separated. The
runners skip what a device does not meet, with the reason (`# SKIP needs
gc-free 177000, this board has 79296`), and count the skips: `xtask spec`
(the host: `rp2350`, `max_depth` 48), `tools/run-qemu` (`rp2350`; every
lane keeps the M33's 320 KiB GC heap), `tools/test-qemu-tether` check 4
and `--repl-transcripts` (the board's `:info`: `heap-free-boot`,
`repl-max-depth`), `tools/run-hw` (the board definition's chip, `--info`).
A malformed or unknown tag is a failure. The `gc-free` values are each
program's need on the host (the smallest `--heap-limit` that gives the
same output, less the 59,984 B the host's VM boots with), rounded up to
a thousand.

**Image versioning (ADR 0014 D7), tier 0.** `bytecode::meta` (the
`?abi`/`?mmio` text), `compiler` (`?abi` only in program images compiled
with `CompileOptions::abi`, `?mmio` only with MMIO and a known chip),
`vm-core` (a failed link's note names both halves, `LoadError::render_for`;
an image without `?abi`, or compiled for this VM, gets none; `?mmio` refused
on another chip), `port_common::proto` (`HELLO` with and without the
appended `chip` and `repl`, and M7's `max_ram_image`, in both directions), `tether` (mismatch
messages by direction; `crates/tether/tests/e2e.rs`
`abi_and_mmio_metadata_on_a_board`: a program compiled for other builtins
installs, autoruns and gets the banner line and `installed-abi`, a failed
link and a wrong-chip MMIO image are refused with their messages, and a
fake board of protocol 7 or 0 gets "update microraku" or "flash the
firmware"). `t/spec/board-names.raku` checks `Board::name()`,
`Board::chip()` and `Pin.new('LED')` on the host and QEMU;
`t/spec/num-edges.raku` the Num edge cases every board must get right
(ADR 0014 D4); `t/hw/num-rom.raku` (`# requires: chip rp2040`) the RP2040
boot ROM's arithmetic, on a Pico 1 only.

**The deliberate overflow** (check 20, group `overflow`): `microraku
--board PORT --test-overflow` sends the test request `TEST`
(board-runtime's `test-commands` feature, on in the QEMU firmware only),
which recurses with 1 KiB frames until the stack limit faults; the
HardFault handler records the fault for safe boot (a word in `.uninit`,
which QEMU keeps through `SYSRESETREQ`) and resets, and the next boot's
board name says `(restarted after a fault)`; a requested reset clears it.
Tier 2 does the same on every board (`tools/run-hw` check 10: it builds
and flashes a `test-commands` firmware of the board's port for checks
10 and 11, then flashes the run's own firmware back): on the Pico 2 MSPLIM makes it a
recorded fault; on an RP2040 board (a Pico, a Nano RP2040 Connect) the
HardFault handler finds the thread stack's pointer at its MPU guard,
records a stack overflow and resets, and the board must say
`(restarted after a stack overflow)`, about 1 s after the request on
the Nano (ADR 0014, "M6 status notes", step 7 on an RP2040). The
`(likely)` form is only the fallback for an overflow that locks the
core up (the stack paint read after a watchdog reset); the watchdog's
period (RP2040-E1) is not measured by this check.

**The deliberate hang** (`tools/run-hw` check 11, on check 10's
`test-commands` firmware; tier 2 only): `microraku --board PORT
--test-hang` sends `TEST` with `proto::test::HANG`; the board replies,
then its main loop spins without feeding the watchdog (interrupts still
run; the ports feed it only before a slice and while they sleep). The
watchdog must reset the board one period later (`xtask board`'s
`watchdog_ms`, `port_common::safeboot::WATCHDOG_US`: 8 s on every board,
on the RP2040 through its doubled `LOAD`, erratum RP2040-E1, which no
other check reaches since the HardFault handler catches the overflow;
the RTC watchdog on the ESP boards) and the next boot say `(restarted
after a hang: watchdog)`. The reset must come no sooner than 3/4 of
the period after the request and no later than the period and 4 s; its
time is when the console left USB (a chip reset takes every real
board's USB away: the Nano RP2040 Connect at about 8.0 s, the Nesso N1
at 8,073 ms, 2026-12-04), else when `--info` answered again. The board
then has up to 30 s more to answer (an ESP board takes about 10 s from
a reset to its first answer) and must name the hang:
`# watchdog-reset-ms`, the metric `hw.<board>.watchdog_reset_ms` (no
budget). The client sends
the request at most three times, 1 s apart, so no copy reaches the board
after its reset. Skipped where check 10 is, and on an emulated board
(Espressif's QEMU resets on no watchdog). Tier 0 has the request's
half without a watchdog: `ports/common/runtime/tests/test_commands.rs`
(board-runtime with `sim` and `test-commands`, the justfile's `unit`:
the reply comes first, then the board never answers again; an unknown
code is `BAD_REQUEST`) and `crates/tether/tests/e2e.rs` (a firmware
without `test-commands` refuses both requests with "flash the firmware";
the hang request goes at most three times). The QEMU tether boards have
no watchdog: `tools/test-qemu-tether` never sends it.

## The standalone REPL (M4)

ADR 0012 puts the compiler on the board; every REPL must print the same
session for the same input. The shared transcripts are `t/repl/*.txt`
(format: `crates/tether/src/transcript.rs`): a `#` header with what the
file shows and `# targets:` (`host`, `board`, `tethered`, and `console`:
the plain console of a tethered-only board, ADR 0014 D3), then the session
exactly as a terminal shows it, input after its `> `/`* ` prompt; `> ^C`,
`> ^D` and a bare `^C` are control keys (board only). `# installed: NAME`
(or `none`) ties a board transcript to the board's installed program
(`:run`): a board with another one skips it (`# SKIP`), and the simulator,
which has none, runs only those for `none`. The simulator's clock is
virtual (a `sleep` ends at once), so a transcript must not depend on real
time; what does is checked by `tools/run-hw` (check 5 below). The
playground's console runs every board transcript in the gate too
(`just wasm-spec`), in real time (see "The browser playground" above).

| Tier | Where | What |
| --- | --- | --- |
| 0 | `crates/port-host/tests/repl.rs` | every transcript on the host REPL (`microraku --repl-echo < input`, both streams in one file), on the board runtime's plain console in the simulator (typed line by line, and pasted in one write when it fits the board's 2 KiB type-ahead), and on the tethered REPL (`session::repl_with`, echo on); `MICRORAKU_REPL_SHOW=1` prints what each printed, to write a new transcript |
| 0 | `crates/tether/tests/board_oom.rs` | its own binary whose global allocator is the board's `GuardedHeap` around the system allocator: nine 2 KiB flood generators (statements, method calls, list elements, closures, arrays, interpolation, regex atoms, subs, modifiers) at 160 down to 10 KiB of free heap: never an abort, the out-of-memory message, nothing left on the heap after a repeated failure, the session goes on; the stack guard (nesting with no depth limit until the simulator's stack floor); and 20 `:new` cycles with a `use` and a class leave the heap as it was (a closed session leaked its REPL state until the Pico 2 showed it) |
| 0 | unit tests | the line editor (`port_common::line`: history, escapes, UTF-8 erase, Ctrl keys, overflow), the console (type-ahead and its replay, Ctrl-C while held, long lines, plain output waiting instead of dropping, an overflowing paste never joining lines, discarding the rest of a paste until the link is quiet, a new terminal starting with clean input, a takeover mid-line), commands and bare words, `parser` (`Nesting too deep` never incomplete, the abort hook), `compiler` (`Globals`, `imports`, the abort hook), e2e (`INFO` fits one reply; a host tool taking over a half-typed input, and from compile-time code (`BEGIN { loop { } }`); pastes over the line and input limits run none of their rest); `port-host/tests/repl.rs` refuses an empty transcript |
| 0 | `crates/port-host/tests/repl.rs`, `board_repl_with_the_picos_limits_prints_the_transcripts` | the board transcripts once more on a simulated board with the Pico's REPL and image limits (`rp2_logic::boards::PICO`: `max_depth` 20): the `-d20` variants run there, `limits.txt`/`nesting.txt` (`# requires: max-depth 32`) on the default board |
| 0 | `ports/common/runtime/tests/console.rs` (the justfile's `unit`: board-runtime built without `standalone-repl`, with the host's prelude blob in `MICRORAKU_PRELUDE_BLOB`) | the `console` transcripts (`tethered-only.txt`: typed Raku refused with one line, the tethered `:help`, `:run`; `run-none.txt`) on the tethered-only simulator, its banner, and `HELLO`/`INFO` saying `repl` tethered-only and the chip. On a board, `--repl-transcripts` runs the `console` transcripts instead of the `board` ones when `:info` says `repl: tethered-only` |
| 1 | `tools/test-qemu-tether`, group `repl` (checks 16-19), on both lanes | the board transcripts over the QEMU board's UART (`microraku --board PORT --repl-transcripts`), typed and pasted, those whose `# requires:` the board does not meet skipped and counted; the nesting transcript at the board's `max_depth` (32, or 20 on the v6m lane: `nesting-d20.txt`) with the stack peak, which must leave 8 KiB (the board's 2 KiB stack margin on the v6m lane) unused; a session filled to its limit, a 1 KiB class near it, a 2 KiB flood three times (the heap must not grow after the second); a `constant` far larger than the Rust heap refused, a large `note` cut and a large `say` streamed (200 KB/100 KB, or 70 KB/60 KB on the Pico's split), none a reset; Ctrl-C of the installed program and the REPL in its VM; framed mode afterwards. The board runs with `-icount shift=0` (`tether_qemu_extra`; until the M4 review it never reached QEMU and the figure was host nanoseconds), so `:info`'s `repl-compile-ns` is an instruction count: `# icount repl-compile` (typed runs of the transcripts without control keys, and without `programs*.txt`, ADR 0014's 50-line programs, which run in the second pass only) and `# icount repl-stack-peak` feed `budgets.toml [qemu]`. `MICRORAKU_QEMU_TETHER_GROUPS=repl` runs only this group (about 5 s) |
| 1 | `tools/test-qemu-esp` (the esp shell's `just test-qemu`, ADR 0018 step 7) | `tools/run-hw`'s checks 3-6 below on the real `esp32c3-qemu` and `esp32s3-qemu` firmware on Espressif's QEMU, over UART0 on a TCP port (the plain console opened as `/dev/tcp`), with the expected skips of `boards/<board>/expected-skips.txt`; their `hw.<board>.*` figures printed, not budgeted |
| 2 | `tools/run-hw` checks 3-6 (2 is the `[ram]` check), before the programs (so every tethered run after them also shows framed mode working after REPL use; about 9 s) | 3: every board transcript over the Pico 2's USB CDC console (`microraku --board PORT --repl-transcripts t/repl/*.txt`), typed and pasted; `run-blink.txt` when `examples/blink.raku` is installed (`:run`, Ctrl-C in its react, the REPL in its VM with a working `$led`), `run-none.txt` on a board without a program (check 6 runs it with blink uninstalled for the moment). `t/repl/programs*.txt` (ADR 0014's 50-line programs and dense class) run apart from the others, as check 4, after the statistics are taken, on a board reset for them: their stack peak is `hw.<board>.programs_stack_peak_bytes` (the 50-line programs' headroom), the rest printed, not budgeted. Check 3's timings and the board's `:info` become `[hw.<board>]` metrics: `repl_line_us_median`/`_max` (Enter to the next prompt, USB included, typed Raku lines of passing transcripts), `repl_compile_us_max` (compiles that ran no compile-time code), `repl_const_compile_us_max` (those that did: a constant computed while the line compiles, ADR 0016), `repl_stack_peak_bytes`, `repl_heap_peak_bytes`, `repl_rust_heap_peak_bytes`; each skipped transcript is listed with its reason. 5: what needs a real board, on the console driven from bash (`stty raw`): Ctrl-C of `sleep 30`, a 300-byte line refused, typed and inside a pasted sub (the paste's rest is discarded, none of it runs), a 2 KiB flood three times (out of memory while compiling, the Rust heap the same after the third as after the second, the session goes on; the REPL's input limit is 2 KiB, so on a Rust heap above the Pico 2's 128 KiB, a `gc-psram` build's, the flood is nested blocks, `{{1}};`, about twice the heap per byte of `1;` statements), constants of 1,000-19,000 bytes (refused or compiled, never a reset; only a board with less than 32 KiB of REPL session room may fill its session with them). 6: `microraku --board -e` and `--install` after REPL use (`blink.raku` re-installed when it is the installed program, installed and uninstalled on a board without one; another program is left alone), with `t/repl/run-none.txt` run in between while nothing is installed. On a tethered-only firmware (`--info` repl: tethered-only, `MICRORAKU_HW_SIZE_PROFILE=tethered` or a board whose default profile is tethered) 3 runs the `console` transcripts and 4 and 5 are skipped: there is no compiler on the board |

`repl-compile` is not exactly reproducible and grows with the host's
load (118.6M-126.0M alone, 129.5M-136.8M with four boards at once, 166.6M
inside the parallel `just test-qemu`, 2026-12-03): some real time leaks
into the measured window, cause not found yet. `xtask budgets` runs the
group alone; the budget has a wide margin (see budgets.toml).
