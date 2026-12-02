# microraku entry commands. Tools are called by name from PATH (the Nix flake
# is the reference environment; `direnv allow` or `nix develop` provides them).

set shell := ["bash", "-euo", "pipefail", "-c"]

core := "-p bytecode -p parser -p compiler -p gc -p hal -p vm-core -p builtins -p prelude"
embedded_targets := "thumbv8m.main-none-eabihf riscv32imac-unknown-none-elf riscv32imc-unknown-none-elf"

# Optional accelerators: sccache and mold, used only when found on PATH.
export RUSTC_WRAPPER := `command -v sccache >/dev/null 2>&1 && echo sccache || true`
export RUSTFLAGS := env_var_or_default("RUSTFLAGS", `command -v mold >/dev/null 2>&1 && command -v clang >/dev/null 2>&1 && echo "-C linker=clang -C link-arg=-fuse-ld=mold" || true`)

default:
    @just --list

# Type errors only: host workspace + core crates for every embedded target.
check:
    cargo check --workspace --all-targets --quiet
    for t in {{embedded_targets}}; do RUSTFLAGS= cargo check {{core}} --target $t --quiet; done

# Tier 0: unit tests + spec tests + fudged roast subset + differential tests.
test-host: unit spec roast difftest

unit:
    cargo test --workspace --quiet 2>&1 | tools/summarize-cargo-test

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

roast:
    cargo run --quiet -p xtask -- roast

difftest:
    cargo run --quiet -p xtask -- difftest

# Tier 1: VM core on Cortex-M33 under QEMU mps2-an505, then the runner's
# self-test (checks that broken programs and suites are caught).
test-qemu:
    tools/run-qemu
    tools/test-run-qemu

# Tier 2: real hardware, one board at a time.
test-hw:
    tools/run-hw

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
