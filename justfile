# microraku entry commands. Tools are called by name from PATH (the Nix flake
# is the reference environment; `direnv allow` or `nix develop` provides them).

set shell := ["bash", "-euo", "pipefail", "-c"]

core := "-p bytecode -p parser -p compiler -p gc -p hal -p vm-core -p builtins -p prelude"
embedded_targets := "thumbv8m.main-none-eabihf thumbv6m-none-eabi riscv32imac-unknown-none-elf riscv32imc-unknown-none-elf"

# `microraku pkg` never downloads over the network under just: tests use the
# fixture registry (t/pkg) through MICRORAKU_PKG_INDEX/MIRROR, and a test that
# forgets them fails instead of reaching https://360.zef.pm/ (docs/packages.md).
export MICRORAKU_PKG_OFFLINE := "1"

# Optional accelerators: sccache and mold, used only when found on PATH.
export RUSTC_WRAPPER := `command -v sccache >/dev/null 2>&1 && echo sccache || true`
export RUSTFLAGS := env_var_or_default("RUSTFLAGS", `command -v mold >/dev/null 2>&1 && command -v clang >/dev/null 2>&1 && echo "-C linker=clang -C link-arg=-fuse-ld=mold" || true`)

default:
    @just --list

# Type errors only: host workspace + core crates for every embedded target;
# the shared board code (port-common, board-runtime) for the RP2040's
# thumbv6m (no atomic read-modify-write), board-runtime also without the
# standalone REPL (the tethered profile, ADR 0014); then the rp2 firmware
# for the Pico 2 and the Pico (RP2040), each in both size profiles (built
# without a prelude, so no host tool is needed; a board-runtime API change
# or a cfg break in a chip or the tethered profile fails here), and the
# Pico's `test-commands` build tools/run-hw flashes for its overflow check.
# The incremental-marking prototype (ADR 0015 D8, never in firmware) is
# checked on the host and as ARMv6-M code so it does not rot. The core crates
# also build for wasm32-unknown-unknown, the browser playground's target,
# and so does its port, ports/wasm, without a prelude (ADR 0017; RUSTFLAGS=
# drops the exported mold link flags there too). Then the ESP firmware
# (ADR 0018, ports/esp) for every RISC-V board on the stable compiler,
# linked with its prelude by tools/build-esp -q (a build, not a check:
# esp-hal's linker scripts are part of what breaks; it builds the host
# microraku test-host uses anyway, for the prelude), the C3 also in the
# tethered profile, each followed by its post-link checks
# (tools/check-esp-elf: the float helpers come from compiler-builtins, not
# the mask ROM, ADR 0018 D8; RAM code's flash calls are allow-listed, the
# loop's against every lane's list, no RAM jump table sits in flash and
# the C3 has no atomics, D12) and its app image's fit in the app partition
# (D6: `espflash save-image`); the C6's `test-commands` build tools/run-hw
# flashes for its overflow check; and the Xtensa line
# (tools/check-xtensa): the shared crates for the ESP32-S3 with Espressif's
# esp toolchain from ports/esp, then every S3 board's firmware through
# tools/build-esp -q (the DevKitC also tethered and with gc-psram; the
# Xtensa post-link checks read `.rwtext`'s literals) and its test-commands
# build, or one skip line when that compiler is absent or another version
# (nix develop .#esp has it; MICRORAKU_REQUIRE_ESP=1 makes the skip a
# failure).
check:
    cargo check --workspace --all-targets --quiet
    cargo check -p port-host --features incremental --all-targets --quiet
    for t in {{embedded_targets}}; do RUSTFLAGS= cargo check {{core}} --target $t --quiet; done
    RUSTFLAGS= cargo check {{core}} --target wasm32-unknown-unknown --quiet
    cd ports/wasm && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --target wasm32-unknown-unknown --quiet
    RUSTFLAGS= cargo check -p vm-core --features incremental --target thumbv6m-none-eabi --quiet
    cd ports/common && RUSTFLAGS= cargo check -p port-common -p board-runtime --target thumbv6m-none-eabi --quiet
    cd ports/common && RUSTFLAGS= cargo check -p board-runtime --no-default-features --target thumbv6m-none-eabi --quiet
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv8m.main-none-eabihf --features board-pico2 --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv8m.main-none-eabihf --no-default-features --features board-pico2 --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv6m-none-eabi --features board-pico --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv6m-none-eabi --no-default-features --features board-pico --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv6m-none-eabi --features board-pico,test-commands --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv6m-none-eabi --features board-nano-rp2040 --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    cd ports/rp2 && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target thumbv6m-none-eabi --no-default-features --features board-nano-rp2040 --quiet 2>&1 | { grep -v 'MICRORAKU_PRELUDE=none' || true; }
    tools/build-esp -q esp32c6-devkitc
    tools/build-esp -q esp32c6-nesso
    tools/build-esp -q esp32c3-rust
    tools/build-esp -q esp32c3-rust tethered
    tools/build-esp -q esp32c3-qemu
    cd ports/esp && MICRORAKU_PRELUDE=none RUSTFLAGS= cargo check --release --target riscv32imac-unknown-none-elf --features board-esp32c6-devkitc,test-commands --quiet
    tools/check-xtensa

