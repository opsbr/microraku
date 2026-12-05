# ADR 0024: Per-board files and target directories

Status: accepted (2026-12-05; proposed 2026-12-04). Steps 0-6 of the plan
below are done. "Implementation notes", after the plan, says where the
implementation departs from the plan's text.

## Context

Every board commit edits the same shared files: `budgets.toml`,
`ports/esp/logic/src/boards.rs`, `docs/board.md`,
`t/hw/expected-skips.txt` and the justfile, and most also edit
`crates/xtask/src/{board,budgets}.rs` and `tools/run-hw`. Agents share
one checkout and, before step 1, one cargo target directory per port, so
two board tasks block each other on those files and on cargo's lock, and
two boards of one triple could copy each other's ELF after the build.
The goal: builds of different boards run at the same time, and adding a
board on an existing chip edits only files that board owns, plus a few
append-only registration lines.

## Decision

D1. Each board definition lives in `ports/<port>/logic/src/boards/<board>.rs`
with its own tests (including its MMIO reserved-pin checks);
`boards/mod.rs` holds the types, a chip base where a board would otherwise spread another, and `BOARDS` (ADR 0018
D2 order), and re-exports each const at its old path. Boards are still
selected by the `board-<name>` Cargo feature (ADR 0014 D1, ADR 0018 D3
unchanged).

D2. Each board's data lives in `boards/<board>/`: `budgets.toml` (its
`[flash]`/`[ram]` keys and `[hw.<board>…]`/`[gc.<board>…]` tables),
`expected-skips.txt` (the `BOARD FILE` lines of ADR 0014 D8),
`README.md`. The root `budgets.toml` keeps chip- and VM-level budgets. A
key belongs to exactly one file; xtask rejects duplicates and misplaced
keys, and the ratchet writes each key to its owner, creating a board's
file on its first ratchet.

D3. The firmware builds that `just check`, `tools/check-xtensa` and
`xtask budgets` run are `BOARDS` × default profile plus a chip-level
extras table in xtask (`xtask board --builds`).

D4. Firmware builds use one cargo target directory per board (`<port
target>/board/<board>`), and the build, the copy to
`microraku-<board>*.elf` and the post-link checks run under a per-board
`flock`. `MICRORAKU_TARGET_SPLIT=chip|port` and `MICRORAKU_FW_JOBS` are
the knobs. `board` is the default, from step 1's measurement
(`docs/testing.md`, "Where firmware is built"): warm `just check` 21.3 s
with `board`, 21.5 s with `chip`, 21.3 s with `port`; cold 124 s with
`board`, 113 s with `chip`; 3.3 GB for the four RISC-V board directories,
1.7 GB with `chip`.

D5. Registration lines (the Cargo feature, the `mod`/`pub use` lines and
`BOARDS` element, the `docs/board.md` row) are append-only, and a task
may add one while another board task is in flight. Adding a board on an
existing chip touches no other shared file.

## Rejected

- **Board selection by `MICRORAKU_FW_BOARD`.** It saves one `Cargo.toml` line per board. In exchange it changes ADR 0014 D1 and 0018 D3, breaks the cargo aliases and rust-analyzer, and puts the board outside cargo's unit hash.
- **A `build.rs` registry generator in the no_std logic crates.** It needs `#[path]` with absolute paths and puts a build script in crates that have none. The cost of not having it is two append-only lines per board.
- **Golden files for `xtask board`.**
- **Publishing builds to `target/firmware/`.** The build lock already fixes the race this was meant to fix.

## Plan

Each step lands as its own commit with `just gate` green. Moves stay
pure so `git log -M --follow` and `git blame -C` still trace them.

### Step 0. Sequencing and baselines (done)

The in-flight Nano RP2040 and Nesso N1 work landed in 8446850. The
baselines (`xtask board NAME` for every board, sorted `xtask budgets`
output, the test name lists of `esp-logic` and `rp2-logic`, the build set
of `just check` and `check-xtensa`) were recorded before step 1.

### Step 1. Per-board target dirs, build lock, one build path per port (done)

d92c2db: D4. `tools/build-rp2` and `tools/build-esp` are the only
firmware builds, each board builds in its own target directory under
its lock, and `xtask budgets` scans the `board/*` and `chip/*`
directories.

