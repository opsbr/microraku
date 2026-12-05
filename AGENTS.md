# AGENTS.md — instructions for coding agents

This is the single source of agent instructions (`CLAUDE.md` only points here).
The design lives in `docs/design.md`; decisions live in `docs/adr/`. The
language scope lives in `PROFILE.md`.

## Environment

- Reference environment: `nix develop` (flake at the repo root). Everything also
  works with rustup + tools on PATH. Never hard-code `/nix/store` paths.
- If `cargo` is not on PATH, prefix commands with `nix develop --command`.
- Rust toolchain is pinned in `rust-toolchain.toml` (stable Rust 1.95.0, ADR
  0018 D1; no nightly features in the root workspace).
- The ESP32-S3 needs Espressif's esp toolchain 1.97.0.0 (ADR 0018 D1): `nix
  develop .#esp` is the default shell plus `MICRORAKU_ESP_TOOLCHAIN` and
  `MICRORAKU_ESP_QEMU` (Espressif's QEMU), both by path, never on PATH
  (`nix/esp.nix`); with rustup, espup's `esp` toolchain at that version.
  `tools/esp-cargo` runs it; without it `just check` prints one skip line
  for its Xtensa line (`MICRORAKU_REQUIRE_ESP=1` makes that a failure).

## Entry commands

```
just check        # cargo check: host + every core crate for the embedded targets and wasm32 (+ ports/wasm, the RISC-V ESP firmware; the Xtensa line, shared crates and every S3 firmware, in the esp shell)
just test-host    # tier 0: unit tests + spec tests + fudged roast subset + difftests (+ spec and difftests in the image-object stress mode) + the playground's spec/transcripts + tools/run-hw's board selection without a board
just test-qemu    # tier 1: VM core on Cortex-M33 (QEMU mps2-an505), size and icount; then as thumbv6m code with the Pico's split; then as rv32imac/rv32imc code with the C6's/C3's split (QEMU virt); in the esp shell the real ESP firmware of the QEMU boards on Espressif's QEMU through tools/run-hw (tools/test-qemu-esp; elsewhere one skip line)
just test-hw      # tier 2: real boards, a Pico 2, a Pico or a Nano RP2040 Connect (an RP2040 in BOOTSEL must be named: MICRORAKU_HW_BOARDS or a table); ESP boards by MAC with espflash (per-board locks, runs serially)
just firmware B   # an rp2 firmware without a board: ELF, UF2, size report (B = a board of `xtask board --port rp2`; then full|tethered)
just firmware-esp B  # an ESP firmware without a board: ELF, post-link checks, app image and its fit (B = a board of `xtask board --port esp`, an S3 board only in the esp shell; then full|tethered|psram)
just test-wasm    # the browser playground: its wasm (size, paths), t/spec, transcripts, examples, real time, web/'s Worker under node
just playground   # the browser playground as a static site in target/playground/ (build only)
just playground-serve  # serve target/playground/ on http://127.0.0.1:8000/
just budgets      # measure ratchet metrics and print the diff against budgets.toml and boards/*/budgets.toml (--ratchet writes improvements and new keys back)
just gate         # check + test-host; what every harness hook calls
```

Clear type errors with `just check` first, then run only the tests related to
your change (`cargo test -p <crate>`, `just spec <file>`), then `just gate`
before you stop.

## Crate layout and dependency rules

| Crate | Role | May depend on |
| --- | --- | --- |
| `bytecode` | ISA, image format, constant tables, verifier | — |
| `parser` | Pratt parser for the Raku subset → AST | — |
| `compiler` | AST → bytecode; defines the `Evaluator` trait | `parser`, `bytecode` |
| `gc` | Heap, allocator, mark-and-sweep, root stack | — |
| `hal` | Synchronous HAL traits, event types, `Console`, ISR event ring | `critical-section` |
| `vm-core` | Values, interpreter loop, dispatch, coroutines, scheduler | `bytecode`, `gc`, `hal` |
| `builtins` | Builtin types/methods written in Rust | `vm-core`, `hal` |
| `prelude` | Builtins written in Raku (`.raku`), embedded as text | — |
| `hal-fake` | Host HAL with virtual clock and event scripts (std) | `hal` |
| `dist` | Distribution identities, versions and their matching, `microraku.lock`, the project root and cache layout, SHA-1/SHA-256: the interface between the compiler and `pkg` (std, host only, ADR 0013) | — |
| `pkg` | `microraku pkg`: the zef index, trust, resolution, curl and tar subprocesses, safe extraction, JSON, test fixtures (std, host only, ADR 0013, `docs/packages.md`) | `dist` |
| `modules` | Modules on the host (ADR 0013): finding module sources (`use lib`, `-I`, the project's `lib/`, `microraku.lock` packages), the parser's `use` hook, linking a program and its modules into one image (std) | `parser`, `compiler`, `bytecode`, `dist` |
| `port-host` | Host CLI + REPL; injects the VM as the `Evaluator` (std) | all of the above, and `rp2-logic` (the chips `--compile --chip` knows); in its tests `esp-logic` (the ESP boards' REPL limits on the simulated board) |
| `tether` | Host client of the tethered protocol: `microraku --board`, the REPL transcripts (`t/repl`) and their board driver, the compile-time VM of tethered compiles (ADR 0016 D8), the serial port's modem lines (both in one `TIOCMSET`, a hand-declared `ioctl`), `--hard-reset` and `--board auto`'s `HELLO` probe of ESP boards (`303a:1001` from sysfs; ADR 0018 D5) (std) | `bytecode`, `parser`, `compiler`, `vm-core`, `builtins`, `prelude`, `port-common`, `modules`, `hal`, `hal-fake` |
| `vm-capi` | C ABI for C-based ports | `vm-core`, `builtins`, `hal` |
| `xtask` | Dev tooling: fudge, difftest, budgets, UF2, the package fixture registry, the board definitions of both firmware ports for the shell tools (`xtask board [--port rp2\|esp]`) and the firmware builds of `just check` and `xtask budgets` derived from them (`xtask board --builds gate\|budgets`), a firmware's `[ram]` figures (`xtask ram`), an ESP board's USB reset (`xtask usb-reset MAC`), the playground's wasm build, `test-wasm` and site (`xtask playground`) (std) | anything (`rp2-logic`, `esp-logic` by path) |
| `ports/*` | Separate workspaces (target config, linker scripts) | core crates by path; `ports/qemu` also `port-common`, `board-runtime` and `rp2-logic` (the Pico's split for its v6m lane), `ports/rp2` also `port-common`, `board-runtime` and `rp2-logic`, `ports/wasm` also `hal-fake`, `port-common` and `board-runtime`, `ports/esp` also `port-common`, `board-runtime`, `esp-logic` and `rp2-logic` (its chip-free timer table, edge budget and byte rings), `ports/qemu-esp` also `port-common`, `board-runtime`, `rp2-logic` and `esp-logic` (and `ports/qemu`'s machine-neutral source files) |
| `port-common` (`ports/common`) | Shared board code: tether protocol, flash layout, program store, prelude blob, test runners, the run-time half of a board definition (`board`: limits, LED, named pins with `TEST0`/`TEST1`, the Rust-heap contract) and the safe-boot policy (`safeboot`, ADR 0018 D3) (`no_std`) | — |
| `board-runtime` (`ports/common/runtime`) | The board runtime both firmware ports run: VM lifecycle, console (with the drop policy for transports that cannot sense the host, `txdrain`) and standalone REPL (compiles on the board, ADR 0012; the default-on feature `standalone-repl`, without which a board is tethered-only, ADR 0014), tether server, installs, whole programs compiled on the board (`run_source`, `install_source`: the browser playground's editor, ADR 0017 D1), the guarded Rust heap (`no_std` + `alloc`) | `port-common`, `bytecode`, `gc`, `hal`, `vm-core`, `builtins`, `parser` and `compiler` (with `standalone-repl`) |
| `microraku-rp2` (`ports/rp2`) | The rp2 firmware (ADR 0014): one port for the RP2040 and the RP2350; a build selects one board of `xtask board --port rp2` (its feature `board-<name>`) and its chip's target, `--no-default-features` is the tethered profile | `board-runtime`, `port-common`, `rp2-logic`, Embassy |
| `rp2-logic` (`ports/rp2/logic`) | The rp2 firmware's decisions, host-tested (`no_std`): HAL semantics, both chips' tables (MMIO allow-lists, watchdog), the board definitions (one file in `boards/` per board of `xtask board --port rp2`: link time and USB, over `port_common::board`), the RP2 reset reasons for `port_common::safeboot`, the RP2040's MPU guards, boot-ROM double operand checks and stack-paint classification | `hal`, `port-common` |
| `microraku-esp` (`ports/esp`) | The ESP firmware (ADR 0018): one port for the ESP32-C6, the ESP32-C3 (both RISC-V, the repo's stable Rust) and the ESP32-S3 (Xtensa, Espressif's esp toolchain with `-Zbuild-std` through `tools/esp-cargo`, step 6); a build selects one board of `xtask board --port esp` (its feature `board-<name>`) and its chip's target, on the S3 optionally `gc-psram` (the GC heap in PSRAM); no `rust-toolchain.toml`, no rustflags (`.cargo/config.toml` holds the esp-config keys). The board runtime on esp-hal: USB-Serial-JTAG console with the drop policy (UART0 on the QEMU boards), flash through esp-storage with the program partition's MMU map, page refresh and cache invalidation after writes and the XIP CRC check, the partition-table check, the GC heap carved at boot with its guard (`src/chip/`: debug trigger 2 and the SP monitor on RISC-V, DBREAK0 and the region monitor on the S3), watchdog, crash record, safe boot and the panic path, pins and edges, the WS2812 `LED`, MMIO, the prelude inside the app image, its own `rom-functions.x` (compiler-builtins' float helpers, ADR 0018 D8); the S3 boards on the 8 MiB flash plan (`partitions-8mb.csv`); built, linked and sized (`tools/build-esp`, `tools/check-esp-elf`), the QEMU boards run on Espressif's QEMU (tier 1's firmware lanes, `tools/test-qemu-esp`: the whole `tools/run-hw` with runner `none` and a flash hook); the S3 firmware passes `just test-hw` on two boards in the full, tethered and `gc-psram` builds (M9 step 10), the C6 firmware has run on one board, the C3 firmware on none yet (docs/board.md's board table says which). Its member `esp-core-check` (`ports/esp/core-check`, no code) puts the shared crates in one package for `just check`'s Xtensa line | `board-runtime`, `port-common`, `hal`, `vm-core`, `esp-logic`, `rp2-logic`, esp-hal 1.2.3 and its siblings (ADR 0018 D4), Embassy |
| `microraku-qemu-esp` (`ports/qemu-esp`) | Tier 1's RISC-V lanes (ADR 0018 D12): stand-ins for the ESP32-C6 and -C3 cores on upstream QEMU's `virt` (rv32imac, rv32imc with atomics trapped), as `ports/qemu` is for the M33: `ports/qemu`'s suite runner, simulated board, HAL, VM session and tether platform/flash/safe-boot/debug-channel modules (`#[path]`, compiled against its own `arch.rs`), with its own start-up and traps, `mtime` clock, `mtimecmp` alarm, RISC-V semihosting, PMP stack guard and 16550 UART; the tether board with the C6's or C3's board definition and carve; its `suite`/`prelude` members build `ports/qemu`'s data-only crates at its map. Never runs `ports/esp` code | `port-common`, `board-runtime`, `rp2-logic`, `esp-logic`, `embedded-alloc`, `critical-section` |
| `esp-logic` (`ports/esp/logic`) | The ESP firmware's decisions, host-tested (`no_std`): the three chips' tables (RAM, reclaimed region, mask-ROM and MMU windows, pins, reset reasons for `port_common::safeboot`), the board definitions (one file in `boards/` per board of `xtask board --port esp`, the QEMU boards too, over `port_common::board`), the boot-time RAM carve, the program partition's MMU map, the ESP-IDF partition table of the flash plan and its boot check, the esp-config keys, the HAL pin semantics with the refused pins and the `LED` capability, which boards are emulated (no pads, no real time) and what stops a deliberate overflow, the MMIO allow-lists of the three chips, the stack backstop's values (RISC-V trigger, S3 DBREAK0 and region monitor), the crash record's check word | `hal`, `port-common` |
| `microraku-wasm` (`ports/wasm`) | The browser playground's port (ADR 0017): the board runtime with `hal-fake` as its HAL in a `wasm32-unknown-unknown` module with a hand-written C ABI (`mr_*` exports, two JS imports), static GC and flash regions, the guarded Rust heap, the board panel's duty; host-tested (`cargo test` there, in `just unit`). Its page is `web/` (plain JS modules, no build step, no third-party code; `just playground` builds the site, `docs/playground.md`) | the core crates, `hal-fake`, `port-common`, `board-runtime`, `critical-section` (std) |

Rules (enforced by `just check`):

- **Core crates** (`bytecode`, `parser`, `compiler`, `gc`, `hal`, `vm-core`,
  `builtins`, `prelude`) are `#![no_std]` + `alloc`. They must build for
  `thumbv8m.main-none-eabihf`, `thumbv6m-none-eabi` (the RP2040: no atomic
  read-modify-write, strict alignment), `riscv32imac-unknown-none-elf`,
  `riscv32imc-unknown-none-elf` (no atomic CAS) and `wasm32-unknown-unknown`
  (the browser playground, ADR 0017). `port-common` and
  `board-runtime` also build for `thumbv6m-none-eabi`, `board-runtime` with
  and without its `standalone-repl` feature, `ports/rp2` for both boards
  in both size profiles, `ports/wasm` for `wasm32-unknown-unknown`, and
  `ports/esp` for every RISC-V board (built and linked, then
  `tools/check-esp-elf`: the float helpers from compiler-builtins, RAM
  code's flash calls allow-listed, no RAM jump table in flash, no atomics
  on the C3; then the app image's fit, `tools/build-esp -q`). In the esp shell
  the core crates, `port-common` and `board-runtime` also build for
  `xtensa-esp32s3-none-elf` (from `ports/esp`, with `-Zbuild-std`: nightly
  flags only there, never in the root workspace), and so does `ports/esp`
  for every S3 board (the DevKitC also tethered and `gc-psram`), with the
  same post-link checks read from `.rwtext`'s literals and the fit.
- No nightly features, no target-specific `cfg`/attributes, no Embassy, defmt or
  chip HAL in core crates. Synchronisation uses `critical-section` /
  `portable-atomic`, never CAS from `core::sync::atomic`.
- `compiler` never depends on `vm-core` (compile-time evaluation goes through the
  `Evaluator` trait).
- No heavy proc-macros (serde, thiserror, ...) in core crates. Avoid derived
  `Debug` and `core::fmt` on hot or size-sensitive paths; `Debug` derives in
  test-only code or behind `cfg(test)` are fine.
- New dependency crates need an ADR (`docs/adr/`).
- Rust code never calls Raku code directly: builtins that need user code return
  a *call request* to the interpreter (see `docs/design.md`, "Coroutines").
- Any Rust code that holds a heap `Value` across an allocation must root it on
  the GC root stack (`docs/adr/0003-heap-layout-and-gc.md`).

## Language scope

Only features listed as In/Simplified in `PROFILE.md` are implemented. Adding a
feature outside the profile, changing the bytecode format, the value tag scheme
(`docs/adr/0002-value-representation.md`) or adding a dependency needs an ADR.

## Tests

- `t/spec/**/*.raku`: our own spec tests, TAP via the Raku-side `Test` module.
  Each file runs on `port-host`; all must pass.
- `t/repl/*.txt`: REPL transcripts; the host REPL (`microraku --repl-echo`),
  the board's standalone REPL and the tethered REPL must print each one byte
  for byte (`crates/port-host/tests/repl.rs`; `MICRORAKU_REPL_SHOW=1` prints
  what they printed, to write a new one), and so must the browser
  playground's console for every board transcript (`just wasm-spec`, in
  the gate, in real time). `# targets: console` ones are for
  the plain console of a tethered-only board (`ports/common/runtime/tests/console.rs`).

- Roast: fudged with `#?microraku skip|todo` directives (see `xtask fudge`);
  `roast-whitelist.txt` lists files that run after fudging. The passing count is
  a ratchet.
- Differential tests (`xtask difftest`): the same program on Rakudo (if
  installed) and on MicroRaku; normalised output must match, except entries in
  `known-divergences.txt`.
- `t/pkg/`: fixture packages for `microraku pkg`, turned into a registry by
  `pkg::fixture` (`xtask pkg-fixtures`). Package tests never use the network:
  `just` exports `MICRORAKU_PKG_OFFLINE=1`, and tests point
  `MICRORAKU_PKG_INDEX`/`MIRROR`/`CACHE` into a temporary directory.
- `wasm-skip.txt`: `t/spec` files the browser playground cannot run (no
  module files in the page), skipped by `just test-wasm` (ADR 0017 D9).
- `flaky-tests.txt`: tests whose failure never blocks the gate.
- Output is machine-readable (TAP/JSON) and short; on failure print only failing
  names and diffs.

## Gate and stop hook

`just gate` = `just check` + `just test-host`. Harness stop hooks call
`tools/stop-hook`, which runs the gate and blocks the stop on failure, except:
failures listed in `flaky-tests.txt` never block, and after 3 consecutive
blocked stops the agent stops anyway and writes `agent-blocked.md`.

## Adding a board

For a board on a chip that its port already supports (ADR 0024), start from
the files of the closest board on the same chip:

1. Copy its definition to `ports/<port>/logic/src/boards/<board>.rs` (`_`
   for `-` in the file name). Rename the `BoardDef` const to the board's
   name in capitals with `_` for `-`: each `build.rs` derives that name.
   Change the values, the doc comment with its sources, and the tests.
2. Add the registration lines, one each:
   - `ports/<port>/Cargo.toml`: `board-<board> = ["<chip>"]`, plus the
     boot2 feature on an RP2040.
   - `ports/<port>/logic/src/boards/mod.rs`: the `mod` line, the `pub use`
     line, and the const in `BOARDS`. On the ESP port it goes after the
     other boards of its chip and before that chip's QEMU board.
   - `docs/board.md`: a row in its port's board table, with the name
     linking to the board's README.
3. Write `boards/<board>/README.md`: what the board is, how it differs
   from the chip's other boards, its sources, and its status.
4. Run `just gate`. `xtask board --builds` lists every board, so the gate
   builds the new firmware and runs the new tests. It only type-checks an
   rp2 board's firmware, and it builds an S3 board's only in the esp shell.
5. Run `just budgets --skip cycle --skip roast --skip heap --skip qemu
   --skip wasm --ratchet`, which measures the firmware only. It creates
   `boards/<board>/budgets.toml` with the firmware's `[flash]` and `[ram]`
   keys. The other boards' flash sizes move with the checkout's path, so
   commit only the new board's file.
6. With the board attached, run `MICRORAKU_HW_BOARDS=<board> just test-hw`
   (docs/board.md, "Which boards"). Write the skips it expects by
   requirement tag to `boards/<board>/expected-skips.txt` (no file means
   no expected skips), and its `[hw.<board>]` and `[gc.<board>]` budgets
   to its `budgets.toml`.

No other file changes: a new board gets no cargo alias, and the build
lists come from `BOARDS`. The one exception is an rp2 board, which adds
its values to `t/spec/board-names.raku` before step 6. A new chip needs
an ADR.

## Parallel work

One git worktree per agent. Tier 0 and 1 may run in parallel; tier 2 takes a
per-board `flock` and runs serially. Do not edit files owned by another
in-flight task.

Firmware builds of different boards run at the same time. Each board builds
in its own target directory, `<port target>/board/<board>/`, under that
directory's `flock`, so two builds of one board wait for each other.
`MICRORAKU_TARGET_SPLIT=chip` or `port` shares a directory per chip or per
port instead, and `MICRORAKU_FW_JOBS` (default 2) sets how many ESP builds
`just check` and `xtask budgets` run at once (docs/testing.md, "Where
firmware is built"). A board's files are its own, so two board tasks never
edit the same one. The registration lines of "Adding a board" are the
exception: they are append-only, and a task may add one while another board
task is in flight. The rp2 port's `BOARDS` array is short enough that
rustfmt keeps it on one line, so a new rp2 board changes that line instead.
