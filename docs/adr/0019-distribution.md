# ADR 0019: Distribution

Status: Accepted (2026-12-03), after review (see "Review"). Plans
milestone M10 "Distribution" of the approved plan (M6 RP2040, M7
Real-time runtime, M8 Playground, M9 Second port: ESP32-C6, ESP32-C3
and, at the user's request, ESP32-S3; M10 Distribution).
`docs/milestones.md` still calls it "M8 Distribution" and ADR 0014 D6
says "M8 Distribution"; both mean this milestone. When implemented it
amends:

* ADR 0014 D6: the release keeps **per-board builds**. Per-chip firmware
  plus a board blob moves to Later work, with a stated trigger.
* ADR 0014 D7 and `port_common::proto::build_id`: the VM build id also
  covers the bytecode opcode table and a hand-kept `VM_ABI` number, not
  only the builtin names (D7). Still a `u32`, still protocol 1.
* ADR 0010 and ADR 0014 D7: `HELLO.firmware` carries the release id (a
  content change of an existing string, still protocol 1). The host's
  format check becomes per image (the hand-off of ADR 0016 D2). Mismatch
  messages name releases and files instead of "this checkout".
* ADR 0005/0006 and the flash plans of ADR 0010/0014 D5 and ADR 0018 D6:
  boards with a USB device controller and the compiler get a FAT region
  (the `MICRORAKU` drive) carved from the end of littlefs.
* ADR 0012 and ADR 0017 D1: `Runtime::run_source` and `install_source`
  become the drive's reload path on real boards.
* ADR 0018 (M9): two requests on the ESP flash plan (D2), and an OTG
  console variant for the S3 boards (D11).

The bytecode format, the value tags, the tether protocol number and
PROFILE.md do not change. **No new crates.io dependency** in the root
workspace or the core crates. The firmware gets one vendored component
(embassy's USB mass-storage class, MIT/Apache-2.0) in a new shared port
crate. The release adds external tools to a new release shell of the
flake: the two musl `rust-std` targets, `espflash` (unless ADR 0018's
shell already has it), `mtools`, `minisign` (maintainer only), GNU tar,
gzip and `jq`. None is a crate.

## Context

The request: decide at least the release artifact set (per-board
firmware or per-chip firmware plus a board blob, decided with measured
sizes); the host binaries (targets, static linking, built from the
flake); a manifest that ties each release's build id and `?abi`
(ADR 0014 D7) to every artifact; checksums and signatures; the version
scheme (workspace semver, image format, protocol); a local release recipe
(`just release` / `xtask release`); a GitHub Actions workflow that is
committed but disabled; the "first five minutes" flow, with any
`microraku flash` or `doctor` commands; and the USB-drive workflow on
chips with a USB device controller (RP2040, RP2350, ESP32-S3). For the
drive: MSC + FAT, littlefs + a virtual FAT, or no MSC; the status of
embassy-usb's MSC class; host-write heuristics and races; compiling
`main.raku` on the board (ADR 0012); safe mode. Also decide what the
ESP32-C3/C6 get instead, new dependencies and their justification,
reproducibility, and what is verified locally versus what needs the user
(publishing).

What exists at `58b6bc3` (M6 step 4 follow-up; `be8a4cb` changes none of
it):

* **Versions.** The workspace version is `0.1.0` (`Cargo.toml:26`). The
  host has no `--version` (`crates/port-host/src/main.rs:51-63`).
  `HELLO.firmware` is `env!("CARGO_PKG_VERSION")`, so every build says
  `0.1.0` (`ports/rp2/src/safeboot.rs:102`). `pkg` parses the same
  string as a plain numeric version (`crates/pkg/src/lib.rs:33`,
  `commands.rs:72-73`), so the workspace version can never carry `-dev`.
* **Build id.** `proto::build_id` is a CRC-32 over the sorted builtin
  global names and nothing else (`ports/common/src/proto.rs:669-681`).
* **Mismatch messages.** The tether client compares protocol, format,
  build id and prelude, and every message says "flash the firmware
  built from this checkout" (`crates/tether/src/client.rs:155,182,190,
  209,240`).
* **Host CLI.** No plain console mode: `--board PORT` offers a program,
  `--install`, `--uninstall`, `--info`, `--reset` or the tethered REPL
  (`crates/port-host/src/main.rs:52-63`).
* **UF2.** `xtask uf2` turns one ELF into one UF2 holding the firmware
  and the prelude (`crates/xtask/src/uf2.rs:1-27`). It pads only to
  256-byte pages (`:42`).
* **Board definitions.** They are Rust `const` data in `rp2-logic::boards`,
  split into a link-time part and a run-time part (`ports/rp2/logic/src/
  boards.rs:206-255`).
* **The justfile** exports `RUSTC_WRAPPER=sccache` and `RUSTFLAGS="-C
  linker=clang -C link-arg=-fuse-ld=mold"` whenever those tools are on
  `PATH` (`justfile:15-16`); the default dev shell has them.
* **The rest.** The flake has only a dev shell (`flake.nix`); the repo has
  no `.github/`; the console uses the pid.codes test ID `1209:0001`,
  "private use only" (`docs/board.md:74,176`). `examples/blink.raku`
  drives `Pin.new(25, :out)` and stops after five blinks.
* **Elsewhere in the plan.** ADR 0017 (M8) adds `Runtime::run_source`
  and `install_source` (`docs/adr/0017-browser-playground.md:175-208`)
  and a static playground site. ADR 0018 (M9) adds `ports/esp` for C6,
  C3 and S3 on Rust 1.95.0 and esp-hal 1.2.3 (esp-bootloader-esp-idf
  0.6.0), the S3 on Espressif's esp 1.97.0.0 with `-Zbuild-std`, from a
  flake package `esp-rust` (fixed-output fetches) or `espup`. Its boards
  are `esp32c6-devkitc`, `esp32c3-rust`, `esp32s3-devkitc`,
  `esp32s3-devkitc-v10`, `esp32s3-xiao` (and `esp32s3-qemu`, a test
  board). Its flash plan puts the prelude at `0x20_2000`, after the
  slots (ADR 0018 D6).

Constraints:

* AGENTS.md: no new dependency crates without an ADR; core crates
  `no_std`, stable, target-neutral; "never hard-code /nix/store paths";
  everything also works with rustup and tools on PATH.
* The repository is **private**. Publishing anything (a GitHub release,
  enabling the workflow, a public repo, a website) is the user's
  decision.
* No ESP32 board is attached: ESP tier 2 stays UNVERIFIED until the user
  buys boards.

Evidence (session scratchpad
`/tmp/claude-1000/-home-riywo-riywo-microraku/2d472285-7358-4022-8087-759d205c2eb4/scratchpad/`;
the reports pin every upstream commit they cite):

* Research briefs, each ending in a "Critic's changes" section:
  `research/m9-m10/m10-brief.md` ("M10 brief") and `m9-brief.md` ("M9
  brief").
* Their reports: `release.md`, `msc.md`, `hostdist.md`, `esp-hal.md`,
  `esp-test.md`, `critic.md`; for the S3, `s3-core.md` and `s3-usb.md`
  (the latter with a measured RP2040 size probe of CDC + MSC + FAT in
  `s3-usb-probe/`).
* Measurements for this ADR, 2026-12-03, at `58b6bc3`. Two detached
  worktrees at different paths, then a fresh clone at the first path: a
  `--locked --release` host build, then the Pico 2 firmware in both
  size profiles with `MICRORAKU_BIN` set to that host build, then `xtask
  uf2`. It ran with `RUSTFLAGS="--remap-path-prefix=<checkout>=/src
  --remap-path-prefix=<target dir>=/target
  --remap-path-prefix=$CARGO_HOME=/cargo"`, `SOURCE_DATE_EPOCH` set to
  the commit time, no sccache, 16 cores. The review (2026-12-03, at
  `be8a4cb`) added the musl builds, the Nix evaluation and the licence
  census below.

Labels: **measured**, **read** (from a source at a pin), **ESTIMATE**,
**UNVERIFIED**.

## Measurements this ADR relies on

| Item | Value | Basis |
| --- | --- | --- |
| Host `microraku` from two checkouts at different paths | **identical**: sha256 `c3248a71…cbb9`, 2,597,672 B (a glibc build) | measured (this ADR); the M10 brief F4 measured the same for static musl builds (`d5dd233f…`) |
| Pico 2 firmware from two checkouts at different paths | **differ**: `.text` 518,716 vs 514,796 B, the UF2 1,317,888 vs 1,310,208 B; `.rodata` (62,940 B), `.data` and the prelude section (63,440 B) are equal | measured (this ADR) |
| Why the firmware differs | Path crates outside the `ports/rp2` workspace root get a different crate hash per checkout: `libvm_core-6d172cef…` vs `-f3b8f546…`, `libport_common-a0015dfa…` vs `-ed659cc2…`. Registry crates match (`libembassy_rp-1baa71da…` in both). Symbol hashes differ, and so does the code LTO produces. The root workspace has no such crates, so the host reproduces | measured (this ADR); the cause is read from the deps directories and the symbols (`_ZN7vm_core2vm2Vm10has_global17hef7c…` vs `…17h6aec…`) |
| Pico 2 firmware from a fresh clone **at the same path**, target dir at another path | **identical** ELF (sha256 `9e5ec545…26f8`) and UF2 (`a39e6319…6bc9`), both profiles | measured (this ADR) |
| Absolute paths in artifacts | The UF2 (what reaches the board) contains no `/home`, `/tmp`, `/nix/store`, `/src`, `/cargo` or `/rustc` string. The ELF's debug info holds only remapped prefixes (`/src/crates…` 49, `/cargo/registry` 130, `/rustc/` 246). Linker map files are not remapped (object paths under the build root and the sysroot). The glibc host build carries a `/nix/store/…glibc…/ld-linux` interpreter and a RUNPATH naming the checkout | measured (this ADR; map files: review) |
| Build times, 16 cores, no sccache | host release 12.9-14.6 s; Pico 2 full firmware from a cold target dir (dependencies included) 29.4-32.5 s; the tethered profile right after 6.2-7.1 s | measured (this ADR) |
| Pico 2 artifacts | full UF2 1,317,888 B (2,574 blocks), tethered UF2 801,792 B (1,566 blocks); the full firmware 655,108 B (`budgets.toml` `microraku_pico2_bytes`) | measured (this ADR) |
| Board-dependent run-time data | `RunTime` = `ReplLimits` (4 × u32), `ImageLimits` (4 × u32), `Led`, `last_gp`, `Usb` (VID, PID, two strings, serial kind), clock: about 100 B serialised | ESTIMATE from `ports/rp2/logic/src/boards.rs:138-235` |
| Static Linux hosts | built with `CARGO_TARGET_<T>_LINKER=rust-lld`, no C toolchain: `x86_64-unknown-linux-musl` **static-pie**, 2,747,264 B, 14.8 s, runs `-e 'say 1+1'`; `aarch64-unknown-linux-musl` **static, not PIE**, 2,911,416 B, 16.4 s, runs under `qemu-aarch64`. Neither holds a `/home`, `/nix/store` or `/tmp` string. Both link musl's `libc.a` and LLVM's `libunwind.a` from `rustlib/<target>/lib/self-contained/` | measured (review, at `be8a4cb`); M10 brief F4; `hostdist.md` §3 |
| Nix toolchain override | `fromRustupToolchainFile ./rust-toolchain.toml` carries rust-std for thumbv8m, thumbv6m, riscv32imac and riscv32imc; `.override { targets = [musl…]; }` **replaces** that list (only the host's and the two musl targets remain) | measured (review, `nix eval` against `flake.lock`) |
| The justfile's flags | with `RUSTFLAGS` exported by `justfile:16`, `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld` is ignored and the aarch64 build fails ("linking with `clang` failed") | measured (review) |
| One compile on every host | `--compile-prelude --blob` gives the same sha256 from x86_64-musl, aarch64-musl and windows-gnu | measured (`hostdist.md` §0.4) |
| Windows host | does not compile: `crates/tether/src/transport.rs:27,135` use `std::os::unix` without `cfg`; with that guarded, `-e` runs under Wine 11.0; no serial code for Windows | measured (M10 brief F4, critic-corrected) |
| UF2 rules | RP2350 and RP2040 discard a transfer on a change of family or `numBlocks`, so one file must be one family with one numbering. RP2040-E14 corrupts a sparse UF2 whose partly filled sector is not the last; `xtask uf2` pads only to 256-B pages and the Pico image is sparse (firmware, then the prelude at `0x14_2000`) | read (M10 brief F1, F2; RP2040 datasheet App. B.1.2 p. 603) |
| ESP merged image | `espflash save-image --merge` pads to the whole flash size with `0xFF` unless `--skip-padding` (`espflash-v4.7.0/espflash/src/cli/mod.rs:240-242`, `:813-821`), so a padded image erases slots, headers and littlefs | read (this ADR) |
| ESP app descriptor date | esp-bootloader-esp-idf 0.6.0 (ADR 0018's pin) reads `SOURCE_DATE_EPOCH` as seconds and declares `rerun-if-env-changed`; 0.5.0 (esp-hal 1.1.2) read it as microseconds, with no rerun | read (`build.rs:15-19` of both, in `~/.cargo/registry`) |
| ESP USB | the C3 and C6 have only the fixed-function USB-Serial-JTAG (`303a:1001`): no drive is possible. The S3 has USB OTG sharing one PHY with its USJ; turning OTG on detaches the USJ | read (M10 brief F6; `s3-core.md` §7.1; `s3-usb.md` §3.1) |
| MSC class | embassy's MSC class exists only in embassy git, on the unreleased embassy-usb-driver 0.3, which neither embassy-rp 0.10 nor any esp-hal implements. A vendored copy compiles against embassy-usb 0.6.0 after about 15 mechanical edits | read; the compile is measured (`s3-usb.md` §4.1) |
| Drive code cost (thumbv6m, `opt-level = "z"`, LTO) | CDC only: `.text` 12,860 B, `.bss` 2,088 B. With MSC and a 4 KiB sector cache: +10,096 B `.text`, `.bss` 9,016 B. `file_allocation_table` FAT read: +8,528 B `.text`, +13,548 B `.rodata`. The whole feature with an in-repo ASCII FAT reader is about 13-16 KB | measured, except the total (ESTIMATE); `s3-usb.md` §7 |
| What the board can compile | ADR 0014: 50-line programs (1.3-1.5 KB of source) peak at 36-41 KB of Rust heap above idle, ≈ 27 B per source byte; a dense 645-B class 28 KB, ≈ 43 B per byte (ADR 0012: 43-48 B at the densest). The Pico's Rust heap is 64 KiB with ≈ 10.7 KB idle; the Pico 2's 128 KiB; the ESP boards' 64-72 KiB (ADR 0018 D7) | read (ADR 0014 l.108, l.374-436; ADR 0012 l.181) |
| Host write behaviour | CircuitPython reloads 750 ms after the last content write and ignores writes below the FAT. picoperl reloads 1.5 s after the last write, only if a hash of `main.pl`+`lib` changed (Windows writes metadata after mounting) and skips erase+program of an unchanged 4 KiB block (`flashfs.c:76-87`). udisks mounts vfat with `flush`. Linux's vfat rewrites the boot sector's state byte (0x25 on FAT12/16) on every rw mount and unmount (`fs/fat/inode.c` `fat_set_state`) | read (`msc.md` §5, §6; review) |
| Licence census, `ports/rp2` for thumbv8m | 151 registry packages; 13 use slash-style expressions that are not SPDX (`MIT/Apache-2.0` 8, `Unlicense/MIT` 2, `Apache-2.0/MIT` 2, `Apache-2.0 / MIT` 1); build-only crates (walkdir, termcolor, codespan-reporting) are in the list | measured (`cargo metadata --filter-platform`, review and this revision) |
| Private-repo signing | Artifact attestations need Enterprise Cloud on private repos; keyless cosign would put the repo identity into the public Rekor log (an inference); minisign signs offline with deterministic Ed25519 | read (M10 brief F5) |
| Actions on a private repo | $12/month included on Free; Linux **2-core** x64 $0.006/min; `workflow_dispatch` only runs a workflow on the default branch; pushing `.github/workflows/*` needs the `workflow` token scope | read (M10 brief F5; `release.md:530`) |

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | Per-board or per-chip + blob | **Per-board builds** for every (board, released profile); per-chip firmware + board blob deferred with a trigger | The blob saves at most 2 of 8 firmware builds (≈ 1 min), while costing a layout change, boot2 patching and a mismatch risk |
| D2 | Artifact set and formats | One flat release directory: a UF2 per RP2 board/profile (one family, sectors filled), per ESP board a merged `.bin` at `0x0` (`--skip-padding`) plus, while ADR 0018 keeps it after the slots, a prelude `.bin` at `0x20_2000`; two static Linux host archives, the playground, a debug archive, `manifest.json`, `SHA256SUMS`, `THIRD-PARTY-LICENSES.txt`; the release notes outside the checksummed set | 8 firmware builds, 0.8-1.4 MB each |
| D3 | Host binaries | `x86_64`/`aarch64-unknown-linux-musl`, static, `rust-lld`, from a `release` shell whose toolchain adds the musl targets to `rust-toolchain.toml`'s list; a `packages.default` for `nix profile add`; Windows and macOS not shipped in M10 | 2.75 / 2.91 MB (measured) |
| D4 | Versions | One workspace semver, always plain `N.N.N`, bumped right after each tag; tags `vX.Y.Z`; release id `X.Y.Z+g<12 hex>` through `MICRORAKU_RELEASE`, dev builds `X.Y.Z-dev`; bytecode format and tether protocol stay separate numbers | — |
| D5 | Manifest | `manifest.json` (schema 1), deterministic: release, commit, toolchains, effective flags, tool versions, the `abi` pair, formats, protocol, USB IDs, and per file the board, chip, profile, repl, regions, flash layout and size, `abi`, size and sha256 | one file is the index for `microraku flash` |
| D6 | Checksums and signatures | `SHA256SUMS` over every release file; `SHA256SUMS.minisig` signed offline by the user **only after the local and the CI build give the same `SHA256SUMS`**; `minisign.pub` in the repo; `flash` checks the manifest and each file, and runs `minisign` when it is on `PATH` | no new crate |
| D7 | Host ↔ firmware matching | The build id also covers the opcode table and `VM_ABI`; a release difference with equal build id and prelude is a warning; protocol and build-id refusals name the releases and the file; the format check per image | protocol stays 1 |
| D8 | Release recipe and reproducibility | `just release VERSION` → `cargo xtask release`: a hardened fixed build path, an environment built from scratch, fresh target dirs, remapped paths, a path-leak scan of every output, per-build licences, reproducible archives; `--check` rebuilds and compares | the firmware is reproducible only at a fixed path (measured) |
| D9 | CI | `tools/ci/release.yml`, outside `.github/workflows/`: `workflow_dispatch` only, checks out the tag, validated input through `env:`, Nix on `ubuntu-24.04`, a draft release that is CI's second build | ≈ $0.20-0.30 per run on 2 cores (ESTIMATE) |
| D10 | First five minutes | Drive boards first need nothing installed; `microraku doctor`, `flash`, `console`, `watch`; `--board auto` by VID:PID and `HELLO`; a udev rules file | — |
| D11 | The drive (RP2040 full, RP2350, ESP32-S3) | FAT12 in its own region, **host-writable, board read-only**, erase-block-aligned layout; composite CDC + MSC from a vendored embassy class; reload 1 s after the last write if `main.raku`'s CRC changed: run from RAM, install once stable; a defined boot baseline; size limits from the Rust-heap contract | ≈ 13-16 KB flash, ≈ 6-7 KiB static RAM; `main.raku` ≤ ≈ 1 KiB (Pico, ESP) / ≈ 2.5 KiB (Pico 2) (ESTIMATE) |
| D12 | C3/C6 (and every board) | `microraku watch` is the edit-and-run loop on every board; Web Serial in the playground is Later work; `espflash` flashes | — |
| D13 | Who verifies what | Agents: tier 0/1, the Pico 2 (and the Pico 1 if attached) in tier 2, reproducibility; the user: keys, the CI/local comparison before signing, PIDs, tags, publishing, ESP boards, Windows/macOS, the runner's block-device udev rule | — |

## D1. Per-board builds, not per-chip firmware plus a board blob

ADR 0014 D6 planned "per-chip firmware plus a board blob later" and
made the list of `BoardDef`s the release matrix. The M10 brief's critic
added "option 0: keep per-board builds" (M10 brief F1, open question
13). The M10 matrix, with ADR 0018's board names:

| Chip | Boards × released profiles | Builds per-board | Builds per-chip + blob |
| --- | --- | --- | --- |
| RP2350 | `pico2` full | 1 | 1 |
| RP2040 | `pico` default (full, or tethered per the ADR 0014 D3 acceptance), `pico` tethered | 2 | 2 (the profiles are link-time) |
| ESP32-C6 | `esp32c6-devkitc` | 1 | 1 |
| ESP32-C3 | `esp32c3-rust` (USJ console) | 1 | 1 |
| ESP32-S3 | `esp32s3-devkitc` (v1.1, N16R8), `esp32s3-devkitc-v10` (LED on GPIO48), `esp32s3-xiao` | 3 | 1-3 (LED driver, PSRAM and, from M10, the console differ) |
| **Total** | | **8** | **6-8** |

`esp32c3-devkitm-1` (UART0 console behind a USB-UART bridge) and the
QEMU boards are not released in M10 (ADR 0018 Later work).

Measured cost of a build: 29-33 s for the first board of a chip with
cold dependencies, 6-7 s for another profile or board of the same chip.
So the blob saves at most two builds of about 7-30 s each: **under a
minute per release**. What the blob would cost:

* **Flash layout.** A 4 KiB blob sector in every `FlashPlan`. Today no
  sector is free: the headers are followed directly by the prelude (M10
  brief F1).
* **Boot2.** Patching it into the first 256 bytes of every RP2040 UF2,
  with its CRC (ADR 0014 D6).
* **Composition.** An `xtask uf2 compose` step, and on ESP another
  write offset.
* **Link-time sameness.** Per-chip firmware fixes the link-time parts
  for the whole chip: the smallest flash plan, one RAM split, and every
  console driver of the chip built in (USJ, UART0, and OTG on the S3).
  The S3 boards differ in PSRAM (the `gc-psram` build, ADR 0018 D7), in
  the LED (a GPIO or a WS2812 through RMT) and, from M10, in the console
  (OTG only on boards that pass tier 2). Moving the RAM split into
  run-time data is what ADR 0014 D3's link-time stack guards forbid.
  This, not build time, is the stronger argument (review).
* **Risk.** A firmware that boots with a blob for another chip or
  release, or with no blob at all (M10 brief risk 2).

**Decision.** Every (board, released profile) is its own build, as in
M6. `BoardDef` gains `release_profiles` (the profiles a release ships:
the default profile everywhere, plus `tethered` for the Pico, the
fallback ADR 0014 D3 keeps self-describing). The run-time/link-time
split of `BoardDef` stays, since it costs nothing and keeps the blob
possible.

**Trigger to revisit** (Later work): a board must be added without a
Rust build (user-defined boards), or the matrix passes about 20 builds.

## D2. The release artifact set

One **flat** directory, because GitHub release assets are flat anyway:

```text
dist/microraku-<ver>/
  microraku-<ver>-pico2.uf2                      firmware + prelude, rp2350-arm-s, sectors filled
  microraku-<ver>-pico.uf2                       rp2040, the Pico's default profile
  microraku-<ver>-pico-tethered.uf2              rp2040, tethered profile (ADR 0014 D3)
  microraku-<ver>-<esp-board>.bin                one per ESP board: merged image written at 0x0
  microraku-<ver>-<esp-board>-prelude.bin        only while ADR 0018 keeps the prelude at 0x20_2000
  microraku-<ver>-x86_64-unknown-linux-musl.tar.gz
  microraku-<ver>-aarch64-unknown-linux-musl.tar.gz
  microraku-<ver>-playground.tar.gz              ADR 0017's static site (target/playground/)
  microraku-<ver>-debug.tar.gz                   every firmware ELF (remapped debug info) + rewritten map files
  manifest.json                                  D5
  SHA256SUMS                                     D6
  SHA256SUMS.minisig                             D6, added by the maintainer
  THIRD-PARTY-LICENSES.txt                       D8
dist/notes/RELEASE-NOTES.md                      the release body; outside SHA256SUMS (D4, D8)
```

**RP2: one UF2 per board and profile.** It holds the firmware and the
prelude, as `xtask uf2` builds today, with these changes:

* **Sector filling.** Every touched 4 KiB sector is filled with zeros,
  except the last sector of the file, for every family (RP2040-E14; the
  fix of M10 brief F2). Cost: up to 4 KiB per gap (ESTIMATE ≤ 8 KiB per
  file).
* **Checks.** `xtask uf2 --info` verifies one family, contiguous block
  numbers, every touched sector filled but the last, and every block
  inside the plan's firmware or prelude region.

No partition table, which would bring back RP2350-E10 on A2 parts.
Sizes: Pico 2 1,317,888 B (measured). Pico: ≈ 1.32 MB full and
≈ 0.84 MB tethered (ESTIMATE: ADR 0014 D5's ≈ 596 KB and ≈ 355 KB of
code, plus 63 KB of prelude, doubled by UF2).

**ESP: a merged `.bin` per board, written at `0x0`.** It is made by
`espflash save-image --chip <chip> --merge --skip-padding` (the
bootloader that espflash bundles, the partition table, the app) with
`SOURCE_DATE_EPOCH` set. `--skip-padding` is required: the default pads
to the flash size with `0xFF`, and writing that erases the installed
program, the headers and littlefs. A firmware update on ESP must leave
the slots alone, as a UF2 does on RP2 (that is why `?abi`'s
"installed program was compiled for other builtins" line exists). The
image still rewrites the partition table at `0x8000`, so a release that
changes the layout says so in the manifest (D5) and `flash` warns (D10).

**Requests to ADR 0018.**

1. **Preferred: the prelude goes before slot A**, inside the app image
   (embedded like the RP2 ELF's prelude section, read through the app's
   flash mapping; 63 KB beside ≈ 728 KB of RV32 firmware in the 960 KiB
   app partition), or in its own partition between the app and slot A.
   Then one contiguous file from `0x0` carries everything and ends
   before `0x10_0000`.
2. **A `mr_drive` partition** for S3 boards (D11): `data, fat` (subtype
   `0x81`, a documented ESP-IDF subtype, which CircuitPython uses),
   1 MiB at `0x30_0000`, carved from the end of littlefs as ADR 0018 D6
   already anticipates (littlefs becomes `0x22_2000`-`0x30_0000`,
   888 KiB, on every ESP board, so the plan stays one).

**If ADR 0018 keeps the prelude at `0x20_2000`** (its Proposed text
today), the release ships a second file per ESP board, the prelude
region alone (`save-image` is not used for it: `xtask` writes the
prelude blob as a raw `.bin`). The manifest lists both as `regions`
(offset, file, sha256), each with an "ends before the next region it
must not touch" check (D8 step 6). `microraku flash` writes the prelude
first and the merged image second, with two `espflash write-bin` calls
(the first with `--after no-reset`, UNVERIFIED on hardware). An
interrupted update is safe either way: a firmware whose prelude header
has another build id or CRC refuses to start with "flash the release
image" (ADR 0014 D7). This works, but the single file is simpler for
people who use espflash or a web flasher by hand.

Size per ESP file: about 0.86 MB merged (ESTIMATE: 64 KiB to the app,
plus an RV32 app of ≈ 728 KB, plus 63 KB of prelude if embedded; M9
brief §5). Xtensa is unmeasured. ESP UF2 files are not shipped: the
C3/C6 ROM has no UF2 drive, an S3 needs a TinyUF2 bootloader app first,
and `esptool merge-bin --format uf2` targets an ESP USB Bridge chip (M10
brief F6).

**Host archives** (`tar.gz`, reproducible, D8) contain:

* `microraku`;
* `LICENSE`, `THIRD-PARTY-LICENSES.txt` (which includes musl's notice,
  D8) and `README.txt` (the quick start of D10);
* `examples/`;
* `60-microraku.rules` (D10).

They contain no firmware: `microraku flash` reads the files from the
release directory (D10), so the host stays ≈ 2.8 MB instead of growing
by ≈ 8-10 MB of firmware (ESTIMATE).

**Debug archive.** The ELFs keep their (remapped) debug info, for
`probe-rs`, `addr2line` and decoding fault reports, plus the linker map
files with their build-root, target-dir, `CARGO_HOME` and sysroot
prefixes rewritten by `xtask` (the linker does not apply
`--remap-path-prefix` to them). ESTIMATE 20-30 MB compressed (an ELF is
9.8 MB raw, measured). It is separate so that the files users need stay
small.

**Not in the set:**

* a source tarball: a private repo's source would be published if the
  release ever is (cargo-dist's warning, `release.md` §4); collaborators
  have the repo;
* Windows and macOS hosts (D3);
* board-only blobs (D1).

## D3. Host binaries

| Target | M10 | How | Status |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-musl` | shipped | `cargo build --locked --release -p port-host --target …` with `CARGO_TARGET_…_LINKER=rust-lld`, no C toolchain, in D8's clean environment | measured: static-pie, 2,747,264 B, runs |
| `aarch64-unknown-linux-musl` | shipped | same | measured: static (not PIE), 2,911,416 B, runs under `qemu-aarch64` |
| `x86_64-pc-windows-gnu` | not shipped | needs `cfg` guards in `tether::transport`, a kernel32 serial transport, Ctrl-C through `SetConsoleCtrlHandler`, and port enumeration (~200-300 lines of FFI, none written) | compiles and runs `-e` under Wine with a 3-line patch (measured, `hostdist.md` §3) |
| `{x86_64,aarch64}-apple-darwin` | not shipped; `cargo install --git` documented | nixpkgs cannot cross-compile to Darwin; linking and Gatekeeper are UNVERIFIED; `--board PORT` with `stty` should work; M10 adds `--board auto` from `/dev/cu.usbmodem*` + `HELLO` (std only, UNVERIFIED without a Mac) | `cargo check` passes (`hostdist.md` §3) |

* **Static musl, not glibc.** The dev shell's glibc build links a
  `/nix/store` interpreter and a RUNPATH naming the checkout (measured).
  A release that ran only on Nix machines would be no release.
* **A `release` dev shell in the flake.** Its toolchain is the default
  one with the musl targets **added to** `rust-toolchain.toml`'s list,
  not substituted for it (an `override` replaces the list, measured):

  ```nix
  rustRelease = rust.override {
    targets = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain.targets
      ++ [ "x86_64-unknown-linux-musl" "aarch64-unknown-linux-musl" ];
  };
  devShells.release = pkgs.mkShell {
    inputsFrom = [ self.devShells.${system}.default ];   # qemu, just, …
    packages = [ rustRelease pkgs.espflash pkgs.mtools pkgs.minisign
                 pkgs.gnutar pkgs.gzip pkgs.jq pkgs.git ];
  };
  ```

  The S3's esp toolchain is ADR 0018's flake package `esp-rust`, which
  the S3 release builds use by its fixed store path (D8). `rust-toolchain.toml`
  does not grow, so `just gate` users do not download the musl std.
  Users without Nix run `rustup target add`. Toolchain components are
  not crates, so no dependency ADR is needed.
* **`packages.default` in the flake.** The host, built with
  `makeRustPlatform` from the pinned toolchain and
  `cargoLock.lockFile = ./Cargo.lock` (one registry crate), with
  `cargoBuildFlags = [ "-p" "port-host" ]` and `doCheck = false` (the
  gate is where tests run), and `MICRORAKU_RELEASE` set from the flake's
  revision (D4). Its source filter keeps `crates/prelude/raku/*.raku`
  (crane's default filter drops them, M10 brief §3), plus `ports/common`
  and `ports/rp2/logic`, which `xtask` needs. It gives `nix profile add
  github:opsbr/microraku` with an access token while the repository is
  private. Release archives do not come from it: they come from D8's
  recipe. Its build id equals the release's at the same commit, because
  the build id does not depend on the compiler (D7).
* **Install channels while private:**
  1. `gh release download` of a draft or published release;
  2. `nix profile add` with `access-tokens`;
  3. `cargo install --git ssh://git@github.com/opsbr/microraku port-host
     --locked`, whether this honours `rust-toolchain.toml` being
     UNVERIFIED.

  `curl | sh` installers are rejected: they would need a token.

## D4. Versions

* **One version for everything in a release.** The workspace semver
  (`[workspace.package] version` in `Cargo.toml`). Every port crate's
  `version` must equal it (`xtask release` checks `ports/rp2`,
  `ports/esp`, `ports/wasm` and `ports/qemu`). The host, every firmware,
  the prelude and the board definitions of a release share it. It is
  also the version `pkg` compares against a package's META6 `microraku`
  `min-version` (ADR 0013), which is why it **stays plain `N.N.N`**: a
  tier-0 test parses it with `pkg`'s `Version::parse`.
* **Tags** are `vX.Y.Z`; the first is `v0.1.0` (Open questions). Under
  0.x a minor bump may break anything; compatibility between a host and
  a board is governed by the build id, the format and the protocol
  (D7), never by the semver alone.
* **After each tag** the workspace version is bumped to the next patch
  in the next commit on `main` (a step in `docs/release.md`), so dev
  builds of `main` say `0.1.1-dev`, which semver orders after `0.1.0`.
* **The release id** is `X.Y.Z+g<12 hex of the commit>`. `xtask release`
  passes it to every build in `MICRORAKU_RELEASE`; crates read it with
  `option_env!`.
  * `xtask release --dev` gives `X.Y.Z-dev+g<hex>`.
  * The flake's `packages.default` gives `X.Y.Z-dev+g<hex>` from
    `self.rev` when the tree is clean, else `X.Y.Z-dev`.
  * A plain `cargo` build gives `X.Y.Z-dev`. `build.rs` never runs git,
    so dev builds stay identical across commits that change no source,
    and they still match each other through the build id, as today.
  * The id appears in:
    * `microraku --version`, and the host REPL banner;
    * the firmware banner (`microraku 0.1.0+g58b6bc3abcd1 on pico2`);
    * `HELLO.firmware` (an existing `len:u8` string; ≤ 40 bytes);
    * `INFO`'s new `release` key;
    * the manifest.
* **The bytecode format stays its own number** (major.minor, ADR 0007,
  1.3 after ADR 0016), and so does the **tether protocol** (1). Neither
  follows the semver. `microraku --version` prints all of them:

  ```text
  microraku 0.1.0+g58b6bc3abcd1
  bytecode 1.3 (reads 1.0-1.3; writes the lowest minor an image needs)
  tether protocol 1
  build id 5c491a8e (builtins, opcodes, VM ABI 1), prelude 77aa0e13
  ```

* **Release notes** carry one machine-checked line, written by `xtask
  release` from the previous release's manifest when one is given
  (`--previous-manifest FILE`, fetched with `gh release download
  vPREV -p manifest.json`): "build id changed: boards must be reflashed"
  or "build id and prelude unchanged: boards of vA.B.C keep working with
  this host". The notes are the release body, kept outside
  `SHA256SUMS`, so the checksummed files never depend on what the
  builder had at hand (review).

## D5. The manifest

`manifest.json` is the index that `microraku flash`, `doctor` and a
future web flasher read. It is also the downloads index, generated from
`BoardDef` as MicroPython generates `index.json` from `board.json`
(`release.md` §1.1). It replaces the M10 brief's separate `boards.json`,
so there is one file to keep consistent. It is written and read with the
JSON code the `pkg` crate already has (no new crate).

It holds **only what the source and the pinned tools determine**: no
dates of the run, no host names, no flags that say which tests ran
(those go in the notes). Two builders at the fixed path produce the
same bytes (D6, D9).

```json
{
  "schema": 1,
  "release": "0.1.0+g58b6bc3abcd1",
  "version": "0.1.0",
  "commit": "<40 hex>",
  "source_date_epoch": 1796342400,
  "build_root": "/tmp/microraku-release/src",
  "toolchains": { "stable": "rustc 1.95.0 (…)", "esp": "rustc 1.97.0-nightly (8ea53bcd7 2026-07-08) (1.97.0.0)" },
  "rustflags": "--remap-path-prefix=/tmp/microraku-release/src=/src …",
  "tools": { "espflash": "4.7.0", "tar": "GNU tar 1.35", "gzip": "1.13" },
  "abi": { "build_id": "5c491a8e", "prelude_crc": "77aa0e13" },
  "bytecode": { "reads": "1.3", "writes_max": "1.3" },
  "tether_protocol": 1,
  "usb_ids": { "status": "test", "note": "1209:0001 is the pid.codes test ID: not for redistribution" },
  "artifacts": [
    { "file": "microraku-0.1.0-pico2.uf2", "kind": "firmware", "board": "pico2", "chip": "rp2350",
      "profile": "full", "repl": "standalone", "drive": true, "format": "uf2", "uf2_family": "rp2350-arm-s",
      "flash_size": 4194304, "flash_layout": "<crc32 of FlashPlan>",
      "regions": [ { "name": "firmware", "offset": 0, "size": 1048576 },
                   { "name": "prelude", "offset": 2105344, "size": 131072 } ],
      "usb": { "console": ["1209:0001"], "bootsel": ["2e8a:000f"] },
      "abi": { "build_id": "5c491a8e", "prelude_crc": "77aa0e13" }, "image_format": "1.3",
      "flash_with": ["uf2-drive", "picotool"], "size": 1317888, "sha256": "<64 hex>" },
    { "file": "microraku-0.1.0-esp32s3-devkitc.bin", "kind": "firmware", "board": "esp32s3-devkitc",
      "chip": "esp32s3", "profile": "full", "repl": "standalone", "drive": false, "format": "esp-merged",
      "flash_size": 16777216, "flash_layout": "<crc32 of the partition table>", "flash_mode": "dio",
      "regions": [ { "name": "firmware", "offset": 0, "file": "microraku-0.1.0-esp32s3-devkitc.bin" },
                   { "name": "prelude", "offset": 2105344, "file": "microraku-0.1.0-esp32s3-devkitc-prelude.bin" } ],
      "usb": { "console": ["303a:1001"], "bridge": ["10c4:ea60"] },
      "abi": { "build_id": "5c491a8e", "prelude_crc": "77aa0e13" },
      "image_format": "1.3", "flash_with": ["espflash"], "size": 880000, "sha256": "<64 hex>" },
    { "file": "microraku-0.1.0-x86_64-unknown-linux-musl.tar.gz", "kind": "host",
      "target": "x86_64-unknown-linux-musl", "size": 1200000, "sha256": "<64 hex>" }
  ]
}
```

(The sizes, IDs and the epoch in the example are placeholders. The
second ESP region exists only while ADR 0018 keeps the prelude after the
slots, D2.)

* **`flash_layout`** is a CRC-32 of the board's `FlashPlan` (RP2) or of
  the generated partition table (ESP); **`flash_size`** is the flash
  the image is built for. `flash` compares both with the board (D10).
* **`usb`** lists every VID:PID a board can show: its console, its
  boot ROM (RP2 BOOTSEL) and, for boards that have one, the USB-UART
  bridge on a second port (the S3 DevKitC's CP2102N). The udev rules and
  `doctor` are generated from it.
* **`file`** values are bare basenames: `xtask` and `flash` reject any
  with `/`, `..` or NUL.

**How the manifest ties `?abi` to every artifact.** For each firmware,
`xtask release` reads the ELF's prelude section and decodes the
`PreludeBlob` header (`port_common::prelude`), which records the build
id and the prelude CRC the firmware accepts at boot. The release fails
unless:

* every firmware's pair equals the top-level `abi`, i.e. one build id per
  release (ADR 0014 D6's rule);
* the top-level pair equals what every host build reports, from
  `--compile-prelude --blob` and its build id (M10 brief §3 step 6).

The `?abi <build id> <prelude CRC>` that the host writes into programs
compiled for any board of the release is therefore that pair. A prebuilt
image's `?abi` can be looked up against a manifest to name the release
it belongs to. `?mmio` needs nothing here: it names a chip, and the
manifest lists each board's chip.

## D6. Checksums and signatures

* **`SHA256SUMS`**: one line per file of the release directory except
  itself and the signature, in `sha256sum` format, sorted by name.
  `manifest.json` is one of its lines.
* **Which bytes the signature vouches for.** The signing rule:
  1. the maintainer runs `just release X.Y.Z` locally at the tag (which
     includes `just gate`, `just test-qemu` and `--check`);
  2. CI builds the same tag into a draft release (D9);
  3. `gh release download vX.Y.Z -p SHA256SUMS -D ci/` and `cmp` with
     the local `SHA256SUMS`;
  4. **only if they are equal**, `minisign -Sm SHA256SUMS -t "microraku
     <release> <commit>"` and `gh release upload` of the signature.

  So CI is the second builder, on another machine, and the signature
  says "two builders produced exactly these bytes from this commit".
  If they differ, the release is not signed; the differing files are
  investigated (a reproducibility bug, D8).
* **The key.** `minisign.pub` is committed at the repository root,
  printed in `docs/release.md`, and embedded in the host (`microraku
  --version --verbose` prints it). minisign is an external CLI, like
  `curl` and `tar` for `pkg`: no crate. Agents never hold the secret
  key; generating it (`minisign -G`), keeping it offline and signing are
  the user's steps. `docs/release.md` describes rotation (a new key
  signed by the old one's trusted comment, both public keys listed for
  one release) and revocation (a note in the README and the next
  release's notes; old signatures are no longer trusted).
* **No artifact attestations or keyless Sigstore** while the repo is
  private: attestations need Enterprise Cloud, and keyless signing would
  log the private repository's identity publicly (M10 brief F5).
  Revisit when the repo goes public.
* **What `microraku flash` checks.**
  * `manifest.json` against its line in `SHA256SUMS`, then each file it
    writes against its manifest entry (sha256 with the `dist` crate's
    SHA-256, ADR 0013). A mismatch refuses.
  * If `minisign` is on `PATH` and `SHA256SUMS.minisig` is present, it
    runs `minisign -Vm SHA256SUMS -P <the embedded key>` and refuses on
    failure; without minisign it prints "integrity checked, signature
    not checked (install minisign)". That gives authenticity without an
    Ed25519 crate. An in-process verifier stays Later work.

## D7. Host ↔ firmware matching

The rule of ADR 0014: one VM build id per checkout, so one host release
talks to every firmware of the same release.

**The build id covers more than names.** Today it hashes only the
sorted builtin names (`proto.rs:669-681`), so a change in an opcode's
meaning, a native's arguments under the same name, or codegen relying
on new VM behaviour without a format bump keeps it equal. M10 changes
`build_id` to a CRC-32 over:

* the sorted builtin names (as today);
* the bytecode opcode table (`bytecode`'s list of opcode numbers, names
  and operand layouts);
* `vm_core::VM_ABI`, a `u32` bumped by hand on any change of VM or
  native semantics that the first two do not show.

A tier-0 test pins the CRC of the opcode table, so a change to the
table fails until the author updates the pin and decides on `VM_ABI`.
The field stays a `u32` in `HELLO`, the prelude header and `?abi`:
protocol 1, no format change. Installed programs from before M10
report "compiled for other builtins" once and are reinstalled. The
build id still does not depend on the compiler version, so
`cargo install` and `packages.default` hosts match the release's
firmware.

| Check | Where | M10 behaviour | Message (shape) |
| --- | --- | --- | --- |
| Release id | `HELLO.firmware` vs the host's | **warning only**, when build id and prelude match; none when the `g<hex>` parts are equal | `note: the board runs microraku 0.1.0+g58b6bc3abcd1, this is 0.1.1+g…; they share the build id and prelude. Update the board with: microraku flash` |
| Tether protocol | `HELLO` prefix | refuse, saying which side is older | `the board's firmware (0.1.0) speaks tether protocol 1, this microraku (0.3.0) speaks 2: flash microraku-0.3.0-pico2.uf2 (microraku flash), or use microraku 0.1.0` |
| Bytecode format | **per image** (ADR 0016 D2's hand-off) | the host compiles first, then refuses only if the image's own major differs or its minor exceeds the board's; a 1.2 image runs on a 1.2 board even from a 1.3 host | `this program needs bytecode 1.3 (it stores container constants); the board's firmware (0.1.0) runs 1.2: microraku flash` |
| VM build id | `HELLO.build_id` | refuse | `the board's firmware (0.1.0+g58b6…, build id 5c491a8e) and this microraku (0.2.0+g9d0e…, build id 0d1e2f3a) are from different releases: flash microraku-0.2.0-pico2.uf2 (microraku flash), or use microraku 0.1.0` |
| Prelude CRC | `HELLO.prelude_crc` | warning (unchanged) | as today, with release names |
| Installed program | boot, `?abi` (ADR 0014 D7) | unchanged, plus D11's drive recompile | unchanged |

* **Release names come from both sides.** The board's comes from
  `HELLO.firmware`, the host's from its own release id. The file name is
  built from `HELLO.board`, the `repl` field (`-tethered`) and the
  version of whichever side is a release. When neither side is a
  release (`-dev` on both), the message names the commits (`g<hex>`) or
  says "flash the firmware built from this checkout" when there is none.
* **No protocol change.** `HELLO.firmware` already exists. An M9 board
  answers `0.1.0` there, and the host treats a string without `+g` as
  "unknown release": it skips the release warning and keeps the
  build-id check.
* **Per-image format check.** The client checks after compiling, not
  from `HELLO` before. Tests cover both directions: a 1.3 host with a
  1.2 image to a 1.2 board passes; with a 1.3 image it is refused.
  (M10 brief risk 10.)

## D8. The release recipe and reproducibility

`just release VERSION [--dev] [--check] [--ci] [--previous-manifest
FILE]` runs `cargo xtask release …` inside the release shell (`nix
develop .#release --command just release …`, or rustup with the targets
added, for everything but the S3). Steps:

1. **Preconditions.**
   * The tree is clean, and `HEAD` is the commit of tag `vVERSION`
     unless `--dev`.
   * Every crate version equals `VERSION` (D4), and `VERSION` is plain
     `N.N.N`.
   * `just gate` and `just test-qemu` pass, except with `--ci` (D9),
     whose run is the second build of a tag the maintainer already
     tested. Which tests ran goes in the notes, never the manifest.
   * GNU tar ≥ 1.28 and GNU gzip are on `PATH` (`tar --version`), and
     the umask is set to `022` for the run.
2. **A fixed, private build path.** `git archive HEAD` is unpacked into
   `$MICRORAKU_RELEASE_ROOT/src`, by default `/tmp/microraku-release/src`
   (recorded in the manifest).
   * **Why fixed:** the firmware is reproducible only from the same
     checkout path (measured): cargo hashes the absolute path of path
     crates that lie outside a port workspace's root, and the hash
     changes the code. Merging the ports into one workspace would avoid
     it, but ADR 0006 keeps them separate for their targets and linker
     scripts.
   * **Hardened:** the root is created with mode `0700`; the run
     refuses if it exists and is a symlink or not owned by the user,
     and holds a `flock` on it for the whole run, so two worktrees or
     agents cannot clobber each other. The previous run's output is
     moved aside first.
   * **Fresh target dirs** (`$MICRORAKU_RELEASE_ROOT/target`, emptied)
     on every run, not only for `--check`: build scripts that stamp a
     time or read the environment without `rerun-if-env-changed` cannot
     carry a stale value from an earlier build.
3. **A clean environment.** `xtask release` builds the environment of
   each cargo call from scratch instead of inheriting the shell's (the
   justfile's `RUSTFLAGS` breaks the musl link, measured):
   * it unsets `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`,
     `CARGO_BUILD_RUSTFLAGS`, `CARGO_TARGET_*_RUSTFLAGS`,
     `RUSTC_WRAPPER` and `CARGO_BUILD_RUSTC_WRAPPER` (so sccache is off);
   * it sets `RUSTFLAGS` to the remap flags only: the source, the
     target dir, `$CARGO_HOME`, and the toolchain's sysroot and `rust-src`
     (`=/rustc-esp` for the esp toolchain);
   * it passes the linker per target (`CARGO_TARGET_<T>_LINKER=rust-lld`
     for the musl hosts);
   * `SOURCE_DATE_EPOCH` is the commit time, `TZ=UTC`, `LC_ALL=C`;
   * the effective flags go in the manifest's `rustflags`.

   A tier-0 test runs the environment builder with a polluted
   environment (mold flags, sccache, `CARGO_ENCODED_RUSTFLAGS`) and
   checks what each cargo call receives.
4. **Hosts.** The two musl targets (D3). The x86_64 one becomes
   `MICRORAKU_BIN` for every firmware build, so the prelude is compiled
   by the release's own host.
5. **Firmware.** For each `(board, profile)` of `xtask board
   --release-matrix`, which lists both ports' `BoardDef`s, each port's
   build command:
   * RP2: `cargo build --locked --release` in `ports/rp2`, then `xtask
     uf2` (sector-filled);
   * ESP: ADR 0018's build (the stable toolchain for C3/C6, the esp
     toolchain for the S3), then `espflash save-image --merge
     --skip-padding --chip …` (version recorded), and the prelude file
     if D2 needs it.
   * **The S3 is released only from the Nix `esp-rust` package.** Its
     `core` and `alloc` come from `-Zbuild-std` out of the toolchain's
     `rust-src`, path crates outside the workspace: the mechanism
     measured above. With Nix the sysroot is a fixed store path on every
     machine; with `espup` it is `~/.rustup/toolchains/esp`, different
     per user. An S3 image built with rustup is marked "not
     reproducible" in the notes. (Plausible, not yet run; the CI-local
     comparison of D6 is the test.)
6. **Consistency.** These must hold:
   * the D5 `abi` checks;
   * `xtask uf2 --info` on every UF2;
   * every ESP region ends before the next region it must not touch
     (slot A, and the prelude's end before littlefs);
   * every firmware is within its `budgets.toml` flash ceiling;
   * the version strings found in each artifact (the host's
     `--version`, the firmware's `HELLO.firmware` string in `.rodata`)
     equal the release id;
   * **no leak:** every output, and every member of every tarball, is
     scanned for the checkout path, the build root, `$HOME`, `$USER` and
     the host name; any match fails the release.
7. **Licences.** `THIRD-PARTY-LICENSES.txt` lists what each shipped
   artifact links, **per build**: `cargo tree -e normal --target <t>
   --features <the build's board features> --prefix none` (or the
   build's dep-info), so build-only crates (walkdir, termcolor,
   codespan-reporting) are listed separately as "used to build, not
   shipped". Each package gets its name, version and licence
   expression, plus the text of its `LICENSE*`/`COPYING*`/`NOTICE*`
   files from the registry sources. Legacy slash expressions
   (`MIT/Apache-2.0`, `Apache-2.0 / MIT`; 13 of 151 packages today,
   measured) are normalised to `OR` before checking. Added by hand:
   * Rust's standard library (MIT/Apache-2.0, from the toolchain's
     `rust-src`);
   * **musl libc** (MIT; its notice is required) and **LLVM libunwind**
     and the crt objects (`Apache-2.0 WITH LLVM-exception`), linked
     into both hosts;
   * the ESP-IDF 2nd-stage bootloader that espflash bundles (Apache-2.0,
     built from IDF `release/v6.1` at `9a97f6c`, M9 brief §3.2);
   * the vendored MSC class (D11);
   * the playground's third-party web assets, if ADR 0017's site has
     any.

   The step **fails** on a licence expression outside an allow-list
   (MIT, Apache-2.0, `Apache-2.0 WITH LLVM-exception`, BSD-2/3-Clause,
   ISC, Zlib, Unicode-3.0, Unlicense, and `OR`/`AND` of these). This
   gives cargo-deny's licence check without a new tool.
8. **Packaging.**
   * GNU tar `--sort=name --mtime=@$SOURCE_DATE_EPOCH --owner=0
     --group=0 --numeric-owner --mode=go-w,a+rX
     --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime`,
     then `gzip -n -9`
     (https://reproducible-builds.org/docs/archives/); the tar and gzip
     versions go in the manifest;
   * then `manifest.json` and `SHA256SUMS`;
   * then, outside the release directory, `dist/notes/RELEASE-NOTES.md`
     from a template (D4's build-id line, the USB-ID status, the known
     gaps, which tests ran, any non-reproducible file).
9. **`--check`.** A second export into the same fixed path, after
   moving the first output aside, with a fresh target dir. Then a
   byte-for-byte comparison of `SHA256SUMS`. A mismatch fails with the
   differing files. This catches nondeterminism on one machine; the
   comparison between two machines is D6's CI-local check.
10. **Not done by xtask:** signing (D6), tagging, and publishing (D9,
    D13).

**The latent UF2 bug is fixed first** (step 2 of the plan), with a unit
test of a sparse ELF, because RP2040 users who drag and drop would
otherwise flash corrupted firmware silently (M10 brief F2). `just
test-hw` cannot see it, since it flashes over PICOBOOT.

**Build time.** ≈ 3-5 minutes for the whole matrix on this 16-core
machine (ESTIMATE: two hosts ≈ 30 s, eight firmwares at 7-33 s each,
the playground ≈ 10 s (ADR 0017 measured 7.2 s cold)), plus `just gate`
and `just test-qemu`. `--check` doubles the build part.

## D9. The CI workflow, committed but disabled

* **Where.** `tools/ci/release.yml`, outside `.github/workflows/`. Its
  header says what enabling it means and how to do it ("copy to
  `.github/workflows/release.yml`; needs a token with the `workflow`
  scope; runs only when started by hand; costs Actions minutes on a
  private repository"). A `workflow_dispatch`-only file under
  `.github/workflows/` would also never run by itself. The reason for
  `tools/ci/` is the token scope: an agent's push of a workflow file can
  be refused (M10 brief §3, critic).
* **What it does** (TinyGo's shape, `release.md` §1.6):

  ```yaml
  on:
    workflow_dispatch:
      inputs: { version: { required: true, type: string } }
  permissions: { contents: read }
  jobs:
    build:
      runs-on: ubuntu-24.04
      timeout-minutes: 120
      env: { VERSION: "${{ inputs.version }}" }
      steps:
        - run: '[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]'
        - uses: actions/checkout@<sha>
          with: { ref: "refs/tags/v${{ inputs.version }}", fetch-depth: 0 }
        - run: test "$(git rev-parse HEAD)" = "$(git rev-parse "v$VERSION^{commit}")"
        - uses: cachix/install-nix-action@<sha>
          with: { install_url: "https://releases.nixos.org/nix/nix-<pinned>/install" }
        - run: nix develop .#release --command just release "$VERSION" --ci --previous-manifest prev.json
        - uses: actions/upload-artifact@<sha>
    release:
      needs: build
      permissions: { contents: write }
      env: { VERSION: "${{ inputs.version }}", GH_TOKEN: "${{ github.token }}" }
      steps:
        - download the artifact; compare the file list with manifest.json (missing or extra fails)
        - run: gh release create "v$VERSION" --draft --verify-tag --notes-file notes/RELEASE-NOTES.md dist/*
  ```

  * The checkout names the tag: a dispatched run otherwise checks out
    the branch it was started from, shallow and without tags.
  * The input reaches shell code only through `env:` and is validated
    first; no `${{ inputs.* }}` appears inside a `run:` line (GitHub's
    script-injection pattern). The `with: ref` use is not shell.
  * `prev.json` is fetched with `gh release download` of the previous
    tag (`git describe --tags --abbrev=0 "v$VERSION^"`), when one
    exists.
  * Every action is pinned by commit SHA, and the Nix version by
    `install_url`.
* **Excluded:** signing (the key never leaves the maintainer:
  `SHA256SUMS.minisig` is uploaded by hand after D6's comparison),
  `--check` (the comparison with the maintainer's build replaces it),
  `just gate` and `just test-qemu` (they passed locally at the tag),
  attestations, macOS and Windows jobs, any `push` or `tag` trigger.
* **Cost.** A private repository's `ubuntu-24.04` runner has 2 cores,
  not 16. One build of the matrix there: ≈ 25-40 minutes (ESTIMATE:
  ≈ 8× the 3-5 compile minutes measured on 16 cores, plus Nix setup and
  the ≈ 180 MB esp toolchain, which is not in cache.nixos.org).
  × $0.006/min ≈ **$0.15-0.25, budgeted as ≈ $0.20-0.30 per run**.
  Free on a public repository. `timeout-minutes: 120` caps a stuck run.
* Enabling it is the user's decision (D13).

## D10. The first five minutes

The target flow after M10, for someone with repository access. On a
drive board it starts with **nothing installed** (CircuitPython's path);
the host tool comes second. `README.txt` and `docs/getting-started.md`
lead with that path.

1. **Get the release.** `gh release download v0.1.0 -R opsbr/microraku
   -D microraku-0.1.0`. Optionally verify with `minisign -Vm SHA256SUMS
   -p minisign.pub`.
2. **Drive boards, no host tool** (Pico 2, Pico full, S3 once proven):
   * hold BOOTSEL, plug in, drag `microraku-0.1.0-pico2.uf2` onto the
     `RP2350` drive;
   * the `MICRORAKU` drive appears with `main.raku`, a canned program
     that blinks the board's `LED` (`Pin.new('LED', :out)`, ADR 0018
     D11's logical pin) and prints one line per second, forever;
   * open `main.raku` in any editor, save, and the new program runs
     (D11). Output: any serial terminal on the console port, or
     `microraku console`;
   * compile errors and crash loops also show as LED codes (D11), so a
     drive-only user sees that something is wrong.
3. **The host tool.** Unpack the host archive and put `microraku` on
   `PATH`. Run `microraku --version`.
4. **`microraku doctor`** (new; read-only, never changes the system).
   It reports, each with a one-line fix:
   * the OS and the host's release id;
   * on Linux:
     * whether a MicroRaku udev rule is installed (`/etc/udev/rules.d/*`
       or `/usr/lib/udev/rules.d/*` naming `1209`);
     * whether the user is in `dialout`/`plugdev` in `/etc/group` but
       not in this login ("log out and in"; `hostdist.md` §2 saw exactly
       this);
     * the `uaccess` ACL on each candidate tty;
     * whether ModemManager is running;
     * a mounted `MICRORAKU` volume without `flush` or `sync` in
       `/proc/mounts` (Linux write-back can then delay a save by up to
       ≈ 30 s, `msc.md` §6);
   * whether `picotool`, `espflash` and `minisign` are on `PATH`
     (optional tools);
   * each connected candidate board: the port, VID:PID, `HELLO` (board,
     chip, repl, release), and whether it matches the host;
   * USB-UART bridges from the manifest's `usb.bridge` lists (listed,
     never opened: "use `--board /dev/ttyUSB0`");
   * an RP2 BOOTSEL drive if mounted (`INFO_UF2.TXT`).

   The release archive ships `60-microraku.rules`, generated from the
   manifest's `usb` lists: the MicroRaku VID:PID(s) for the tty and for
   the drive's **block device** (`SUBSYSTEM=="block"`, `uaccess`,
   `plugdev`); RP2 BOOTSEL `2e8a:0003` and `2e8a:000f`; ESP `303a:1001`;
   the bridges; `ID_MM_DEVICE_IGNORE` for all of them. Its install line
   (and the NixOS `services.udev.extraRules` form) is printed by `doctor`
   and in `README.txt`.
5. **`microraku flash [--board PORT|auto] [--release DIR] [--file F]
   [--drive PATH] [--yes]`** (new). It picks the manifest entry
   from `HELLO` (board, repl), or from `--file`, or, for a board without
   MicroRaku, asks the user to name the board (`--board-name pico2`).
   * **Checks first** (D6): the manifest and each file's sha256 (and
     the signature when minisign is present); the file's chip against
     `HELLO.chip`; a warning if the board's release differs from the
     file's; and the **layout**: the board's flash plan CRC and flash
     size (from `INFO`, or `espflash board-info` for a board without
     MicroRaku) against the manifest's `flash_layout` and `flash_size`.
     A different size refuses. A different layout names what is lost
     ("the installed program and the drive will be erased; save
     main.raku first") and refuses unless `--yes` is given.
   * **RP2.**
     1. If MicroRaku answers, send `bootsel` (the console command;
        `docs/board.md:154-157`), after the drive's cache is flushed
        (D11).
     2. Wait up to 10 s for a mounted volume whose `INFO_UF2.TXT` has
        the chip's `Board-ID` (`RPI-RP2`, `RP2350`; a white-labelled
        board needs `--drive PATH`).
     3. Copy the UF2 there and `fsync`. The boot ROM reboots after the
        last block, so an I/O error after the copy is expected; success
        is judged by the board's `HELLO` afterwards.
     4. If no volume is mounted (headless Linux) and `picotool` is on
        `PATH`, use `picotool load -x` instead. Otherwise say how to
        mount the drive or install picotool.
     5. Wait for the board's console to come back, then print its
        `--info`.

     Both tools are external, like `curl` for `pkg`.
   * **ESP.** `espflash write-bin --chip <manifest chip> 0x0 <file>`
     (and the prelude region when D2 needs it, first), with the flash
     mode from the manifest. `--chip` makes espflash refuse a board of
     another chip.
     * **Which port.** If the board shows a USB-UART bridge from its
       `usb.bridge` list (the S3 DevKitC's UART port), `flash` uses it:
       espflash's normal DTR/RTS auto-reset. Otherwise the USJ
       (`303a:1001`) resets into the ROM loader.
     * For a single-port S3 running the OTG console (the XIAO, D11),
       `microraku flash` first sends the tether command `bootloader`.
       The firmware flushes the drive, hands the PHY back to the USJ and
       keeps running (`s3-usb.md` §3.3, UNVERIFIED). The host then
       waits for `303a:1001` and runs espflash.
     * The fallback is printed: hold BOOT, press RESET.
     * If espflash is missing, the command points to espflash's prebuilt
       release binaries or `cargo binstall espflash` (a `cargo install`
       needs a Rust toolchain and libudev headers).
6. **Check.** `microraku --board auto --info` prints the release id,
   board, chip, REPL kind, and whether a drive is present.
   * **How `--board auto` finds a board.** On Linux it matches the sysfs
     VID:PID of `/dev/ttyACM*` against the MicroRaku IDs and
     `303a:1001`, then confirms with `HELLO`. On macOS it lists
     `/dev/cu.usbmodem*` and confirms with `HELLO`. **USB-UART bridges
     (`ttyUSB*`) are never probed**: opening one can reset the chip
     through DTR/RTS. A board whose console is a bridge needs `--board
     PORT`, and `doctor` says so. M10 releases no such board.
   * **Several matches** are listed and refused, so the user picks one.
   * This replaces today's match on by-id names containing
     `microraku`/`pico`, which can never find an ESP board (M10 brief
     F6).
7. **`microraku console [--board PORT|auto]`** (new). A plain
   passthrough to the standalone REPL: it raises DTR and never enters
   framed mode, so the drive's reloads are not deferred (D11). Ctrl-]
   quits. It is the documented way to watch a drive board's output.
8. **Edit loop on every board: `microraku watch FILE.raku`** (new).
   * It compiles on the host (modules, packages, every limit of the
     host compiler) and installs with autorun through the
     power-loss-safe ADR 0010 path. Then it runs the program and streams
     its console output.
   * It polls the mtime and size of every file the compile read (the
     program, its modules, `microraku.lock`) every 250 ms, with a 300 ms
     debounce, and recompiles on a change. An image identical to the
     installed one is not reinstalled.
   * Compile errors print and the board keeps running the last good
     program. Ctrl-C ends `watch`; the installed program stays
     installed.
   * No new crate: polling instead of inotify/FSEvents.
   * It works on tethered-only boards and on the C3/C6, where it is the
     only save-and-run loop (D12), and for programs too big for the
     drive's on-board compile.
9. **REPL.** `microraku console` or any terminal (the standalone REPL,
   ADR 0012), or `microraku --board auto` (tethered).

`examples/blink.raku` moves to `Pin.new('LED', :out)` as ADR 0018 D11
plans, so the same file blinks on every board.

## D11. The USB drive: "save `main.raku` and it runs"

### Options

| Option | Where it works | For | Against |
| --- | --- | --- | --- |
| **(a) FAT in its own region, host-writable, board read-only; compile on change** (chosen) | RP2040 (full profile), RP2350, ESP32-S3 (OTG) | the prior art's model (CircuitPython's default, picoperl); the board never writes the FAT, so the host's cached FAT never goes stale; the running program lives in a slot installed power-loss-safe (ADR 0010), so a corrupted drive loses source, never the program | MSC class not released; FAT is not power-loss safe (source only, mitigated by the layout below); flash wear on the FAT/root blocks (CircuitPython and picoperl accept it); the board compiles only small files |
| (b) littlefs + a virtual FAT view | — | one filesystem for host and board | pico-littlefs-usb: 16 files per directory, OS write orders reverse-engineered, 1,894 lines; ghostfat ignores FAT writes (`msc.md` §7). Untestable without traces of each OS |
| (c) No MSC: `microraku watch` + Web Serial only | every chip | no firmware change, power-loss safe, works tethered | not "save and it runs" without a host tool; the request asks for the drive where the chip can do it |
| (d) FAT region seeded without firmware support (`picotool bdev cp`, a FAT image in a UF2) | RP2 | no firmware MSC | a side door, not a workflow (`release.md` §0.6) |

(a) is the drive. (c) is also delivered, as `watch` (D10), on every
board. (d) is documented only as a recovery trick.

### Where it exists

| Board | Drive | Why |
| --- | --- | --- |
| Pico 2 (RP2350) | **yes**, 1 MiB | full profile, 1,912 KiB littlefs |
| Pico (RP2040), full profile | **yes, if** ADR 0014 D3's acceptance floor (≥ 48 KB GC heap free after boot) still holds with the drive's RAM; else no, and `INFO`/banner say `drive: none` | ≈ 6-7 KiB more `.bss` (ESTIMATE, `s3-usb.md` §7) against ≈ 82 KB free (ADR 0014 ESTIMATE); 256 KiB of 632 KiB littlefs |
| Pico, tethered profile | **no** | no compiler on the board; the banner already sends users to `microraku --board` (ADR 0014 D3) |
| ESP32-S3 boards | **yes**, 1 MiB `mr_drive` partition, **once the OTG console passes tier 2** on a real S3; until then the S3 ships ADR 0018's USJ console without a drive | the only ESP in scope with USB OTG; UNVERIFIED without a board |
| ESP32-C3, ESP32-C6 | **impossible** | fixed-function USB-Serial-JTAG (D12) |

### Flash

* **RP2.** `FlashPlan` gains an optional `drive` region at the **end of
  flash**, taken from littlefs. littlefs holds no data yet ("files and
  modules (later)", `ports/common/src/layout.rs:22`), and its offset does
  not move, so the slots, headers and prelude keep their addresses.
  * Pico 2: drive `0x30_0000`-`0x40_0000` (1 MiB), littlefs 888 KiB.
  * Pico: drive `0x1C_0000`-`0x20_0000` (256 KiB), littlefs 376 KiB.
  * `FlashPlan::validate` checks the new region; the tests that pin the
    tables are updated (an amendment to ADR 0014 D5 and the RP2350 plan).
* **ESP32-S3.** The `mr_drive` partition (request 2 of D2), `0x30_0000`,
  1 MiB. The board reads it with esp-storage's `read`, **not through the
  MMU mapping**: esp-storage invalidates the cache only after encrypted
  writes (`s3-core.md` l.265; M9 brief F10), so a mapped view could
  show stale lines after a flush. Flash writes turn the cache off, which
  makes PSRAM unreachable, so the sector cache and every buffer on the
  write path live in internal RAM (`s3-core.md` §5.4).
* **Confined writes.** The drive gets its own flash handle, limited to
  `plan.drive` in code, as the program store's handle is limited to the
  slots and headers (`ports/rp2/src/flash.rs:13-15`). SCSI READ/WRITE
  beyond the capacity answer ILLEGAL REQUEST / LBA OUT OF RANGE, so an
  LBA bug cannot reach the firmware or the prelude.

### Format: a layout that survives a torn erase

Unplugging a bus-powered board is a power loss, and Linux rewrites the
boot sector on every mount and unmount (measured behaviour, read). With
CircuitPython's dense layout one 4 KiB erase block holds the boot sector
and most of FAT1. M10's canned layout puts each kind of metadata in its
own erase block:

| Area | Sectors (512 B) | Bytes | 4 KiB block |
| --- | --- | --- | --- |
| Boot sector + 7 reserved | 0-7 | 4 KiB | 0 |
| FAT1 (8 sectors, 1 used) | 8-15 | 4 KiB | 1 |
| FAT2 | 16-23 | 4 KiB | 2 |
| Root directory, 128 entries | 24-31 | 4 KiB | 3 |
| Data: clusters of 8 sectors (4 KiB), block-aligned | 32- | rest | 4- |

FAT12, label `MICRORAKU`. 1 MiB gives **252 clusters**, the Pico's
256 KiB **60 clusters** (both far under FAT12's 4,085). Every file
takes at least 4 KiB, ample for source files. A torn erase then damages
at most one area: a file, one FAT copy, the root directory, or the boot
sector.

* **The board formats only an erased region.** At boot, before USB is
  presented (Windows would otherwise offer to format a half-written
  region; L4 of the review):
  * a valid boot sector: use it, whatever the label (a renamed volume
    is fine);
  * block 0 blank or invalid, but FAT1's media bytes match the canned
    geometry: rewrite only the canned boot sector;
  * the whole metadata area (blocks 0-3) erased: write the canned image
    (metadata blocks and the files' clusters only, not an erase of the
    whole region, which would take ≈ 11 s);
  * otherwise: present the drive as it is, `INFO` says `drive: damaged
    (:drive format yes)`, and the host may repair or reformat it.
* **The canned image** (ESTIMATE ≤ 8 KiB in the firmware, built by
  `xtask drive-image`) holds:
  * `README.txt`;
  * `main.raku`: the drive's own program, `Pin.new('LED', :out)`, one
    toggle and one printed line per second, forever (< 1 KiB, under
    every board's limit);
  * the inhibit files CircuitPython uses: `.metadata_never_index`,
    `.Trashes`, `.fseventsd/no_log`, `.Trash-1000`
    (`supervisor/shared/filesystem.c:383-395`).
* **A host may reformat** as FAT12 or FAT16 with any geometry; the
  reader handles both. The torn-erase protection is then the host's.
* Reflashing the firmware never touches the region (a UF2 or ESP image
  covers only firmware and prelude), so the user's files survive
  updates. A release that moves the region says so (D5 `flash_layout`).

### USB

* **Composite device: CDC-ACM first (the console and tether, as today,
  interface 0, so `…-if00` names keep working), then one MSC LUN**
  (bulk-only transport, SCSI transparent).
  * The configuration descriptor is ≈ 106 B: embassy-usb 0.6.0 adds an
    IAD to every function when `composite_with_iads` is set
    (`builder.rs:248-256`). It must stay under 128 B, because the
    released `embassy-usb-synopsys-otg` mishandles EP0 transfers of
    128 B or more (`s3-usb.md` §0.1). The descriptor is built at run
    time, so a host test with a fake driver checks it, not a `const`
    assertion.
  * Endpoints: RP2 has 16; on the S3, CDC + MSC + EP0 use 4 of the 5 IN
    endpoints, so a third function would not fit.
  * **bcdDevice encodes the interface set** (CDC only, CDC + MSC), since
    Windows caches drivers per VID/PID/bcdDevice and the test ID is
    shared by the tethered and the drive builds.
* **The MSC class is vendored.** embassy's device MSC class (BOT +
  SCSI + `SectorCache`, from embassy git `6179f1e`, MIT/Apache-2.0,
  2,239 lines with docs) is ported to embassy-usb 0.6.0 / driver 0.2
  with the ~15 mechanical edits that `s3-usb-probe/src/msc/` measured,
  plus two changes of ours (budgeted in plan step 6, more than the
  mechanical port):
  * **the flush moves out of the class** into thread mode, with the
    cache states of the write path below;
  * **eject is not the end:** after START STOP UNIT with eject, the
    class keeps serving BOT and answers TEST UNIT READY with NOT READY /
    MEDIUM NOT PRESENT (the ≈ 20-line patch of `s3-usb.md` §4.1),
    instead of returning from `run()` with `StopReason::Ejected`. If
    `run()` stopped, Linux's polling would time out and usb-storage
    would reset the whole device, the console included. A later
    re-plug or `:drive format` brings the medium back.
  * **Why not depend on embassy git:** it needs driver 0.3, which no
    HAL we use implements, and Rust 1.100.
  * **Why not `deluge-usb-classes`:** it uses `AtomicU64`, which does
    not compile for our targets, and needs 64 KiB of buffers.
  * **Why not `usbd-storage`:** it is another USB stack.
  * **Upstream:** when embassy-usb releases MSC on a driver our HALs
    implement, the vendored copy is replaced (Later work).
  * Vendoring is code, not a crates.io dependency. This ADR is its
    record. The licence notice goes in the file headers and in
    `THIRD-PARTY-LICENSES.txt`.
* **A new shared crate, `port-usb` (`ports/common/usb`, `no_std`):**
  * it holds the vendored MSC class and the CDC console code that
    `ports/rp2/src/usb.rs` has today, made generic over the
    embassy-usb driver (only the driver construction is chip-specific,
    `s3-usb.md` §0.2);
  * it may depend on `embassy-usb` 0.6 and `embassy-usb-driver` 0.2
    (already in `ports/rp2`'s tree) and `port-common`;
  * `ports/rp2` and `ports/esp` depend on it;
  * AGENTS.md's crate table gains the row.
* **The S3's OTG console.** M10 adds a `UsbOtg { dp: 20, dm: 19 }`
  console to ADR 0018's board definitions (its reserved
  `Console::UsbOtg`), through esp-hal's `embassy-usb-synopsys-otg`
  driver (enabled by esp-hal's OTG support; listed here as the new
  transitive crate).
  * OTG builds send panic output to UART0 (our own writer; ADR 0018
    has no esp-println), because a USJ writer would write to the
    detached USJ (`s3-usb.md` §3.2).
  * The tether gains a `bootloader` command: flush the drive,
    soft-disconnect OTG, clear `RTC_CNTL` `sw_usb_phy_sel`, keep running,
    so that espflash finds the USJ (`s3-usb.md` §3.3, UNVERIFIED).
  * BOOT + RESET always recovers the board.
  * The docs say which port carries the drive: the DevKitC's "USB"
    port (OTG), not its "UART" port.
* **USB IDs.** A composite device needs its own PID. Until real IDs
  exist, every release uses the test ID and says "not for
  redistribution" (D5's `usb_ids`). Applying is the user's step (D13):
  * Raspberry Pi's PID form for RP2;
  * Espressif's `usb-pids` issue for the S3, where eligibility of a
    private repository is UNVERIFIED;
  * pid.codes once the repository is public.

### The board side: policy and races

All of this is pure logic in `port_common::drive`, with no
dependencies, tested on the host with `hal-fake`'s virtual clock:

* **Who writes.** Only the host writes the drive. Raku has no file API
  in PROFILE.md, and the board writes the region only when formatting
  (above, and `:drive format yes`). So no write from the board can race
  the host's cached FAT, which is the picoperl problem (`msc.md` §5).
* **The write path.** SCSI WRITE(10) data goes into a one-sector (4 KiB)
  cache in RAM with three states: idle, dirty, flushing.
  * The erase and program run **in thread mode at the next VM idle
    point** (the scheduler waiting on a timer or an event, or between
    slices of a busy program), at most 100 ms after the write, inside
    the flash-write critical section the program store already uses. On
    RP2 XIP is off and interrupts are disabled while writing
    (`ports/rp2/src/flash.rs:4-12`), so timers and pin-edge tasks stall
    too; on the S3 the cache is off.
  * A write to the sector being flushed, or to another sector while the
    cache is dirty or flushing, waits (the USB transfer NAKs) until the
    flush is done. Erase and program are one step for the cache: the
    state leaves "flushing" only after both.
  * **An unchanged block is not written**: the flush compares the cache
    with flash first and skips erase and program when they are equal
    (picoperl `flashfs.c:76-87`).
  * **A boot-sector write that changes only the state byte** (0x25 on
    FAT12/16, Linux's dirty flag) is acknowledged and dropped.
  * SYNCHRONIZE CACHE and START STOP UNIT send their status only after
    the flush completes, so "safe to remove" is true.
  * The cache is flushed before every software reset (`bootsel`,
    `:drive format yes`, the safe-boot reset, the S3's `bootloader`
    hand-back) and before every drive read by the board.
  * **Cost:** a W25Q sector erase is typically 45 ms, at most 400 ms,
    plus up to 16 page programs: ≈ 60 ms per changed 4 KiB block of
    pause for a running program, while the host writes (ESTIMATE,
    UNVERIFIED). That is 7-60× M7's GC pause target (ADR 0015). A
    `[drive]` budget records p99 and max on the Pico 2 in tier 2, and
    the docs say: real-time programs use `watch`, or eject the drive.
    Flushes are not deferred beyond 100 ms: a host write that waits
    longer than Linux's 30 s SCSI timeout would reset the device.
* **What counts as a change.** A WRITE(10) to an LBA at or above the
  first FAT sector counts; writes to the boot sector and the reserved
  sectors do not (CircuitPython, `usb_msc_flash.c:453-458`).
* **When the host is done.** After **1,000 ms** without content writes
  (between CircuitPython's 750 ms and picoperl's 1,500 ms), the board
  reads `/MAIN.RAKU` (8.3 or long name, ASCII case-insensitive) and
  takes its CRC-32. **Only if the CRC differs from the baseline** does
  it reload. So Windows' writes after mounting, Spotlight, and a save of
  identical content do nothing (picoperl's hash rule).
* **The baseline at boot** (review H2, finding 10):
  * if the installed image carries `?drive <crc>`, the baseline is that
    CRC; otherwise it is the CRC of the current `main.raku`, computed at
    boot without acting on it (so an `--install`ed program is not
    replaced by an unchanged `main.raku`);
  * if the installed image carries `?drive <crc>` and `main.raku`'s CRC
    differs (saved and unplugged before the install, or run from RAM
    only, below), the board compiles and installs `main.raku` at boot;
  * if the installed image carries `?drive <crc>` equal to `main.raku`'s
    CRC but its `?abi` no longer matches (a firmware update changed the
    build id), the board recompiles `main.raku` once, so a drive board
    keeps running its program after `microraku flash`;
  * the crash-loop rule below applies to both boot compiles;
  * the first-boot compile happens only on the boot that wrote the
    canned image, not whenever the store is empty (so `--uninstall`
    stays uninstalled).
* **The running program is not stopped at the first write.** It runs
  until the quiet period ends and the CRC has changed. CircuitPython
  stops at once, but it reloads on every content write; with the CRC
  rule, stopping first would leave a program stopped after a metadata
  write.
* **Reload: run from RAM first, install once stable** (review M2).
  1. Stop the job (as Ctrl-C does) and drop its VM.
  2. Copy `main.raku` into the Rust heap (FAT clusters need not be
     contiguous) and compile it in a fresh session, with the board's
     limits (ADR 0012/0014: `max_depth`, the Rust-heap reserve, the
     stack floor; `use` sees the prelude's modules only).
  3. On success:
     * if the installed image has no `?drive` (the first save after an
       `--install` or `watch`), or the image is larger than
       `max_ram_image`: install at once into the spare slot
       (power-loss safe) with the metadata global `?drive <crc>`
       (`DEFINE`-only, `?` names need no format change, ADR 0013), and
       run it;
     * otherwise run it from RAM (`Runtime::run_source`, ADR 0017 D1)
       and install it after the source has been unchanged for **30 s**,
       or at once when the program ends. A crash before that leaves the
       previous drive program installed, and the boot baseline rule
       recompiles the new source at the next boot.
  4. On failure, print the compiler's `===SORRY!===` report on the
     console, keep the previous program installed but not running, and
     show the error LED code. `INFO` key `drive` shows `error
     main.raku:12: …`.

  Console lines: `main.raku changed: compiling (2,341 bytes)` and then
  `running` / `installed` or the error.

  **Wear.** An install erases the program store's alternate header
  sector, so each header sector is erased once per two installs. With
  installs at most every 30 s, 100,000 cycles last ≥ 1,600 hours of
  continuous editing (ESTIMATE); installing on every autosave (VS Code's
  ≈ 1 s `afterDelay`) would have worn them in ≈ 280 hours. The FAT,
  directory and file blocks are still written on every save: at one
  save every 5 s, ≈ 140 hours of autosave reach 100,000 erases of the
  directory block (ESTIMATE, the CircuitPython situation).
  `docs/getting-started.md` warns against autosave on the drive.
* **Limits** (review H1). The board compiles what fits its Rust heap:

  `drive_max_source` × (1 + densest compile bytes per source byte) +
  image ≤ Rust heap − idle − guard

  With ≈ 43 B per source byte at the densest (ADR 0012/0014), that is
  **≈ 1 KiB on the Pico** (64 KiB, ≈ 10.7 KB idle, 8 KiB guard: ADR
  0014's guaranteed 1 KiB per input), **≈ 2.5 KiB on the Pico 2**
  (128 KiB, ≈ 12 KB idle), and ≈ 1 KiB on the S3 (64-72 KiB, ADR 0018
  D7) unless PSRAM changes the split (ESTIMATE all; step 6 measures and
  sets them in `BoardDef`'s run-time part). Typical programs of
  ≈ 27 B per byte compile up to about 1.5× these sizes, but only the
  limit is promised.
  * A larger `main.raku`, or a `use` of a module that is not in the
    prelude, is refused with a message that points to `microraku
    watch`, which compiles on the host with `lib/` and packages. An
    out-of-memory error during the compile names `watch` too.
  * A tier-1 v6m test (Pico split) runs the reload path on a dense
    `main.raku` of exactly `drive_max_source`.
* **Suspended only while someone is using the session.** While a
  framed tether session is open, or a REPL line is half typed,
  compiling or running, a change is only noted (`main.raku changed;
  reloads when this session ends`). It is applied when the session
  closes or the REPL is back at an empty prompt. At an idle REPL prompt
  (`microraku console`, any terminal) the reload happens at once: that
  is the main flow.
* **Last writer wins.** A host `--install`, or `watch`, installs an
  image without `?drive`. The drive only reacts to new host writes, so
  a later drive save replaces it (installed at once, step 3), and a
  later `--install` replaces the drive's program. At boot the board
  runs the installed program, except for the baseline rules above.
* **Safe mode.**
  * ADR 0010/0014's safe boot is unchanged: after three crash resets
    autorun is skipped, and the banner says so.
  * With a drive, a crash loop also records the crashing source's CRC.
    That source is not compiled or run again until `main.raku` changes,
    the picoperl rule (`main.c:780-806`). Because USB and the drive stay
    up while the program crashes or loops, the fix is to save the file
    again. Embassy's USB runs in the interrupt executor while the VM
    runs in thread mode, so a Raku `loop { }` does not starve it.
* **Status LED.** While no program runs, the board shows a code on
  `BoardDef.led` (a WS2812 shows it in one colour): 2 blinks repeated
  for a compile error, 3 for a crash loop, 4 for a damaged drive. It is
  not a FAT write. A running program owns the LED as today.
* **`:drive format yes`** is a console command and a tether request
  (`microraku --board auto --drive-format`, which asks first). It writes
  the canned image and **reboots**, so the host drops its cached FAT on
  re-enumeration. This is the recovery for a FAT that Windows corrupted
  (CircuitPython's `storage.erase_filesystem()`).
* **The FAT reader.** It is in the repo (`port_common::drive::fat`):
  read-only, FAT12 and FAT16 (a host may reformat as either), the root
  directory, long names, ASCII case folding, every geometry. It avoids
  `to_uppercase`, which pulled 13.5 KB of Unicode tables into
  `file_allocation_table` (measured, `s3-usb.md` §5). ESTIMATE 1.5-3 KB
  of code.
  * `embedded-sdmmc` refuses FAT12.
  * `fatfs`'s no_std 0.4 is unreleased.
  * `file_allocation_table` costs 22 KB and is 2 days old.

  If board-side writes are ever needed, `file_allocation_table` is the
  candidate, measured then.

### Costs (ESTIMATE)

* **Flash** ≈ 13-16 KB of code on thumbv6m: the MSC class 10 KB
  (measured), the FAT reader 1.5-3 KB, the policy and glue 1-2 KB, the
  descriptors < 0.5 KB. Plus the canned image ≤ 8 KiB. That is ≈ 2.5%
  of the Pico 2 firmware, inside the Pico's ≈ 165-170 KB headroom (the
  measured v6m overhead is +4.3%, `budgets.toml`
  `vm_compiler_bytes_v6m_max`). Tracked by the existing `[flash]` keys.
* **RAM** ≈ 6-7 KiB static on RP2: the 4 KiB cache, a 512 B block
  buffer, the CDC/MSC endpoint buffers and the policy state. During a
  reload the source copy (≤ `drive_max_source`) lives in the Rust heap,
  inside the Limits formula. Trivial on the S3.
* **The host side** is new `microraku` subcommands only.

## D12. ESP32-C3/C6 (and every board): no drive

* **`microraku watch`** (D10) is the save-and-run loop on the C3 and
  C6, over the USJ console and the ADR 0010 install. It is the same
  loop as on every other board, and an M10 exit criterion where a board
  exists (the C3/C6 tier 2 stays UNVERIFIED until the user buys boards).
* **Flashing**: `microraku flash` → `espflash` (D10).
* **Opening the USJ.**
  * On Linux, opening and closing `303a:1001` should not reset the
    chip: cdc-acm raises DTR and RTS together and never passes through
    RTS=1/DTR=0 (M10 brief F6; ADR 0018 D5; read, not run).
  * Windows and macOS are UNVERIFIED and not shipped (D3).
  * ADR 0018 settles this on hardware. If an open resets the chip,
    `watch` and `--board` need termios FFI on Unix (`hostdist.md` §2
    option B), which is M9's change, not M10's.
* **Web Serial is Later work.** The playground as a `--board` client
  (ADR 0017's later work) would be a no-install loop for every chip:
  Chrome/Edge 89+, Firefox 151+, not Safari.
  * The page must call `setSignals({ dataTerminalReady: true,
    requestToSend: true })` without passing through RTS=1/DTR=0, and
    open with a 64 KiB buffer.
  * `http://127.0.0.1` is a secure context, so `just playground-serve`
    works while the repo is private.
  * Not an exit criterion: it needs the tether client in JS or wasm,
    and browser tests that nobody can run here (M10 brief §5).
* **Over the air** (Wi-Fi/BLE file transfer, CircuitPython's answer on
  these chips) is out of scope until a radio milestone.

## D13. What is verified locally, and what needs the user

| Item | By | How |
| --- | --- | --- |
| Release id, build id, messages, per-image format check, manifest checks, release environment builder, licence allow-list, UF2 sector fill, FAT reader, drive policy (baseline, RAM-first, crash loop, flush states), MSC class and descriptor against a fake driver, `watch`, `console`, `doctor` (logic), `flash` (manifest selection, layout check, basename check) | agents, tier 0 | `just gate`; the simulated board for `watch`, `console` and `flash`'s tether part |
| The drive policy end to end without USB, and `drive_max_source` | agents, tier 1 | a test-only tether request on the QEMU and simulator boards that feeds block writes into the same policy and compile path; the dense source at the limit on the v6m lane (QEMU `mps2-an505` has no USB device) |
| Reproducibility on one machine | agents | `just release 0.1.0 --dev --check` (host and RP2 firmware: same path measured identical; ESP UNVERIFIED until run) |
| Reproducibility across machines | **the user**, at each release | D6: compare the local and CI `SHA256SUMS` before signing |
| Pico 2 in tier 2 | agents, **after the user's udev step** (below) | `tools/run-hw` adds: (1) the release UF2 written raw to the BOOTSEL drive's block device with `dd oflag=direct` to a data-area LBA (the boot ROM takes UF2 blocks from any sector; it reboots after the last block, so the write's exit status is ignored and success is judged by `HELLO`), then boot and `--info`; (2) `microraku flash` from a running board; (3) the drive, with the console read in plain mode (`microraku console` or a raw tty reader, never a framed session): `mcopy -o main.raku` to the MICRORAKU block device, `sync`, the program's output within 3 s for a ≤ 1 KiB file (the measured figure recorded); an identical save does not reload; a compile error is reported and the old program stays installed; a crash loop waits for a change; a framed session defers a reload; a firmware update with another build id keeps `main.raku` running; `udisksctl unmount`/`power-off` leaves the console up; the `[drive]` pause budget; (4) `watch` with an edited file. Each step first checks that nothing auto-mounted the drive |
| Pico 1 in tier 2 | agents, if a Pico 1 is on the runner (M6 puts one there) | the same, with the drive only if the D3 floor holds |
| Desktop mount behaviour (GNOME/udisks, Finder, Explorer) | the user, by hand | a checklist in `docs/release.md`; Linux by an agent where a seat session exists |
| ESP images build, `espflash` accepts them | agents | `xtask release` (`save-image`); ADR 0018's tier 1b boots the S3 image on Espressif QEMU with a UART0 console |
| ESP tier 2 (C6, C3, S3 OTG + drive, `bootloader` hand-back) | **UNVERIFIED** until the user buys boards | recorded as a gap in `docs/milestones.md` |
| Windows, macOS hosts | the user, if they have the machines | not shipped in M10 |
| The runner's block-device access | **the user** | a `SUBSYSTEM=="block"` rule for the BOOTSEL and MicroRaku IDs in NixOS `services.udev.extraRules`, then a re-login (the session's groups are `users,wheel`; block devices are `root:disk 0660`; today's `70-microraku.rules` covers only the usb and tty nodes) |
| Minisign key, signing, `minisign.pub`, key rotation | **the user** | D6 |
| USB PIDs (Raspberry Pi, Espressif, pid.codes) | **the user** | D11 |
| Tagging `vX.Y.Z`, the version bump after it, `gh release create`, enabling the workflow, making anything public, registering `zef:microraku` | **the user** | D4, D9; `docs/release.md` lists the commands |

## Implementation plan (M10, in order)

M10 starts after M9 (the ESP ports and their board definitions) and M8
(the playground's `run_source`, `install_source` and site).

1. **Versions, build id and messages.**
   * `MICRORAKU_RELEASE` through `option_env!`; `microraku --version`;
     the banner; `HELLO.firmware` and the `INFO` key `release` on every
     board;
   * the version check across crates and the plain-`N.N.N` test;
   * `build_id` over names, the opcode table and `VM_ABI`, with the
     opcode-table pin test;
   * release-worded messages and the per-image format check in
     `tether::client` (D7).

   Exit: `just gate`; tether tests for each D7 row, including a 1.2 image
   from a 1.3 host and two `-dev` sides; QEMU tether checks pass.
2. **UF2 correctness.** Sector filling for every family; `xtask uf2
   --info` checks (D2, D8); a unit test with a sparse ELF; the tier-2
   step that writes the release UF2 raw to the BOOTSEL block device.
   Exit: the Pico 2 boots from the raw-written file in `just test-hw`,
   and the Pico 1 too if attached (after the user's udev step, D13).
3. **`xtask release` and `just release`.**
   * the hardened fixed build path, fresh target dirs, the clean
     environment builder (and its polluted-environment test);
   * the musl hosts;
   * the RP2 matrix from `xtask board --release-matrix`;
   * the manifest with the `abi`, region and layout fields and checks;
   * the leak scan, `SHA256SUMS`, the per-build licences with the
     allow-list, the archives, the notes outside the set, `--check`;
   * `devShells.release` (targets appended, `inputsFrom` the default
     shell) and `packages.default` (`-p port-host`, no check,
     `MICRORAKU_RELEASE` from `self.rev`) in the flake.

   Exit: `just release 0.1.0 --dev --check` passes, with every RP2 file
   and both hosts byte-identical and the leak scan clean; the static
   hosts run `microraku --version`, the aarch64 one under
   `qemu-aarch64`; `nix build .#default` builds the host.
4. **ESP images.** The ESP lines of the matrix (the S3 from `esp-rust`
   only); `save-image --merge --skip-padding`; the prelude file if ADR
   0018 keeps the prelude after the slots; the region checks. Exit:
   every released ESP board of ADR 0018 has its files; `--check`
   reproduces them or the notes record which do not; tier 1b boots the
   S3 image if ADR 0018 brought tier 1b in.
5. **Host UX.**
   * `microraku doctor`, `flash` (checks, layout and size, ports,
     espflash `--chip`), `console`, and `--board auto` by VID:PID and
     `HELLO` (Linux sysfs; macOS `cu.usbmodem*`; never bridges);
   * `60-microraku.rules` generated from the manifest;
   * `microraku watch`.

   Exit: tier 0 with the simulated board; on the Pico 2 in tier 2,
   `flash` from BOOTSEL and from a running board, `console`, and
   `watch` with a recorded save-to-running latency.
6. **The drive on RP2.**
   * `port-usb` (the CDC console moved, the vendored MSC class with the
     thread-mode flush and the eject patch);
   * `port_common::drive` (FAT reader, policy, the erase-block layout,
     canned image, LED codes) and `xtask drive-image`;
   * `FlashPlan`'s `drive` region and its confined flash handle;
   * the composite device (CDC first, bcdDevice per interface set);
   * `?drive`, the boot baseline, RAM-first reloads, `INFO` key `drive`,
     `:drive format yes`;
   * `drive_max_source` measured per board and set in `BoardDef`;
   * the test request for tier 1; `[flash]` and `[drive]` deltas
     recorded.

   Exit: tier 0 and tier 1 tests, including the limit test on v6m; the
   D13 drive steps pass on the Pico 2; on the Pico 1 they pass, or the
   D3 floor fails with the drive and the Pico ships `drive: none`,
   saying so.
7. **The S3's OTG console and drive** (ADR 0018's S3 boards): the
   `UsbOtg` console, panics to UART0, the `bootloader` hand-back, the
   `mr_drive` partition read through esp-storage. Exit: builds in `just
   check`. Tier 2 is UNVERIFIED without a board: the release keeps the
   USJ console on the S3 until an S3 passes the D13 drive steps.
8. **CI and docs.**
   * `tools/ci/release.yml` (D9's shape);
   * `docs/release.md` (the recipe, the user's steps with commands: the
     CI-local comparison and signing, the post-tag bump, key rotation,
     what publishing discloses, the desktop checklist);
   * `docs/getting-started.md` (drive boards first, no install; the
     autosave warning; "save, don't eject" on Linux; real-time programs
     and the drive); `docs/board.md` (the drive, the USB IDs, `flash`,
     `doctor`, `console`);
   * AGENTS.md (`port-usb` row; `just release` in the entry commands);
     design.md;
   * `docs/milestones.md` (M10's exit criteria and status).

   Exit: `just gate`, including a tier-0 `xtask` test of the workflow
   file's structure: the only trigger is `workflow_dispatch`, the
   top-level permissions are read-only, every action is pinned by commit
   SHA, the checkout names the tag, and no `${{ inputs.* }}` appears in a
   `run:` line.

**Proposed M10 exit criteria.**

* `just release 0.1.0 --dev --check` in the release shell, from a clean
  tree, builds, byte for byte twice, with a clean leak scan:
  * a UF2 for every RP2 board and released profile;
  * the files for every ESP board (a non-reproducible ESP file is
    recorded in the notes, not hidden);
  * the two static Linux hosts and the playground;
  * `manifest.json` (whose `abi` checks pass), `SHA256SUMS` and
    `THIRD-PARTY-LICENSES.txt`; the notes beside them.
* On a Pico 2 in `just test-hw`:
  * the release UF2 written to the BOOTSEL drive boots;
  * `microraku flash` updates a running board;
  * `--info` shows the release id;
  * a host of another release with the same build id warns, and one
    with another build id refuses, naming the file;
  * `watch` reinstalls an edited program;
  * saving a ≤ 1 KiB `main.raku` to the `MICRORAKU` drive runs it
    within 3 s (the measured figure recorded), with the CRC, error,
    crash-loop, session, firmware-update and eject rules of D11.
* The Pico 1: the same if it is on the runner, else a recorded gap.
* ESP boards: images built; tier 2 recorded as UNVERIFIED until boards
  exist.
* `doctor` and `README.txt` describe the first five minutes.
* Nothing published: the user's steps are documented in
  `docs/release.md`.

## Rejected

* **Per-chip firmware plus a board blob in M10** (D1): it saves under a
  minute of build time, at the price of a flash-layout change, boot2
  patching, blob-mismatch failures and one RAM split per chip.
* **Concatenating UF2 files**, or a `data`-family blob in the firmware
  UF2: both chips discard the transfer (M10 brief F1).
* **A partition table on RP2**: RP2350-E10 on A2 parts.
* **cargo-dist**: attestations need a public repo or Enterprise,
  installers fetch without auth, and a public release repo would publish
  the source tarball; it knows nothing of firmware (`release.md` §4).
* **Embedding the firmware in the host binary**: +8-10 MB for an
  offline `flash` that the release directory already gives.
* **Keyless cosign and GitHub attestations while private** (D6).
* **Signing whatever CI built** without a second build: the signature
  would vouch for bytes nobody else reproduced (review).
* **A `curl | sh` installer and a Homebrew tap**: not without a public
  repository.
* **Windows and macOS binaries in M10** (D3): untested builds would be
  guesswork. A release must not claim them.
* **The firmware built at whatever path the checkout is in**: measured
  to differ by 3,920 B of code. **Merging all ports into one workspace**
  to fix that: ADR 0006 keeps them separate.
* **Inheriting the shell's environment in `xtask release`**: the
  justfile's mold flags break the musl link (measured) and sccache is
  not deterministic about it.
* **Refusing on any release difference** (with an
  `--allow-release-mismatch` escape), the review's alternative to the
  wider build id: it would force reflashing for every release, while the
  build id now covers what makes a host and a board incompatible.
* **A virtual FAT over littlefs** (D11 b), and **board-side writes to
  the FAT**, which would race the host's cache and need picoperl's
  medium-change trick.
* **CircuitPython's dense FAT layout and formatting on any invalid boot
  sector**: a torn boot-sector erase on unplug would then wipe every
  file (review M1).
* **Stopping the program at the first host write** (CircuitPython):
  with the CRC rule it would leave programs stopped after metadata
  writes.
* **Compiling `main.raku` at every boot**: slow, and it would override a
  host `--install`. Boot compiles happen only by the baseline rules.
* **Installing on every save**: it wears the store's header sectors in
  ≈ 280 hours of autosave (review M2).
* **Installing on SYNCHRONIZE CACHE or eject** (review M2's suggestion):
  Linux sends SYNCHRONIZE CACHE only to devices that report a write
  cache, and eject is what Linux users are told not to do; the 30 s
  stability rule needs neither.
* **Deferring drive flushes for as long as a real-time program runs**
  (review M10's suggestion): a host write waiting over 30 s makes Linux
  reset the device. The flush waits for a VM idle point, at most 100 ms.
* **Probing USB-UART bridges in `--board auto`** while holding DTR/RTS
  (review finding 13's option): drivers differ in what an open does to
  the lines; `--board PORT` is explicit and M10 releases no
  bridge-console board.
* **Reading the S3 drive through the MMU mapping**: stale cache lines
  after a flush.
* **`embassy-usb` from git, `deluge-usb-classes`, `usbd-storage`,
  `embedded-sdmmc`, `fatfs`, `file_allocation_table`** (D11).
* **A board-written error file on the drive** (`main.err.txt`): a board
  write to the FAT. Errors go to the console, `INFO` and the LED.
* **ESP UF2 files and a TinyUF2 bootloader app on the S3** (D2).
* **WebUSB for the drive or the console**: MSC is a protected class, and
  CDC is already bound to the OS driver (M10 brief F8).
* **`build.rs` running git for the version** (D4): dev builds would
  change with every commit, and build scripts would depend on git.
* **`-dev` in the workspace version**: `pkg` parses it as a plain
  number (D4).

## Later work

* Per-chip firmware plus a board blob (D1's trigger), and user-defined
  boards.
* A Nix-derivation release build (sandbox path `/build/source`):
  cheap for RP2, whose port lockfiles have no git sources, so
  `importCargoLock` needs no `outputHashes`; the S3's `rust-src` lock is
  the remaining cost. bubblewrap bind-mounting the export at the fixed
  path is a third option. Revisit if the fixed `/tmp` path causes
  trouble.
* Windows: `cfg` guards, a kernel32 serial transport, Ctrl-C, port
  enumeration, a mingw build in the release shell, a by-hand run on
  Windows. macOS binaries built on a Mac, with codesigning. Then
  installers (Homebrew) once public.
* Signature verification inside `microraku` (an Ed25519 crate, its own
  ADR); M10 calls `minisign` when present.
* Web Serial in the playground: run, install and the tethered REPL on a
  real board, and esptool-js flashing from a locally served page (D12).
* Replacing the vendored MSC class with embassy-usb's release once our
  HALs implement its driver line; UNIT ATTENTION if board-side writes
  ever come (CircuitPython's one-poll eject).
* Compiling `main.raku` in place from XIP when its clusters are
  contiguous (saves the source copy; the compile peak still dominates).
* `lib/` modules on the drive: the board compiler's `UseHook` reading
  `lib/Foo/Bar.raku` through the FAT reader, linked as ADR 0013 links on
  the host.
* Board-written files (a Raku file API) in littlefs, never on the FAT.
* UART-console boards in releases (`esp32c3-devkitm-1`), with their
  bridge IDs in the manifest.
* A downloadable source tarball, when the repository is public.
* GitHub Pages or a website for downloads and the playground, when the
  user publishes.
* A built-in ESP ROM-loader flasher (SLIP), if `espflash` as an
  external tool proves a hurdle.
* `zef:microraku` registration and the first published `MicroRaku::`
  package (ADR 0013, the user's decision).

## Consequences

* A release is a directory any collaborator can use without a
  checkout: download, drag the UF2 and edit `main.raku` on a drive
  board; or `doctor`, `flash`, `console`, `watch`. Today it takes a
  checkout, Nix, `cargo pico2` and `xtask uf2`.
* Hosts and boards name their releases, and mismatches name the file to
  flash. Format 1.3 does not force reflashing for 1.2 programs. The
  build id now changes with the opcode table and `VM_ABI`, so programs
  installed before M10 are reinstalled once.
* Every artifact is reproducible from a fixed build path, checked on
  one machine by `--check` and across two by the CI-local comparison
  before signing. The firmware's path sensitivity is documented where
  it bites; S3 images are reproducible only from the Nix toolchain.
* The Pico 2, the Pico (full) and, once proven, the S3 become USB
  drives for small programs (≈ 1-2.5 KiB of source compiled on the
  board; `watch` for more). That costs ≈ 13-16 KB of flash, ≈ 6-7 KiB
  of RAM on RP2, and 1 MiB (Pico 2, S3) or 256 KiB (Pico) of littlefs.
  Host writes pause a running program for ≈ 60 ms per changed block.
  The C3/C6 and tethered boards use `watch`.
* One more port crate (`port-usb`) and one vendored component to keep
  in step with embassy. The CDC console code moves out of `ports/rp2`.
* The flake gains a `release` shell and a `packages.default`; the
  default shell is unchanged.
* `tools/run-hw` gains raw block-device steps, so `mtools` joins the
  release shell, and the runner needs a block-device udev rule from the
  user.
* Releases built before real USB IDs exist are marked "not for
  redistribution".
* Each release costs the user one local build, one CI run (≈ $0.20-0.30
  while private), a comparison and a signature.
* Nothing is published by this milestone; every publishing step is the
  user's.

## Open questions

For the user:

1. **Visibility.** Will the repository, or a separate public release
   repository, go public, and when? That decides pid.codes,
   attestations, Pages and installers.
2. **The first version and tag**: `v0.1.0`?
3. **The signing key.** Will the user create the minisign key and hold
   it offline, and is `minisign.pub` at the repository root acceptable?
4. **Windows and macOS.** Is there a Windows or macOS machine for a
   by-hand check? Without one they stay out of releases.
5. **USB IDs.** Apply now to Raspberry Pi (RP2, CDC + MSC) and to
   Espressif (S3 OTG)?
6. **ESP boards.** Buy them (ADR 0018's list: two S3 DevKitC-1-N16R8,
   one XIAO S3, two C6, one C3)? Until then, ESP tier 2 and the S3 drive
   stay recorded gaps.
7. **The drive's defaults and limits**: the canned blink-forever
   `main.raku`, installed once on a new board; drive sizes 1 MiB, or
   256 KiB on the Pico. Is a drive worth shipping on the Pico and the S3
   when the board compiles only ≈ 1 KiB of source (ESTIMATE until step
   6 measures it)?
8. **The runner's udev rule** for block devices (D13), needed before
   the tier-2 UF2 and drive steps can run.

For ADR 0018:

9. **The prelude's place.** D2 prefers the prelude inside the app image
   or before slot A (one file per ESP board), and works with
   `0x20_2000` (two files) if ADR 0018 keeps it. Which one ADR 0018
   settles decides the ESP file set.

## Review

Two critics reviewed the proposed version on 2026-12-03: release
engineering and security (critic 0, with musl builds, a `nix eval` and a
licence census at `be8a4cb`), and UX and the USB drive (critic 1,
checking ADRs 0012/0014/0015/0017/0018, the research reports and this
runner's udev setup). Their code-level claims were checked again for
this revision: `justfile:15-16`, `rust-toolchain.toml`'s targets,
`flake.nix` (no espflash, mtools or minisign), `proto.rs:669-681`,
`crates/pkg/src/lib.rs:33`, `examples/blink.raku`,
`crates/port-host/src/main.rs:52-63`, the build.rs of
esp-bootloader-esp-idf 0.5.0 and 0.6.0, ADR 0018's flash plan and board
names, ADR 0014's heap figures, `budgets.toml`'s v6m overhead,
`/etc/udev/rules.d/70-microraku.rules`, and the 13 slash-style licence
expressions (re-run). What changed:

* **The release shell** (critic 0, high): the musl targets are appended
  to `rust-toolchain.toml`'s list, not substituted, and the shell
  inherits the default shell's packages (D3).
* **The inherited environment** (critic 0, high): `xtask release` builds
  each cargo call's environment from scratch, with a test (D8 step 3).
* **Signing, CI and reproducibility** (critic 0, high): the signature is
  made only after the local and the CI `SHA256SUMS` are equal; the
  manifest holds nothing run-dependent; the notes moved outside the
  checksummed set (D4, D5, D6, D9).
* **The workflow** (critic 0, high): checks out the tag and verifies it,
  the input goes through `env:` with validation, `GH_TOKEN`, the Nix
  version pinned, `timeout-minutes`; the structural test checks the
  injection rule (D9, step 8).
* **Drive size limits** (critic 1, high): `drive_max_source` comes from
  the Rust-heap contract, ≈ 1 KiB on the Pico and ESP and ≈ 2.5 KiB on
  the Pico 2 instead of 16/32 KiB, with a v6m test at the limit and
  `watch` in the messages (D11 Limits; Open question 7).
* **The boot baseline** (critic 1, high; critic 0 finding 10): defined
  from `?drive` or the current CRC; a saved-but-not-installed source,
  and a firmware update that changes the build id, recompile at boot;
  the first-boot compile only after formatting (D11).
* **A plain console** (critic 1, high): `microraku console`, the
  documented way to watch a drive board; framed sessions still defer
  reloads (D10, D11).
* **CI cost** (critic 0): re-estimated for 2-core runners, CI skips the
  tests and `--check` (D9).
* **S3 reproducibility** (critic 0): S3 releases only from the Nix
  `esp-rust` package, `rust-src` remapped (D8 step 5).
* **The ESP app date** (critic 0): ADR 0018 now pins
  esp-bootloader-esp-idf 0.6.0, which reads seconds and reruns (read);
  fresh target dirs on every run remain (D8 step 2).
* **Licences** (critic 0): slash normalisation, per-build graphs,
  build-only crates separated, musl and LLVM-exception added, the
  playground's assets (D8 step 7).
* **The build id** (critic 0): covers the opcode table and `VM_ABI`; the
  notes line says "build id and prelude unchanged" (D4, D7).
* **Versions** (critic 0): workspace version stays numeric with a test,
  bumped after each tag; flake builds carry `-dev+g<hex>` (D4).
* **Flash layout** (critic 0): `flash_layout` and `flash_size` in the
  manifest, checked by `flash`, espflash gets `--chip` (D5, D10).
* **USB-UART bridges** (critic 0): bridge IDs per board in the manifest
  and udev rules, never probed, `--board PORT` for them; M10 releases
  no bridge-console board (D1, D10).
* **Hardening** (critic 0): the fixed path is `0700`, owner- and
  symlink-checked, locked; reproducible tar modes, GNU tar checked,
  umask `022`, tool versions recorded; a leak scan of every output and
  tarball member, map files rewritten; basename-only `file` values;
  `flash` checks the manifest and runs `minisign` when present; key
  rotation documented (D2, D5, D6, D8).
* **Factual corrections** (critic 0): the tools are added to the flake,
  not already there; 2 of 8 builds; one cost figure; the aarch64 host is
  2.91 MB and static, not static-pie; `packages.default` builds only
  `port-host` without tests.
* **Torn erases** (critic 1): an erase-block-aligned FAT12 layout with
  4 KiB clusters, skip-unchanged blocks, the dirty-byte writes dropped,
  no formatting of a non-erased region, the label ignored (D11 Format).
* **Wear** (critic 1): run from RAM, install after 30 s of stability or
  at once when needed; the autosave warning (D11 Reload).
* **The flush** (critic 1): three cache states, NAK on a flushing
  sector, SYNCHRONIZE CACHE and eject complete after the flush, a flush
  before every software reset, the class rework budgeted (D11).
* **Eject** (critic 1): the NOT READY / MEDIUM NOT PRESENT patch in M10,
  "save, don't eject" for Linux, a tier-2 step (D11, D13).
* **The tier-2 runner** (critic 1): the block-device udev rule is the
  user's step; UF2s are written raw with `dd` and judged by `HELLO`;
  the console read in plain mode; an auto-mount check (D13).
* **Blink** (critic 1): a canned `main.raku` on the `LED` pin, forever;
  `examples/blink.raku` on `LED` (D10, D11).
* **Feedback without a terminal** (critic 1): LED codes; README leads
  with the zero-install path (D10, D11).
* **ADR 0018's prelude** (critic 1): D2 works with both placements, two
  files while the prelude stays at `0x20_2000`; board names aligned (D1,
  D2; Open question 9).
* **The S3 drive** (critic 1): read through esp-storage, not the
  mapping; `flash` prefers the DevKitC's UART port; the docs name the
  drive's port (D10, D11).
* **Pauses** (critic 1): skip-unchanged blocks, a measured `[drive]`
  budget, documentation for real-time programs, a flush at the VM's next
  idle point within 100 ms (D11).
* **Lower findings** (critic 1 L1-L9): the confined drive handle and
  LBA bounds; ≈ 106 B descriptor checked by a host test, CDC first;
  bcdDevice per interface set; checks before USB is presented and no
  full erase on format; `:drive format yes`; `doctor`'s mount-option
  check; the espflash install hint; the Pico's headroom 165-170 KB; the
  3 s criterion for a ≤ 1 KiB file with the measured figure recorded.

Rejected or changed from the critics' proposals, with reasons in
"Rejected": refusing on every release difference (finding 9's second
option); probing bridges with DTR/RTS held (finding 13); installing on
SYNCHRONIZE CACHE or eject (M2); deferring flushes for the whole life of
a real-time program (M10). The critics' answers to the former open
questions were taken: build time is a fair measure but link-time
differences are the stronger argument (Q8, D1); two ESP files are
acceptable with region checks, one is preferred (Q9, D2); the fixed
`/tmp` path stays, hardened, with the Nix derivation as Later work
(Q10); the 1 s quiet period and no stop at the first write stay with
the defined baseline, and an idle REPL prompt does not suspend (Q11,
D11); the pause is accepted with the mitigations above (Q12);
`tools/ci/` with the workflow fixes (Q13, D9).