# Tier 0: unit tests + spec tests + fudged roast subset + differential tests,
# then the spec tests and difftests again in the image-object stress mode
# (ADR 0016 D10), then the browser playground's spec files and board
# transcripts (wasm-spec), then the tier-2 runner's board selection
# (run-hw-selftest).
test-host: unit spec roast difftest image-lists wasm-spec run-hw-selftest

# tools/run-hw's board selection, locks and runners without a board (fake
# /dev/serial/by-id, sysfs and runners.local.toml; the Picos, and the ESP
# boards by MAC, ADR 0018 D12), about 4 s. In the gate since M9 step 8 (M9a
# criterion 3); the tether client's line rules and `--board auto` against
# a fake tty are unit tests of crates/tether (`unit`). Then
# tools/test-xtensa-scan: the S3 post-link scanner (tools/check-esp-elf)
# on synthetic Xtensa code.
run-hw-selftest:
    tools/test-run-hw
    tools/test-xtensa-scan

# Unit tests: the root workspace, then the port workspaces' host-testable
# crates (ports/common: tether protocol, program store with its power-loss
# tests, board runtime, and the board runtime once more without the
# standalone REPL: the tethered-only console and the `console` transcripts
# of t/repl, ADR 0014 D3; ports/rp2/logic: the firmware's decisions, both
# chips' tables and the board definitions; ports/wasm: the browser
# playground's port on the host, ADR 0017; ports/esp/logic: the ESP
# firmware's decisions, the three chips' tables, the board definitions,
# the partition table and the esp-config keys of ports/esp/.cargo, ADR
# 0018), which the root workspace builds only as dependencies. With cargo-nextest on PATH
# (the flake has it) the root workspace's tests run all in parallel (about
# 4 s instead of 12 s), and its doctests run separately.
unit:
    if command -v cargo-nextest >/dev/null 2>&1; then \
        tools/summarize-cargo-test tools/nextest-libtest --workspace && \
        tools/summarize-cargo-test cargo test --workspace --doc --quiet; \
    else \
        tools/summarize-cargo-test cargo test --workspace --quiet; \
    fi
    tools/summarize-cargo-test cargo test -p gc --features incremental --lib --quiet
    cd ports/common && ../../tools/summarize-cargo-test cargo test --quiet
    cd ports/common && ../../tools/summarize-cargo-test cargo test --quiet -p board-runtime --no-default-features --features sim,test-commands --test test_commands
    blob="$(mktemp)" && trap 'rm -f "$blob"' EXIT && cargo run --quiet -p port-host -- --compile-prelude --blob -o "$blob" && (cd ports/common && MICRORAKU_PRELUDE_BLOB="$blob" ../../tools/summarize-cargo-test cargo test --quiet -p board-runtime --no-default-features --features sim --test console) && cd ports/wasm && MICRORAKU_PRELUDE=none MICRORAKU_PRELUDE_BLOB="$blob" ../../tools/summarize-cargo-test cargo test --quiet
    cd ports/rp2 && ../../tools/summarize-cargo-test cargo test --quiet -p rp2-logic --target "$(rustc -vV | sed -n 's/^host: //p')"
    cd ports/esp && ../../tools/summarize-cargo-test cargo test --quiet -p esp-logic --target "$(rustc -vV | sed -n 's/^host: //p')"