### Step 2. Build lists derived from `BOARDS`, parallel builds in `just check`
**Files:** `crates/xtask/src/board.rs`, `crates/xtask/src/main.rs`, `crates/xtask/src/budgets.rs`, `justfile`, `tools/check-xtensa`.

**`board.rs`**
- Add `builds(purpose)`: every board's default profile, plus `EXTRA_BUILDS`, a table keyed by reference board with each extra marked check-only or measured:
  - `pico`: tethered, and test-commands (check);
  - `pico2` and `nano-rp2040`: tethered (gate);
  - `esp32c3-rust`: tethered;
  - `esp32c6-devkitc`: test-commands (check);
  - `esp32s3-devkitc`: tethered, psram, and test-commands + `sp-monitor-probe` (check);
  - `esp32s3-qemu`: psram (budgets).
- Add the CLI `board --builds`, printing `BOARD PROFILE [check]` lines.

**`budgets.rs`**
- `build_rp2_firmwares`, `build_esp_firmwares` and `ESP_S3_FIRMWARES` become one loop over `builds(Budgets)`.
- Keys come from the existing `flash_key(elf_name(..))`, and the `esp_required()` gate stays.
- Builds run in parallel: threads over `runner::run_merged`, `-j` from `MICRORAKU_FW_JOBS`, default 2.

**`justfile` `check`**
- Build the host `microraku` once and export `MICRORAKU_BIN`.
- The rp2 gate entries stay `cargo check` in `ports/rp2/target`: they produce no ELF and no longer contend with `run-hw`.
- The ESP entries run as `xtask board --builds gate --port esp --toolchain stable | xargs -P "${MICRORAKU_FW_JOBS:-2}" -L1 tools/build-esp -q`. Every problem line names its board.

**`tools/check-xtensa`**
- Keeps the `esp-core-check` lines and replaces its `for build in` loop with `--builds gate --toolchain esp`.

**xtask tests**
- `lists_both_ports` becomes invariants: rp2 boards before esp boards, the count equals `rp2::BOARDS.len() + esp::BOARDS.len()`, names are unique, and `feature == "board-" + name`.
- One unit test pins today's gate and budgets sets once.

**Exit**
- `--builds gate` prints exactly the baseline set, and `--builds budgets` prints the 4 rp2, 5 RISC-V and 9 S3 tuples.
- `just check` passes, and its warm wall time is no worse than the baseline.
- `just budgets` reports the same keys.

### Step 3. Board definitions, one file per board
**Files:** `ports/esp/logic/src/boards/{mod.rs,*.rs}` (10 board files), `ports/esp/logic/src/mmio.rs`, `ports/rp2/logic/src/boards/{mod.rs,pico.rs,pico2.rs,nano_rp2040.rs}`, `ports/rp2/logic/src/mmio.rs`, `ports/rp2/build.rs`, `crates/xtask/src/board.rs`, `tools/run-hw`.

**Moving the definitions**
- Move each board's const, its `validate()` assert, and its tests:
  - `the_nesso`, `the_nano`, `the_papers3`;
  - the per-board rows of `the_adr_table`, `named_pins` and `reserved_pins`;
  - the board's `mmio_reserved` assertions from `mmio.rs`.
- `mmio.rs` keeps the chip-table tests, using each chip's reference board.

**Shared bases**
- Add per-chip bases so no board spreads another board: the Nesso spreads `C6_BASE`, not `ESP32C6_DEVKITC`.
- The V10 may keep `..super::esp32s3_devkitc::ESP32S3_DEVKITC`, since the V10 is by definition the DevKitC's variant.

**`BOARDS` and its tests**
- `BOARDS` becomes `&[BoardDef]` and keeps its order: ADR 0018 D2's chip order, with each chip's QEMU board last.
- Selection tests use `by_name(..)` instead of `&BOARDS[8]`.
- `ten_boards_by_name` becomes property checks:
  - names are unique;
  - the feature is `board-<name>`;
  - the order is chip order, with QEMU last;
  - no name equals another name plus `-tethered`, `-psram` or `-v…`.

**`ports/rp2/build.rs`**
- `board_rs` derives `konst = name.to_uppercase().replace('-', "_")`, as `ports/esp/build.rs:258` does, and drops the match.

