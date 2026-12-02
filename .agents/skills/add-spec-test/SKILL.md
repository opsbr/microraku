---
name: add-spec-test
description: Add a microraku spec test (t/spec/**/*.raku, TAP via the Raku Test module) or a differential test program (t/diff/*.raku). Use when implementing or fixing a language feature or builtin.
---

# Adding a spec test

Spec tests are our own tests of the Pico profile (`PROFILE.md`). Every file in
`t/spec/` runs on the host interpreter and must pass.

1. Pick or create a file by area, e.g. `t/spec/S04-statements/given.raku`
   (mirror roast's `Sxx-area` names when a roast area fits).
2. Write it with the Raku `Test` module. Keep it inside the profile and
   deterministic (no wall-clock time, no hash-order dependence):

   ```raku
   use Test;
   plan 3;

   is 1 + 2, 3, 'addition';
   is-deeply [1, 2].map(* * 2).List, (2, 4), 'map';
   throws-like { die "x" }, X::AdHoc, 'die throws X::AdHoc';
   ```

   Use `subtest` for groups; `todo 'reason';` before a test that documents a
   known gap (it must still be in the profile).
3. Optional per-file setup:
   - `# microraku-args: --heap-limit 409600` in the first 20 lines adds
     command-line arguments;
   - a sibling `<name>.events` file (hal-fake event script, e.g. "pin 15 falls
     at t=500ms") is passed as `--events <name>.events` for react/whenever tests.
4. Run it: `just spec t/spec/S04-statements/given.raku` (or
   `tools/run-host <file>`), then `just spec-stress <file>` for anything that
   allocates, then `just gate`.

Until `port-host` and the Raku-side `Test` module exist (milestone M1) spec
tests cannot run: `tools/run-host` fails with "microraku binary not found", or,
with the placeholder port-host, every file fails with `exit 2`.

# Adding a differential test

Programs in `t/diff/*.raku` print plain output (no `Test` module) and are
compared against Rakudo (and mutsu when installed):

1. Write a small in-profile program; print results with `say`.
2. Hash iteration order is random: sort explicitly, or add
   `# difftest: sort-lines`. For floating point add `# difftest: num-digits=12`.
3. Check it on the references first:
   `cargo run -p xtask -- difftest --check-refs t/diff/<name>.raku`.
4. Intended differences (no NFG, 31-bit Int, ...) go in
   `known-divergences.txt` as `t/diff/<name>.raku  # reason`.