# Spec tests in t/spec (all, or the given files). The Rust heap may grow by
# at most 32 KiB while a program runs: what a booted VM leaves free of the
# board's Rust heap, minus slack (runners.toml [qemu] rust_heap_limit,
# ports/qemu/src/heap.rs; crates/port-host/src/rheap.rs). Natives must
# build big data on the GC heap.
spec *files:
    cargo build --profile test-fast -p port-host --quiet
    MICRORAKU_RUST_HEAP_LIMIT=32768 tools/run-host {{ if files == "" { "t/spec" } else { files } }}

# Spec tests with a collection before every allocation.
spec-stress *files:
    MICRORAKU_GC_STRESS=1 just spec {{files}}

# Spec tests on the incremental-marking prototype (ADR 0015 D8; never in
# firmware, not part of the gate): GC stress with an increment at every
# allocation and the end-of-mark check, from a separate build.
spec-incremental *files:
    CARGO_TARGET_DIR=target/incremental cargo build --profile test-fast -p port-host --features incremental --quiet
    MICRORAKU_BIN="$PWD/target/incremental/test-fast/microraku" MICRORAKU_GC_STRESS=1 MICRORAKU_GC_INCREMENTAL=1 MICRORAKU_RUST_HEAP_LIMIT=32768 tools/run-host {{ if files == "" { "t/spec" } else { files } }}

# The image-object stress mode (ADR 0016 D10): literal Lists, Pairs and
# `.Map`s of literal Pairs compile to image constants (`LIST`, `PAIR`, `MAP`),
# so the spec tests and the difftests run the VM's image-container paths, in
# the test-fast build (debug assertions: `heap_ref` refuses an image value).
# Expected differences in the mode (a literal evaluated twice is one object
# for `===`) would be skipped here; there are none.
image-lists:
    MICRORAKU_IMAGE_LISTS=1 just spec
    MICRORAKU_IMAGE_LISTS=1 cargo run --quiet -p xtask -- difftest

roast:
    cargo run --quiet -p xtask -- roast

# The browser playground's part of tier 0 (ADR 0017 D9: joined the gate at
# M8 step 4, 1.9 s warm): its wasm built (with the path check), t/spec and
# the board transcripts on it under node. Without node (outside the flake)
# it is skipped with a note. `just test-wasm` runs all of it.
wasm-spec:
    if command -v node >/dev/null 2>&1; then cargo run --quiet -p xtask -- test-wasm --gate; else echo "# SKIP wasm-spec: node is not on PATH (the flake has it; ADR 0017)"; fi

# The browser playground (ADR 0017 D9), its own entry: the wasm built as
# D8 says (remapped paths, wasm-opt, no absolute paths, size against the
# ceilings), then under node t/spec (but wasm-skip.txt), the board
# transcripts typed and pasted, the examples against the host, the
# real-time checks, the Worker checks (web/worker.js and web/control.js
# under node's worker_threads), the terminal and panel checks (web/term.js,
# web/panel.js on a DOM stub) and the compile peaks of D7. Run it before a
# commit that touches ports/wasm, board-runtime, hal-fake or web/.
test-wasm:
    cargo run --quiet -p xtask -- test-wasm

# The browser playground (ADR 0017 D10) as a static site in
# target/playground/: the host microraku (for the prelude blob), the wasm as
# test-wasm builds it, web/ with cache-busted relative URLs, examples.js and
# VERSION; prints the sizes. Builds only (no tests). Publishing it is the
# user's step (docs/playground.md).
playground:
    cargo run --quiet -p xtask -- playground