**`bootsel_how`**
- `xtask board` gains a `bootsel_how` key. The rp2 `BoardDef` gets a field for the manual-BOOTSEL sentence (the Nano: "connect REC to GND and press RST").
- `run-hw`'s `bootsel_how` reads `board_value bootsel_how` instead of its `case`.

**Exit**
- `cargo test -p esp-logic` and `-p rp2-logic` list every baseline test name, moved but none deleted.
- `xtask board NAME` output is byte-identical to the baseline for every board (plus the new key).
- Every firmware's flash bytes are unchanged.
- `just check` (every `build.rs` still resolves `{esp,rp2}_logic::boards::KONST`), `just gate`, and `check-xtensa` in the esp shell all pass.

### Step 4. `boards/<board>/budgets.toml`
**Files:** `crates/xtask/src/main.rs`, `crates/xtask/src/budgets.rs`, `crates/xtask/src/hwlog.rs`, `tools/lib/runner.bash`, `tools/run-hw`, `tools/test-qemu-esp`, `budgets.toml`, `boards/*/budgets.toml`, `docs/testing.md`, and the comments in `t/hw/*.raku` that say "budgets.toml [hw.<board>]".

**Loading (`read_budgets`)**
- Parse `budgets.toml` and each `boards/*/budgets.toml` separately with the existing `toml::parse`.
- Merge them into one `Doc` in which every entry records its source file.
- **Fail** in three cases:
  - a key appears in two files;
  - a key in `boards/X/` whose owner is not X;
  - a `boards/X/` directory that names no board.

**Routing (`owner_of(key)`)**
- `flash.microraku_<b>[_…]_bytes` and `ram.<b>_…` resolve by the longest underscored prefix over `crate::board::all()`, for both ports.
- `hw.<b>[-tethered|-psram].*` and `gc.…` resolve by their table name with the suffix stripped.
- Any other key belongs to the root `budgets.toml`.
- `hwlog::board_of` and `unmeasured()` keep their current output.

**Ratchet**
- `ratchet` groups rows by owner file and runs `toml::set_value` on each file's text.
- A `NoBudget` key goes to its owner's file, which is created if it is missing.
- The roast ratchet still writes the root file.

**Shell**
- `budget_of` moves to `runner.bash`. It tries `toml_get_in boards/<board>/budgets.toml` first, then the root file.
- `test-qemu-esp:296` uses `budget_of ram.esp32s3_qemu_gc_free_after_boot_min`.

**Migrating the keys**
- A one-off script, not committed, moves each board's keys **with their comment blocks**.
- The root keeps `[roast]`, `[heap]`, `[qemu]`, `[wasm]`, `[cycle]`, `flash.vm_*`, `flash.microraku_qemu_*` and the `[ram]` header comment that explains the key meanings.

**Tier-0 test**
- A test calls `read_budgets(root)` on the checked-in tree, so a duplicate key across files fails the gate even though the bash readers would silently take the first one.

**Exit**
- Sorted `xtask budgets` rows equal the baseline, with and without `--hw-log` on a saved `run-hw` log.
- A temp-dir ratchet test writes an improved `ram` key into its board's file and a new board's key into a new `boards/<b>/budgets.toml`.
- `MICRORAKU_HW_DRY_RUN=1 tools/run-hw`, `tools/test-run-hw` and `just gate` pass.

### Step 5. `boards/<board>/expected-skips.txt`
**Files:** `boards/*/expected-skips.txt`, `t/hw/expected-skips.txt` (deleted; its format comment moves to `docs/testing.md`), `tools/run-hw`, `tools/test-run-hw`.

- Lines are moved verbatim, including the board column, so a line in the wrong file still works.
- `run-hw:2308` keeps its awk unchanged but reads `boards/$hw_board/expected-skips.txt`; a missing file means no expected skips.
- `test-run-hw` checks two things in every file:
  - the first field is the directory's name, plus `-tethered` or `-psram`;
  - every FILE it lists exists.

**Exit**
- For every board × {`''`, `-tethered`, `-psram`}, the awk output equals the old file's (a one-off diff loop).
- `tools/test-run-hw` passes.
- A `tools/test-qemu-esp` run for the `esp32c3-qemu` board (in the esp shell) reports the same skip count.

