---
name: run-tests
description: Which MicroRaku test tier to run and how to read its output (just check / spec / roast / difftest / gate / budgets, tier 1 QEMU, tier 2 hardware). Use before stopping, after any code change, or when a gate/stop hook reports failures.
---

# Running the test tiers

Run everything through the flake environment (`direnv exec . <cmd>` or
`nix develop --command <cmd>`); never hard-code `/nix/store` paths.
If several agents share a checkout, set `CARGO_TARGET_DIR=target/agent-<name>`.

## Order of work

1. `just check` — type errors only (host + every embedded target). Fix these first.
2. The narrowest test for your change:
   - `cargo test -p <crate>` for Rust unit tests;
   - `just spec t/spec/<file>.raku` (or `tools/run-host <file|dir>`) for spec tests;
   - `cargo run -p xtask -- difftest t/diff/<file>.raku` for one differential test.
3. `just gate` (= `just check` + `just test-host`) before you stop. The
   Stop hook (`tools/stop-hook`) runs it for you and blocks the stop on failure.

## Tiers

| Command | Tier | What it runs |
| --- | --- | --- |
| `just unit` | 0 | `cargo test --workspace`, filtered by `tools/summarize-cargo-test` |
| `just spec [files]` | 0 | builds `port-host` (profile `test-fast`), runs `t/spec` via `tools/run-host` |
| `just spec-stress [files]` | 0 | same with `MICRORAKU_GC_STRESS=1` (collect before every allocation) |
| `just roast` | 0 | fudged roast subset (`roast-whitelist.txt`), per-test pass count vs `budgets.toml` |
| `just difftest` | 0 | `t/diff/*.raku` vs Rakudo/mutsu |
| `just test-qemu` | 1 | VM core on Cortex-M33 under QEMU (`tools/run-qemu`) |
| `just test-hw` | 2 | real Pico 2 (`tools/run-hw`, takes a per-board lock) |
| `just budgets` | — | ratchet metrics vs `budgets.toml` (numeric diff table) |

`roast` and `difftest` print `SKIP ...` and exit 0 while the interpreter is
missing or not functional yet (it must pass `microraku -e 'say 1'`), or the
roast checkout or every reference implementation is missing.

## Reading the output

- `FAIL <suite>:<id>  <summary>` — a blocking failure, followed by indented
  excerpt lines (`- expected`, `+ got`, `! exception text`).
- `FLAKY ...` / `KNOWN ...` — listed in `flaky-tests.txt` /
  `known-divergences.txt`; reported, never blocking.
- `# files: X passed, Y failed; tests: ...` — spec totals. `--json` gives the
  same data as one JSON object.
- Ids: `spec:t/spec/a.raku#<description>` or `#<n>`, `roast:S02-types/array.t`,
  `difftest:t/diff/hashes.raku`, `unit:<crate>:<test path>`.

## Flaky tests

Only list a test in `flaky-tests.txt` when it is genuinely nondeterministic,
with a reason, by test description (numbers shift when tests are added):
`spec:t/spec/timer.raku#fires once after 500ms  # races the virtual clock`.
A crashed unit-test binary (`test binary crashed`) is never flaky. Never
use it to hide a real failure.

See `docs/testing.md` for the full reference.