# Serves target/playground/ on http://127.0.0.1:8000/ (a module Worker and
# the wasm cannot load from file://). Run `just playground` first.
playground-serve:
    test -f target/playground/index.html || { echo "no target/playground: run just playground first" >&2; exit 1; }
    python3 -m http.server --bind 127.0.0.1 --directory target/playground 8000

difftest:
    cargo run --quiet -p xtask -- difftest

# Tier 1: VM core on Cortex-M33 under QEMU mps2-an505, then the runner's
# self-test (tools/run-qemu: broken programs and suites are caught;
# tools/run-hw's, its board selection and locks, is in the gate:
# run-hw-selftest), then the
# M2 workflow (`microraku --board`: REPL, run, install, power cuts) against
# the shared board runtime on the QEMU tether board; then the thumbv6m
# lane (ADR 0014 D8): the same suite and workflow as ARMv6-M code (the
# RP2040's) with unaligned accesses trapped, the tether board with the
# Pico's RAM split and settings, running every t/spec and examples program
# there (what a Pico runs must fit its split); then the RISC-V lanes (ADR
# 0018 D12, ports/qemu-esp on upstream QEMU's virt): the same as rv32imac
# code with the ESP32-C6's split and settings, and as rv32imc code (no
# atomics: any traps) with the ESP32-C3's. Then, in the esp shell (nix
# develop .#esp: Espressif's QEMU and the esp toolchain), the ESP firmware
# lanes (ADR 0018 D12, tools/test-qemu-esp): the real ports/esp firmware
# of board esp32c3-qemu on Espressif's `esp32c3` machine and of
# esp32s3-qemu on its `esp32s3` machine, each driven by the whole tier-2
# runner (tools/run-hw, runner none, its flash hook restarting QEMU), and
# the S3's gc-psram build on the machine's 8 MiB PSRAM; elsewhere one skip
# line (MICRORAKU_REQUIRE_ESP=1 makes it a failure).
test-qemu:
    tools/run-qemu
    tools/test-run-qemu
    tools/test-qemu-tether
    MICRORAKU_QEMU_TARGET=thumbv6m-none-eabi tools/run-qemu
    MICRORAKU_QEMU_TARGET=thumbv6m-none-eabi tools/test-qemu-tether
    MICRORAKU_QEMU_TARGET=riscv32imac-unknown-none-elf tools/run-qemu
    MICRORAKU_QEMU_TARGET=riscv32imac-unknown-none-elf tools/test-qemu-tether
    MICRORAKU_QEMU_TARGET=riscv32imc-unknown-none-elf tools/run-qemu
    MICRORAKU_QEMU_TARGET=riscv32imc-unknown-none-elf tools/test-qemu-tether
    tools/test-qemu-esp

# Tier 2: real hardware, one board at a time.
test-hw:
    tools/run-hw

# An rp2 firmware without a board: ELF, UF2 and size report for a board
# definition (pico2, pico, nano-rp2040) and size profile (full, tethered;
# default: the board's), e.g. `just firmware pico tethered`.
firmware board profile="":
    tools/build-rp2 {{board}} {{profile}}

# An ESP firmware without a board (ADR 0018): ELF, the post-link checks
# (float helpers, RAM placement), the app image espflash flashes and its
# fit in the app partition, for a board definition (esp32c6-devkitc,
# esp32c6-nesso, esp32c3-rust, esp32c3-qemu; the S3's esp32s3-devkitc,
# -devkitc-v10, -xiao, -papers3, -nano and -qemu need Espressif's esp
# toolchain: nix develop .#esp) and size profile (full, tethered, or
# psram: an S3 board's gc-psram build), e.g. `just firmware-esp esp32c3-rust tethered`.
firmware-esp board profile="":
    tools/build-esp {{board}} {{profile}}

# Measure ratchet metrics and diff against budgets.toml.
budgets:
    cargo run --quiet -p xtask -- budgets

# What every harness hook calls.
gate: check test-host

# Host REPL.
repl:
    cargo run --quiet -p port-host --

fmt:
    cargo fmt --all
