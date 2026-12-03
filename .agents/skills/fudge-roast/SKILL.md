---
name: fudge-roast
description: Enable a roast (Raku spec suite) file for MicroRaku - fetch roast, fudge out-of-profile tests with roast-fudges.txt, whitelist the file and ratchet the passing count. Use when growing roast coverage or when `just roast` reports a regression.
---

# Fudging a roast file

Roast is upstream (`third_party/roast`, gitignored, pinned in `roast.lock`),
so we never edit it. Out-of-profile tests are fudged via `roast-fudges.txt`,
which injects `#?microraku` directives before roast's fudge rules apply.

1. Fetch the checkout: `cargo run -p xtask -- roast-fetch`
   (`--update` re-pins to the current upstream HEAD; then re-check anchors).
2. Pick a file whose features are mostly In/Simplified in `PROFILE.md`.
3. Add directives to `roast-fudges.txt`, one per line:

   ```
   S02-types/array.t  42                  skip 2 "needs Rat"
   S02-types/array.t  /is-deeply @a.sort/ todo   "sort stability"
   S02-types/array.t  /EVAL/g             skip   "EVAL is out of profile"
   ```

   The anchor is a line number of the original file or `/literal text/`
   (first match; `/text/g` = every match). Point it at the first line of a
   test statement, or at a column-0 `{` to cover a whole block. `skip`
   replaces tests with `skip()` calls so the plan still adds up; `todo` keeps
   them running but expected-to-fail. Prefer `todo` for in-profile features
   that are merely unfinished, `skip` for out-of-profile ones or tests that
   die.
4. Inspect the result: `cargo run -p xtask -- fudge --stdout S02-types/array.t`
   (fudged copies of the whitelist go to `target/roast-fudged/`).
5. Add the path to `roast-whitelist.txt` under the milestone header (`# M1`).
6. Run `just roast`. It counts passes per test; if the count went up, raise
   `[roast] passing_min` in `budgets.toml` (or `cargo run -p xtask -- roast
   --ratchet`). The count must never go down.

Semantics follow roast's Perl `fudge` (ported in `crates/xtask/src/fudge.rs`,
checked against roast's own golden files `third_party/roast/t/*.out_*` by
`cargo test -p xtask`), including `#?DOES N`, version directives and `emit`.
Until `port-host` can run `say 1` (before M1), `just roast` prints `SKIP` and
exits 0. Entries in `roast-fudges.txt` for a file missing from the checkout
are an error; entries for a file not in the whitelist are warned about and
unused.