### Step 6. Docs and conventions
**Files:** `docs/board.md`, `boards/*/README.md`, `AGENTS.md`, `docs/testing.md`, the comments in `ports/{esp,rp2}/{Cargo.toml,build.rs,.cargo/config.toml}`, `docs/adr/0024-per-board-files.md`, and status notes in `docs/adr/0014-…` and `0018-…`.

**`docs/board.md`**
- The per-board sections move verbatim into `boards/<b>/README.md`: the Nano RP2040 Connect section, "Measured on a Pico 2", and each board's part of "ESP32 boards / Per chip".
- `docs/board.md` keeps the general workflow, one section per chip, and the board table with one row per board linking to its README.

**`AGENTS.md`**
- The `microraku-rp2`, `rp2-logic`, `microraku-esp` and `esp-logic` rows, and the `just firmware` and `firmware-esp` lines, say "a board of `xtask board --port rp2|esp`" instead of naming boards.
- Add an "Adding a board" checklist.
- Add a "Parallel work" note:
  - per-board build dirs, `MICRORAKU_TARGET_SPLIT` and `MICRORAKU_FW_JOBS`;
  - registration lines (the `Cargo.toml` feature, the `mod`/`pub use` lines, the `BOARDS` element, the `board.md` table row) are append-only and may be added while another task is in flight.

**Cargo comments and aliases**
- The comments in `Cargo.toml`, `build.rs` and `.cargo/config.toml` say "one of `boards::BOARDS`".
- Existing aliases stay; new boards get none.

**Exit**
- A dry-run fake board, copied from esp32c6-nesso on a throwaway branch, makes `git status` show only:
  - `boards/<fake>/`;
  - `ports/esp/logic/src/boards/<fake>.rs`;
  - 1 line in `ports/esp/Cargo.toml`;
  - 3 lines in `boards/mod.rs`;
  - 1 row in `docs/board.md`.
- That branch passes `just gate`, and its first `just budgets --ratchet` creates `boards/<fake>/budgets.toml`.

## Implementation notes

Where the implementation departs from the plan's text. The steps above
stay as planned.

- **Step 2.** `xtask board --builds` prints `BOARD PROFILE[+FEATURE...] [check]` lines, so an extra build's features are part of its profile (`full+test-commands`).
- **Step 2.** The rp2 lines of the gate are derived from `BOARDS` too, as `check` lines: `tools/build-rp2` and `tools/build-esp` take a trailing `check`, which runs `cargo check` without a prelude in the port's target directory.
- **Step 2.** Warm `just check` took 14.1 s with the default `MICRORAKU_FW_JOBS=2`, against 20.6 s before the step and 10.0 s with 4 jobs.
- **Step 3.** `C6_BASE`, private to `boards`, is the only chip base, because the Nesso N1 was the only board that spread another board.
- **Step 3.** The DevKitC V1.0 still spreads the DevKitC.
- **Step 3.** The property test has no `-v…` check: `esp32s3-devkitc-v10` is the DevKitC's name plus `-v10`, and step 4's longest-prefix routing tells their keys apart.
- **Step 3.** The rp2 port has no chip base: the Nano RP2040 Connect takes the Pico's `link` and spreads its `run` and `usb`.
- **Step 4.** The merged `Doc` records no source file per entry: every file is checked for keys it does not own, and that check also finds a key in two files, since one copy is always misplaced.
- **Step 4.** `budget_of` takes the board: `budget_of BOARD TABLE.KEY`.
- **Step 4.** `xtask budgets` does not sort its rows: they keep the files' order, the root's first and then each board's in `xtask board` order, and the step's baseline comparison sorted both sides.
- **Step 4.** The step landed as one commit, not as a pure move and then the code: the new loader alone fails the tier-0 load test on the old root file, and the moved keys alone leave the old `xtask budgets` and `budget_of` reading the root file only.
- **Step 5.** A board without expected skips has no `expected-skips.txt` (five of the thirteen boards), not an empty one.
- **Step 6.** `docs/board.md` has two board tables, one per port, and each gives every board of its port one row.
- **Step 6.** Five READMEs hold moved text (`pico2`, `nano-rp2040`, `esp32c6-nesso`, `esp32s3-papers3`, `esp32s3-nano`) and eight only the header every README opens with; in the moved text the Nano RP2040 Connect's heading became its README's title, and four lines that pointed "above", "below" or to a section of `docs/board.md` now name that file.
- **Step 6.** The chip bullets of `docs/board.md`'s "Per chip" no longer list their boards, since the board tables do.
- **Step 6.** `just budgets` passes its arguments to `xtask budgets`: it took none before, so the exit's `just budgets --ratchet` could not run.
- **Step 6.** `xtask board`'s `todays_build_lists` test compared the esp gate list whole, so a new C6 board failed it; it now keeps today's boards' lines of that list, as it already did for the other two.
- **Step 6.** An rp2 board changes the `BOARDS` line instead of adding one, since rustfmt keeps that array on one line.
- **Step 6.** The exit's ratchet ran on the firmware groups only (`--skip cycle --skip roast --skip heap --skip qemu --skip wasm`), and the checklist in `AGENTS.md` says to commit only the new board's file: every firmware image embeds the checkout's absolute source paths, so at another path the other boards' flash sizes move off their budgets, and the ratchet exits 1 and rewrites the ones that shrank.

