---
name: add-builtin
description: Add a builtin sub or method to microraku and decide between the Raku prelude and Rust (crates/builtins). Use when a spec/roast/difftest fails because a builtin is missing.
---

# Adding a builtin

Status: the crates exist as stubs; the prelude loading mechanism and the
builtins registration API are being built for M1. Check
`crates/prelude/src/lib.rs` and `crates/builtins/src/lib.rs` for the current
API before following the steps below.

## Prelude (Raku) or Rust?

Default to the **prelude** (`crates/prelude`, builtins written in Raku and
embedded as text):

- anything that calls a closure or user code (`map`, `grep`, `first`,
  `sort` with a comparator, `reduce`, ...);
- anything expressible with existing builtins (`.sum`, `.join`, `.kv`, ...).

The host build loads the prelude at startup, so editing it needs no Rust
rebuild; the board build compiles it on the host and bakes it into flash.

Use **Rust** (`crates/builtins`) only when measurement shows a need
(hot path, size, or a primitive that cannot be written in Raku: string
internals, numeric primitives, HAL access). Rules for Rust builtins:

- `#![no_std]` + `alloc`; no `derive(Debug)` / `core::fmt` on hot paths.
- Never call Raku code directly: return a *call request* to the interpreter
  (`docs/design.md`, "Coroutines").
- Root any heap `Value` held across an allocation on the GC root stack
  (`docs/adr/0003-heap-layout-and-gc.md`).
- Only profile features (`PROFILE.md`); new dependencies need an ADR.

## Steps

1. Write a failing spec test first (skill `add-spec-test`), and a
   `t/diff/*.raku` program if the output format matters (`.gist`, `.raku`,
   Num formatting must match Rakudo).
2. Implement in the prelude or in `crates/builtins`.
3. `just check`, `cargo test -p builtins` (Rust) or `just spec <file>`,
   `just spec-stress <file>`, then `just gate`.
4. If the builtin unblocks roast tests, remove their entries from
   `roast-fudges.txt` and ratchet `[roast] passing_min`.
