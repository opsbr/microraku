# ADR 0001: Record architecture decisions

Status: accepted (2026-12-02)

We record decisions that change the language profile boundary, the bytecode
format, the value tag scheme, crate dependency rules, or that add a dependency
crate, as numbered ADRs in `docs/adr/`. Each ADR has Status, Context, Decision
and Consequences. Superseded ADRs stay, marked "superseded by NNNN".

## Deviations from docs/design.md recorded here

- `vm-core` depends on `hal`: the scheduler drains `poll_event()` and reads the
  clock for `react` / `whenever`. `hal` depends only on `critical-section` (ADR 0005), so the core stays
  toolchain-neutral.
- `builtins` depends on `hal` for `Pin`, timers and UART.
- `ports/qemu` (tier 1) and `ports/rp2350` (tier 2) are separate workspaces under
  `ports/` with their own `.cargo/config.toml`, linker scripts and runners, and
  depend on the core crates by path. `port-host` and `vm-capi` stay in the root
  workspace.
- `xtask` (std-only) holds dev tooling: fudge, differential tests, budgets.