## What stays shared, and why

- **One `board-<name>` line per board in `ports/<port>/Cargo.toml`.** Cargo accepts `--features` only for features declared in the manifest, and a build script cannot enable a dependency's chip feature. Keeping it also keeps ADR 0014 D1 and 0018 D3 intact.
- **`mod`/`pub use` lines and the `BOARDS` element in `boards/mod.rs`.** The order is ADR 0018 D2's documented chip order, and a generator would need a `build.rs` plus `#[path]` modules in no_std crates.
- **Chip-level tables:**
  - `chip.rs` and `mmio.rs` allow-lists;
  - the `Chip` enum, linker scripts and `ram-func-allow`;
  - `EXTRA_BUILDS`, which names reference boards only;
  - root `budgets.toml` sections (`[qemu]` lanes, `vm_*`, `[wasm]`, `[heap]`, `[roast]`, `[cycle]`);
  - `runners.toml`.

  Adding a chip is rare and needs these edits anyway.
- **`t/spec/board-names.raku`.** It is the rp2 oracle that every board's output is compared with the host's against: five hashes keyed by board name. Optionally reformat it to one line per board. Moving it out needs its own design.
- **`docs/board.md`'s board table**, one row per board.
- **Cross-cutting test changes:** a new `t/hw` file tagged `requires: chip X` now edits several `boards/*/expected-skips.txt` files instead of one. That is acceptable, because those files belong to boards, not to in-flight board tasks.

## Risks

- **Cold-build CPU and disk.**
  - Each board dir compiles esp-hal, Embassy and the host build scripts again: an estimated 0.6–1.2 GB per board, or 8–15 GB for 13 boards, against about 9 GB today. Disk is not a constraint (1.4 TB free).
  - A cold gate builds esp-hal 4 times instead of twice, and the core crates once per RISC-V board instead of once per triple. No sccache is available.
  - Step 1 measures this and picks `board` or `chip` as the default. `xargs -P` defaults to 2 to bound peak RAM from parallel LTO links.
- **Timing.** Every step moves files that are being edited now. Wait for step 0, and land each step quickly.
- **Budget routing.** The longest prefix must win: `esp32s3_devkitc` vs `esp32s3_devkitc_v10`, `pico` vs `pico2`. The merge rejects a key in the wrong file, and the invariant test in step 3 forbids a board name that equals another's plus `-tethered` or `-psram`.
- **Bash readers take the first file that has a key.** The tier-0 `read_budgets` test is what enforces unique keys.
- **Host-tool search with a per-board `CARGO_TARGET_DIR`.** A firmware `build.rs` looks for the host `microraku` (`rp2/build.rs:436-462`) in that dir first. The tools always pass `MICRORAKU_BIN`, but a hand-run `CARGO_TARGET_DIR=… cargo build` may look in the wrong place first. Document this.
- **`budgets` row order changes** after the merge (`compare` follows the order of entries). Compare sorted rows, or sort in `render`, decided in step 4.
- **`git blame` continuity.** Keep the moves of comments and docs pure, so `-M` and `-C` can follow them.
- **Interleaved output** from parallel failing builds. Every `die` names its board, and xargs' exit code 123 fails the recipe.
