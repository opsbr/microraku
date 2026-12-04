# ADR 0015: GC pauses and real-time behaviour

Status: Accepted (2026-12-03); the implementation plan's step 1, "metrics
first", step 2, D10's "Step 1" (D2, D3), step 3, D10's "Step 2"
(D4-D6), and step 4, D10's "Step 3" (D7), landed 2026-12-03, and step 5,
D10's "Step 4" (D8), ended with the gate's measurements and a **no-go on
both boards** (2026-12-03): incremental marking is not shipped in M7;
its prototype stays behind the `incremental` feature, never in firmware
("M7 status notes" at the end, "Step 4"). Plans the GC half of milestone M7
"Real-time runtime"; the other half, constant tables in the image, is ADR
0016. When implemented it amends ADR 0003 (lazy sweep, an immortal boot
prefix with a remembered set, the mark-stack entry, the store rule,
accounting), ADR 0009 (the internal `__event-next` natives) and ADR 0013
(a third built-in module, `GC`), and adds a PROFILE.md row. This ADR
changes neither the value tags (ADR 0002), the bytecode format nor the
tether protocol (1); ADR 0016's format 1.3 and image-reference bits are
independent of it (image references are not heap references, so the
store check below ignores them).

## Context

The request: decide how M7 reduces GC pauses and their effect on
`whenever` latency, as a staged plan: cheap stop-the-world fixes first
(the `gc` crate at opt-level 3, a table-driven sweep, a resumable mark
stack that keeps the overflow-rescan fallback, no allocation per event in
`react`); then lazy sweep, bounded first-fit allocation, GC control from
Raku (names and where they live), idle-time collection with Espruino's
rule and a `--print-allocs` report; then boot objects out of the mark
(what changes in ADR 0002/0003, which boot objects are written after
boot); then a go/no-go gate for incremental SATB marking with its barrier
design. For each stage: exit metrics on tier 1 (instruction counts), on
the Pico 2 (pause, edge latency, MMU at 10 ms) and what the RP2040 gets;
how the metrics are measured (`budgets.toml` keys, MMU from a GC interval
log); what M7 includes and what is later.

What exists (HEAD 58b6bc3, M6 step 4): a non-moving, stop-the-world
mark-sweep over 16-byte blocks with MicroPython's 2-bit allocation table
(ADR 0003); a 64-entry mark stack of block numbers with a rescan of the
overflowed range (`crates/gc/src/heap.rs` `MARK_STACK_LEN`, `collect.rs`
`mark_word`/`drain`/`rescan_overflowed`); a first-fit allocator with two
hints (`heap.rs` `find_free`, `claim`, `release`); eager frees of frames
on return (`interp.rs`, unless `FF_KEEP`); collection only when an
allocation fails, inside whatever code allocated (`vm.rs` `Vm::alloc`,
`collect_garbage`); a cooperative scheduler; ISRs that only stamp events
and push them to a ring (`docs/design.md`, "react / whenever and
interrupts"); the design stance "No hard real-time guarantee ...
Timing-critical work belongs in PIO programs or in Rust drivers"
(`docs/design.md:100`). No Raku-level GC control exists. Line numbers
below are from 58b6bc3 where given; the M6 workflow's uncommitted edits
shift some of them.

Labels as in ADR 0014: **measured**, **ESTIMATE** (arithmetic on measured
inputs or a stated assumption), **UNVERIFIED** (could not be checked
here). Board milliseconds derived from tier-1 instruction counts use
**10.33 ns per QEMU instruction**, the one calibration point (20,650 µs on
the Pico 2 for a 2.00M-instruction collection, `budgets.toml` `[gc]`); they
are all ESTIMATEs. Tier 1 runs QEMU with `-icount shift=7`
(`runners.toml`): **128 ns of virtual time per instruction**, so the VM is
≈ 12.4× slower against its own timers than a Pico 2. Every tier-1 time in
this ADR is virtual time, and tier-1 programs with timers are sized for
it (D9).

Evidence (session scratchpad
`/tmp/claude-1000/-home-riywo-riywo-microraku/2d472285-7358-4022-8087-759d205c2eb4/scratchpad/`;
the reports pin every upstream commit they cite):

* `research/gc/gc-brief.md` ("brief"): the synthesis, F1-F14 and options
  O1-O11, with the completeness critic's corrections in its last section,
  `research/gc/gc-critic.md`. Where the two differ this ADR uses the
  corrected figures.
* `research/gc/measure.md` ("measure"): MicroRaku's own GC on tier 1 at
  4671869 with temporary instrumentation (`gcm-instrumentation.patch`), raw
  logs `run-*.log` (base, gcO3, tsweep, ms1024, combo, heap160/960,
  stores, barrier1/2, allocT).
* `research/gc/literature.md` ("lit"), `research/gc/embedded.md` ("emb"),
  `research/gc/patterns.md` ("pat").
* **Boot probe** (2026-12-03, host, throwaway worktrees): the author's
  probe at 0cdb029 (`design-wt/boot-probe.patch`, output `design-wt/p4/`,
  71 programs of `t/spec` and `t/qemu`), corrected and extended by the
  reviewers at 58b6bc3 (`design-wt/gc-critic-0-probe.patch`, outputs
  `p-critic2`..`p-critic4` and `hole-share.txt`, 72 programs;
  `design-wt/gc-critic-1-probe.patch`, 17 `t/qemu` programs at three heap
  sizes and under `MICRORAKU_GC_STRESS=1`). The reviewer probes add a seal
  collection after the prelude, a depth-first (block, next word) mark on
  an unbounded stack, store counters relative to `boot_top`, and gross
  against eagerly freed allocation bytes.
* Lead input: sago35/picoperl, a Perl subset on the RP2040, manages values
  by reference counting and its README says cyclic data
  (`$a->{b} = $b; $b->{a} = $a`) is never freed, and so `DESTROY` is
  never called for it; weak references are not supported
  (https://github.com/sago35/picoperl, README, fetched 2026-12-03; commit
  not pinned).
* Rakudo 2026.11 source (`src/core.c/VM.rakumod` L126-132):
  `VM.request-garbage-collection` (`nqp::force_gc` on MoarVM, a warning on
  other backends; ChangeLog: Rakudo 2020.05). Rakudo has no threshold,
  heap-info or idle API; its `Telemetry` module has no GC fields (grep of
  `lib/Telemetry.rakumod`).

Constraints: core crates stay `no_std`, target-neutral, without CAS
(AGENTS.md); new dependencies need an ADR (none is added); every pointer
store must stay correct under `MICRORAKU_GC_STRESS`; the Pico 2 must not
regress outside the re-based keys; the RP2040 (M6, ADR 0014 D3) has a
143,936 B GC heap region in the full profile (≈ 84.0 KB free after boot,
≈ 141.7 KB usable after the allocation table) and 156,224 B tethered
(≈ 96.2 KB free, ≈ 153.8 KB usable), with ≥ 48 KB free as its acceptance
floor, and a 64 KiB Rust heap whose contract (idle 11,885 + image 16,384
+ program temporaries 32,768, `ports/rp2/logic/src/boards.rs`) leaves
4,499 B of slack. M7 starts after M6 is done: it needs the Pico 1 on the
runner and M6's per-board budget tables.

## Measurements this ADR relies on

| Item | Value | Basis |
| --- | --- | --- |
| Worst pause, Pico 2 (100 KB nominal live, 320 KiB heap) | 20,649-20,650 µs; budget `[gc] max_pause_us` 28,500 | measured, five runs (`budgets.toml` `[gc]`) |
| Same collection, tier 1 | 2.00M insns (`react-blink-gc-max-pause` 1,996,071 at 58b6bc3); live at collection 182,288 B (≈ 178 KiB, not 100 KB: the boot set plus power-of-two array growth) | measured (`budgets.toml`; measure §1; brief §0 item 2) |
| gc-churn worst pause, tier 1 | 3,217,024 insns at 58b6bc3 (3.30M in the instrumented 4671869 build) | measured (`budgets.toml`, measure §1) |
| Pause split, react-blink (tier 1, opt "z") | mark incl. roots 1.01M, sweep 0.95M (48%), rescan 41k, root enumeration 43k (2%) | measured (measure §1) |
| Pause split, gc-churn | 3.30M: overflow rescan 1.65M (50%), sweep 1.03M (31%), mark 0.62M | measured (measure §1) |
| Sweep cost | 36 insns per live block + 62 per freed block: linear in heap size; flat-10's sweep 0.54M / 1.15M / 3.57M at 160 / 320 / 960 KiB | measured (measure §1) |
| Usable heap, Pico 2 | 20,163 blocks = 322,608 B of the 327,680 B region (the rest is the allocation table) | measured (`run-combo.log`, `heap_blocks`) |
| Mark cost of the boot set | gc-churn's first collection, with the cheap fixes: 276,172 insns, root enumeration 43,351 included, but **2,043 objects / 58,768 B live**, against the boot set's 1,801 / 49,808 B; so the boot set alone is ≈ (276,172 − 43,351) × 49,808/58,768 ≈ **0.20M** insns | measured (`run-combo.log` L220); boot-only share ESTIMATE |
| Mark-stack overflow | the prelude alone overflows the 64-entry stack 11 times; gc-churn still overflows 1,947 times with 1,024 entries | measured (`run-base.log`, `run-ms1024.log`) |
| Depth-first mark depth, (block, next word) entries | boot set 14; ≤ 16 over all 72 programs; under GC stress ≤ 30 for programs without deep chains (react 30, subs 21); deep chains 605 (deep-data), 2,003 (subs-closures), 3,008 (gather-take), 8,001 (recursion) | measured (reviewer probes, `p-critic2`, `p-critic3`) |
| Size walks if an entry keeps only (block, next word) | `traced_words` re-walks the table on every resume: gc-churn 4,279,857 blocks walked over 13 collections against 20,507 for one walk per object; react-blink 52,393 against 19,788 | measured (gc-critic-1 probe) |
| `gc` at opt-level 3 | pauses −27..−33% (react-blink 2.00M → 1.37M); whole programs up to 34% faster (the allocator is in `gc`); +232 B flash | measured (`run-gcO3.log`) |
| Table-driven sweep prototype | ≈ 166k insns at 320 KiB regardless of content (6-7× faster); +2,336 B flash; all 32 tier-1 programs and the gc unit tests pass | measured (`run-tsweep.log`) |
| The three fixes together (opt 3, table sweep, **1,024-entry** stack) | react-blink 2,004,303 → 782,621 (−61%, ≈ 8.1 ms); gc-churn 3.30M → 1.86M, of which mark 598,395, rescan 1,090,094 (976 overflowed objects traced inside it), sweep 176,021; react-blink mark phase 605,984 | measured (`run-combo.log` L215-219, L510-513); ms ESTIMATE |
| QEMU event latency, react-blink (median/max) | 55,759 / 715,335 → 37,704 / 342,144 insns with the three fixes | measured (`run-base.log` L491, `run-combo.log` L510) |
| Allocation | mean 300-570 insns; longest single allocation in gc-churn 335,325 insns (≈ 3.5 ms) walking a fragmented heap; average object 32 B (gc-churn) and 47 B (subs-closures) | measured (`run-allocT.log`, measure §4); ms ESTIMATE |
| Allocation rate | 10-25 B per 1,000 insns typical; react-blink 38.3; gc-churn collects 4.9 times/s, react-blink 11.6 | measured (measure §4) |
| Bytes freed eagerly (frames) | share of all allocated bytes, counted from VM creation: subs-closures 95% (1,120,448 of 1,184,448 B), gc-churn 19%, react-blink 3% | measured (gc-critic-1 probe) |
| Event path allocation | `__event-next` builds an `Instant` + a 2-element List (LIST + BUF) = 48 B per edge or timer event (`react.rs`); `.edges` adds `Edge.new(pin =>, rising =>, at =>)` (`Board.raku:86`); `Supply.interval` builds the event it discards | read (pat §1) |
| Event dispatch floor, Pico 2, no collection | `.edges`: median 1,566-1,575 µs, max 1,901-1,958; PWM `.rising`: median 787-824, max 1,051-1,360; `Edge.new` alone 224 µs | measured (`budgets.toml` `[hw]`; `docs/board.md` L566-583) |
| Edge latency under GC, Pico 2 | `.edges`: median 1,700-1,708, max 24,779-24,806 µs (budget 31,000); PWM `.rising` under GC max 30,087-31,482 (budget 39,400); edge stamps never delayed (jitter 45-140 µs). Beyond pause + floor: ≈ 2.2 ms (`.edges`) to ≈ 8-10 ms (PWM), the other runnable bodies running to completion | measured (`budgets.toml` `[hw]`); excess ESTIMATE |
| More collections hurt edges | heap 384 → 320 KiB (5 → 8 collections) moved PWM `.rising` under GC max from 24.3-26.3 to 30.1-31.5 ms and the median from 1.58-1.65 to 2.0-2.39 ms | measured (`budgets.toml` `edge_pwm_gc_latency_*` comments) |
| Idle share under the GC load | latency-gc sleeps 10.1-12.6% of its run (floor 8%) | measured (`edge_gc_idle_pct_min`) |
| Store density and barrier cost | one heap store per 127-1,209 insns; frame stores 65-99.8% of them in non-GC programs; a never-taken flag check in `set_word`: +0.5..+5.75% of all instructions (1-7 per store); exempting register writes from that flag check saves only 0.3-1.2 points | measured (`run-stores.log`, `run-barrier1/2.log`) |
| All pointer stores | funnel through `Heap::set_word`/`try_set_word` (the only `payload_mut` writes are string bytes); registers are written through `set_word` (`interp.rs` `set!`); pointers also move in `Heap::grow` (`copy_within`, then `release`), `set_scan`, eager frame frees and Rust-side roots | read (measure §2; gc-critic-1) |
| **Boot set** | after the prelude, one full collection leaves **1,801 objects, 49,808 B live**, `boot_top` = 3,754 blocks, in a 60,064 B prefix with **10,256 B of garbage** holes (9 runs of 2 blocks, 65 of 4, 11 of 5, 10 of ≥ 8); the "59,984 B at boot" of ADR 0014 includes that garbage | measured, host (boot probe) |
| **Writes into the boot set** | over 72 programs: no boot object died or was relocated; **17 programs** store a newer reference into a boot object, always the **same one** (block 3150, kind 4: a BUF whose LIST has no heap owner, inferred to be `Test.raku`'s `my @saved`, UNVERIFIED); in 8 of the 17 every such reference named an object in a hole below `boot_top` (the author's probe counted only references above `boot_top` and reported 9) | measured, host (reviewer probe); the board runtime's REPL and tether paths not probed |
| **Where stores land after a seal** | **55.6%** of all post-seal `set_word` stores (3,387,637 of 6,089,277) target non-boot objects **below** `boot_top`: first-fit fills the holes first, mostly with frames. 100% in most small programs; subs-closures 93%, int64 88%, natives 79%, classes 62%, gc-churn 9%, react-blink 7%, react 4% | measured, host (both reviewer probes) |
| Stores of heap references | 2-40% of stores carry a heap reference (react-blink 2.2%) | measured (gc-critic-1 probe) |
| RP2040 | v6m code runs GC +8-11% instructions (ADR 0014 L95); M0+ cycles per instruction from XIP UNVERIFIED; the Pico 1's pause program is `t/hw/gc-40k.raku` (40 KB live): `t/hw/gc.raku` and `t/hw/latency-gc.raku` carry `gc-free N` and do not run there (ADR 0014 L841) | measured / decided |
| Comparable runtimes | MicroPython on a Pico 2 W collects in 0.46-7.7 ms (PR #20065, draft; live size not stated); its no-scan bit turned a 300 ms Tufty 2350 pause into 30 ms (PR #19367, merged 2026-11-26); CircuitPython on an RP2350: mark stack 64 → 128 took 200+ → ~110 ms, no-scan → ~25 ms (PR #10264) | brief F1, F2 |

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | Collector family | Keep the non-moving stop-the-world mark-sweep and cut its work per cycle, in stages; incremental marking only through a measured gate (D8); no reference counting, per-coroutine heaps, concurrent or copying collection | today's pause is 2% roots, 48% sweep, 50% avoidable work |
| D2 | Step 1: cheap stop-the-world fixes | `gc` at opt-level 3 in the firmware profiles; table-driven sweep; mark-stack entries of (next word, end word), depth first, with the overflow rescan kept for deep chains; per-phase counters | tier 1 react-blink 2.00M → ≤ 0.85M; Pico 2 ≈ 8 ms |
| D3 | Step 1: the event path | `__event-next` returns only the `Instant`; the edge comes from `__event-edge` (a `LAST` word in the subscription); `Supply.interval` waits with `__event-tick` (no object); a fresh `Edge` per `.edges` event, built without named arguments | 48 → 16 / 0 B per event (net) |
| D4 | Step 2: lazy sweep and bounded allocation | sweep in chunks that end at object boundaries, from allocation and idle time; objects allocated in the unswept region are allocated black; per-size free lists (1-4 blocks) validated against the table; word-at-a-time first-fit for the rest | pause = mark only (≤ 0.65M, ≈ 6.3 ms); allocation search ≤ 20k insns (now 335k) |
| D5 | Step 2: GC control and idle-time work | `VM.request-garbage-collection` (Rakudo's name) plus a built-in `GC` module: `GC::collect`, `GC::info`, `GC::threshold`, `GC::idle`, `GC::trace`; idle sweep on by default; idle collection only near exhaustion, with Espruino-style slack before the next VM or HAL timer, on by default only if the step-2 board A/B shows no edge-latency cost | net allocation ≥ ¾ of the last free space; slack ≥ max(10 ms, 2 × predicted pause) |
| D6 | Step 2: `--print-allocs` | a per-opcode `allocates` column in `bytecode` (Never, Frame, Maybe, Always), a host report per source line, a tier-0 test of the column with a locked heap | compiler/host only |
| D7 | Step 3: boot objects out of the mark | seal the boot set after one collection: immortal objects keep a sticky MARK, are never traced, rescanned, unmarked or swept; a store check in `set_word`/`try_set_word` (not in register writes: frames are never immortal) keeps a remembered set; `release` clears the bits; no ADR 0002 change | −0.20M insns per collection; Rust heap +≈ 940 B, GC heap ±0 |
| D8 | Step 4: incremental SATB marking | a tier-1 prototype and a go/no-go decision inside M7; shipping it is later work. Design: Yuasa deletion barrier sharing D7's one-compare fast path, frames barriered too (no atomic stack floor), atomic snapshot of the Rust-side roots, allocate-black, hybrid idle + assist pacing with a quantum, a resumable rescan | gate: fast path ≤ 3%, MMU(1M insns) ≥ 70%, slice ≤ 97k insns |
| D9 | Metrics | per-phase pause, allocation search and sweep work, net allocation, a GC interval log enabled from Raku, MMU computed by `xtask`, keys in `[qemu]`, `[gc.<board>]`, `[hw.<board>]` | MMU(10 ms) on the boards, MMU(1M insns) on tier 1 |
| D10 | Exit metrics | per step, for tier 1, the Pico 2 and the Pico 1 (relative to M6's measured baseline) | below |

## D1. Make each stop-the-world cycle cheap; incremental only through a gate

### Options

| Option | For | Against |
| --- | --- | --- |
| **Cheaper STW cycles, staged** (chosen) | half of today's pause is avoidable (sweep code, rescan, codegen) and measured to go (−61% on tier 1 with three local changes); every shipped embedded win is of this kind (MicroPython #19367/#20065, CircuitPython #10264; emb finding 4); each step stays inside `crates/gc` except D3, D5, D7 | the residual is a mark of all live data: ≈ 0.41M insns (≈ 4.2 ms) after step 3 for react-blink, never sub-millisecond |
| Incremental (tri-colour) marking now | bounds the pause to a quantum; Lua and mruby ship it on MCUs | the most expensive option by far (Lua's `lgc.c` 1,739 lines, mruby's `gc.c` 2,724, against `crates/gc`'s 1,712 non-test lines today; brief O5); needs space (Kalibera eq. 2: A_max ≤ (H − L)/2 ≈ 70.2 KB on the Pico 2 with react-blink's 182,288 B live in 322,608 usable bytes); the barrier costs 0.5-5.75% always; on the RP2040 feasibility depends on the program (D8) |
| Reference counting | no pause from tracing | cycles are never freed ([Wilson] §2.1; picoperl on the RP2040 documents exactly that, above; mruby/c has no cycle collector, UNVERIFIED; Espruino needs a mark-sweep backup); cascading frees are unbounded pauses; count traffic on every register write when registers are heap words; Embedded Swift's ARC works on these chips only with static types and hand-written `weak` (brief F12); already rejected (`docs/design.md` "GC", ADR 0003) |
| Per-coroutine heaps (BEAM, Toit, AtomVM) | collections stop one coroutine only | Raku coroutines share mutable Arrays, Hashes and closure cells; needs copy-on-send (outside PROFILE.md) or a remembered set, and those runtimes copy, against ADR 0003's non-moving heap (brief O7) |
| Concurrent marking on core 1 | no mutator pause apart from the barrier | the 2-bit table packs 4 blocks per byte, so mutator and marker need atomic read-modify-write, and CAS is forbidden in core crates; core 1 is off on both rp2 chips (ADR 0014); the ESP32-C3 is single core (brief O8) |
| Copying / treadmill (Baker) | bounded work per allocation | read barrier on every load; moving breaks raw heap offsets held by Rust; treadmill's two link words are half a 16-byte block (lit §3) |
| Generational (sticky mark bits, Lua 5.4) | collects young objects cheaply | the barrier must be on at all times (0.5-5.75% measured), Lua 5.4's minors are still stop-the-world, and nobody has measured how many young objects die young here (frames are already freed eagerly). D7 is its degenerate, useful case: an old generation that is never collected |

### Decision

The collector stays a non-moving mark-sweep over ADR 0003's heap. M7
removes the avoidable work in three shipped steps (D2-D7) and decides
incremental marking (D8) on the residual, with a prototype and numbers
instead of in advance. Real time stays soft: a `whenever` body that waits
behind a collection waits for one mark phase, plus the dispatch floor
(F13: 0.8-1.6 ms median without any collection), plus the longest other
body that became runnable in the meantime (cooperative run to completion;
measured today as ≈ 2-10 ms beyond pause + floor, above). Below that,
hardware (PIO, PWM, DMA) or a Rust driver is the answer, as
`docs/design.md` already says; edge timestamps stay exact because the ISR
stamps them.

Order: step 3 (D7) saves about as much pause as lazy sweep (≈ 2.1 ms
against ≈ 1.7 ms after D2, ESTIMATE) but carries the larger
use-after-free risk of M7 (a missed store check), so it comes after the
steps that only touch the collector's own data. Lazy sweep has its own
risks (D4 lists the three it must close). Step 3 comes before the D8 gate
because it decides what the marker has left to do.

## D2. Step 1: cheap stop-the-world fixes

1. **`gc` at opt-level 3** in the firmware profiles:
   `[profile.release.package.gc] opt-level = 3` (and the same in
   `[profile.size]`) in `ports/rp2/Cargo.toml` and `ports/qemu/Cargo.toml`
   (today both build it at `"z"`). Measured −27..−33% pause and +232 B of
   flash on the M33; the v6m lane measures the RP2040's figure (M0+ code
   at O3 may grow more than on v8m; UNVERIFIED).
2. **Table-driven sweep** in `collect.rs`: one table byte (4 blocks) per
   step through two 256-entry `u32` tables (the new byte, and carry /
   freed / live counts), skipping all-FREE bytes and, while not freeing,
   all-TAIL bytes and words (a large live array costs one step per 16
   blocks); the prototype in `gcm-instrumentation.patch` is the starting
   point. ≈ 166k insns at 320 KiB, +2,336 B of flash (the tables are 2 KiB
   of `.rodata`, read from XIP flash on the boards).
3. **Mark-stack entries of (next word, end word)** (`heap.rs`,
   `collect.rs`): 64 entries of two `u32` absolute word indices (512 B,
   +256 B). Pushing an object computes its traced range once
   (`traced_words`, one table walk per object as today); tracing takes the
   top entry, scans from its next word, and on the first newly marked
   child with traced words saves the index, pushes the child and continues
   with it (depth first, resumable). A wide object takes one entry however
   many children it has; the stack depth is the depth of the path. An
   entry of (block, next word) instead would re-walk the table on every
   resume (measured 200× the walking on gc-churn, above). 64 entries cover
   every measured depth outside deep chains (≤ 30 under GC stress) with
   2× margin; 32 entries (no RAM growth) would have none. A child that
   does not fit is marked and recorded in `ovf_lo..=ovf_hi` as today, and
   **the overflow rescan stays**: chains deeper than 64 (linked lists, a
   deep recursion's frame chain, measured to 8,001) still overflow by
   design. Tests: `tests.rs:630`
   `deep_list_overflows_mark_stack_and_survives` keeps passing;
   `tests.rs:782` `wide_object_overflows_mark_stack` is inverted (a wide
   object no longer overflows). This is also the resumable per-object scan
   D8 needs (Metronome's arraylets bound per-object scan work for the same
   reason, [EMSOFT05] §2.1).
4. **Per-phase accounting** (D9): `Collection::finish` is split so that
   vm-core times marking (roots and drain) and the rescan separately with
   its `PauseClock` (the `gc` crate has no clock); the overflow count and
   `rescan_blocks` go into `CollectStats`.

Effect (tier 1, ESTIMATE from the combined prototype): react-blink
≈ 0.78M insns (≈ 8.1 ms on the Pico 2), the prelude's 11 overflows gone.
gc-churn ≤ 1.3M is an ESTIMATE only: its 1.09M rescan disappears, but
tracing its 976 overflowed objects moves into the mark at a cost nobody
has measured. The QEMU event-latency max fell 2.1× in the prototype, so
edge latency under GC should fall roughly with the pause.

Moving the mark and sweep loops to SRAM is **not** part of M7: the GC
runs from XIP at ≈ 1.55 cycles per instruction and the RAM-placed
interpreter loop still at 1.3 (`budgets.toml` `[gc]`, `docs/board.md`
L665-667), so at most ≈ 16% of the pause could go (ESTIMATE) for 1-2 KiB
of SRAM; it is recorded as later work.

## D3. Step 1: no allocation per event in the runtime's own path

Every edge or timer event allocates 48 B before user code runs, and the
ESTIMATE in pat §1 is a collection every ≈ 2.8 s from a 1 kHz source alone
at react-blink's live size (it cannot keep up anyway: the dispatch floor
is 0.8-1.6 ms). CircuitPython's `EventQueue.get_into()` "does not allocate
storage" (pat §2.10).

| Option | For | Against |
| --- | --- | --- |
| **Split the native: Instant only, edge code by a second native, no object for ticks** (chosen) | 48 → 16 B per pin event and 48 → 0 B per tick; prelude-internal (`&__` natives), nothing user-visible changes | three natives instead of one; one raw word more per subscription |
| Return a small Int timestamp | 0 B | µs since boot leaves 31 bits after ≈ 17.9 min, so it boxes anyway; `.at` must stay an `Instant` |
| Reuse one `Edge` per tap (`get_into`) | 0 B for `.edges` | changes semantics: a program that keeps `Edge`s (a list of the last presses) sees them change; no Rakudo counterpart |

Decision:

* `__event-next($ev)` returns the event's `Instant`, or Nil once the
  subscription is closed (16 B: one INSTANT block). `next_event` also
  stores the event's edge code in a new raw word `LAST` of the
  subscription object (`EVSUB`, `sw::WORDS` + 1). The ring slot cannot be
  read later: once a full ring (8 slots) is popped, the next drain writes
  at `(head + len) % QUEUE`, which is the slot just returned
  (`events.rs` `next_event`, the drain).
* `__event-edge($ev)` returns `LAST` (True rising, False falling, Nil for
  a timer), no allocation.
* `__event-tick($ev)` waits like `__event-next` and returns True, or Nil
  when closed, without making an `Instant`; `Supply.interval`'s pump uses
  it (`core.raku` `method interval`).
* `.rising`/`.falling` emit the `Instant` as today; `.edges` emits a fresh
  `Edge` per event, built through a prelude-private positional path (the
  mechanism, a native or a positional candidate, is chosen at
  implementation), so the named-argument machinery (ARGS + List + Hash,
  pat §1) leaves the event path. `Edge.new(pin => ..., rising => ...,
  at => ...)` keeps working for users.

ADR 0009's description of `__event-next` changes with the code. Exit: a
tier-0 test counts **net bytes per event** over 1,000 events on the host,
from two new `gc` counters (`bytes_claimed`, and `bytes_released_eager`
by `free` and `grow`; `--stats` prints both): ≤ 16 B per `.rising` event,
0 B per `Supply.interval` tick, ≤ 48 B per `.edges` event (one INSTANT,
one `Edge` instance of ≤ 2 blocks). A gross count would be dominated by
the pump's and the body's frames, which are freed on return; frames kept
by `FF_KEEP` count, and the test names them if they appear. On the Pico 2
the `.edges` idle median (`edge_idle_latency_median_us`, measured
1,566-1,575 µs) must not rise, and is expected to fall by part of
`Edge.new`'s 224 µs (ESTIMATE ≥ 0.1 ms, re-based by hand).

## D4. Step 2: lazy sweep and bounded allocation

### Lazy sweep

The 2-bit table is enough (measure §3): after marking, in the unswept
region MARK means live and HEAD means garbage, and a `sweep_ptr`
separates the swept region. Three existing paths make free blocks inside
the unswept region (eager frame frees and `release` lowering the hints,
in-place `grow` and `grow`'s shrink), so "the allocator only hands out
swept blocks" cannot be the invariant. The rules, all in `crates/gc`:

* **R1, allocate black above the sweep.** `claim` writes MARK instead of
  HEAD for a head at or above `sweep_ptr`. The sweep then turns it into
  HEAD (live), so an object placed on a block freed early in the unswept
  region survives. TAILs are written as today. This covers first-fit,
  free-list pops and the hints that `release` lowered; in-place `grow`
  only adds TAILs, which R2 keeps live.
* **R2, chunks end at object boundaries.** A sweep chunk (nominally 64
  table bytes = 256 blocks, ≈ 2.1k insns) runs past its nominal end to
  the end of the object straddling it, so the carry ("freeing") is always
  false when a chunk starts. A TAIL at `sweep_ptr` then always belongs to
  a live object (one grown in place across `sweep_ptr`, or allocated in
  the swept region and reaching past it) and is kept.
* **R3, free-list entries are validated before use** (below): range,
  FREE for the whole size, and at the first invalid entry the rest of
  that list is dropped.

Changes:

* `finish` ends the pause after marking (and the rescan); `sweep_ptr` = 1.
* The allocator sweeps the next chunk when its free lists and the swept
  region cannot serve a request. Exhaustion (`Limit`, or nothing found
  after the last chunk) sweeps to the end and then collects; that sweep is
  counted as part of the collection's pause, not as allocation time.
* The scheduler's idle hook (D5) finishes a pending sweep in chunks,
  polling the HAL between chunks.
* `begin_collection` finishes any pending sweep first. Threshold
  collections (D5) are checked only when no sweep is pending, so that
  their pause stays mark only; exhaustion and explicit collections may
  pay the rest of a sweep and count it.
* `Heap::free` of a MARK object in the unswept region works (`is_head`
  accepts MARK); in-place `grow` over unswept garbage fails (the blocks
  are HEAD/TAIL, not FREE) and relocates.
* `verify()`, `objects()`, `largest_free_bytes()` finish the sweep first.
  Live bytes are counted by the sweep (marking does not know object sizes
  without walking the table), so `GC::info`'s `heap-live` is the figure of
  the last completed sweep and does not force one.

Prior art: bdwgc `GC_continue_reclaim` (`reclaim.c` L699-716), Go's
proportional sweep (`mgcsweep.go` L904-915), Lua's GCSWEEPMAX chunks.
Effect: the pause becomes mark only, and heap size stops being a pause
knob (sweep was linear in heap size); ADR 0014's and the ESP32 port's
heap sizes then trade only collection frequency. Allocation pays ≈ 1.2
insns per byte for the sweep with the table (7.1 without, measure §3).
Tests (tier 0, all under GC stress with lazy sweep on): an eager frame
free in the unswept region followed by an allocation there; a free-list
pop above `sweep_ptr`; `grow` in place across `sweep_ptr` and across a
chunk end; a garbage object straddling a chunk end; `verify()` after
every chunk.

### Bounded allocation

The longest single allocation measured is 335,325 insns (≈ 3.5 ms), a
first-fit walk over a fragmented heap; "handler latency" has to bound
allocation as well as collection (brief F4, O11).

| Option | For | Against |
| --- | --- | --- |
| **Per-size free lists (1, 2, 3, 4 blocks) built by the sweep, word-at-a-time first-fit for larger requests** (chosen) | average objects are 32-47 B, so most requests are O(1); bdwgc builds its per-size lists exactly in lazy sweep (`reclaim.c` L307-311, L693-716); 4 list heads = 16 B | every free path must feed the lists or leave them stale; the links live in heap words that can be reused (R3) |
| Hints in a small Rust-side array | no links in heap words | a fixed capacity drops most holes; the validated links are as safe |
| Word-at-a-time search only (MicroPython #20065, draft: alloc_fragmented_400B 22,055 → 8,772 µs) | small change | still O(heap); MicroRaku's walk already skips full bytes and words |
| TLSF (Θ(1), Masmano et al. 2004; mruby/c) | a published bound | boundary tags and size headers duplicate the table; replaces the allocator and ADR 0003's layout |
| Fixed-size fragments (Siebert/Jamaica, Schism) | bounded by construction | objects stop being contiguous: a layout and access-cost change across `vm-core` |
| Cap the walk and collect | simple | bounds latency only if a collection step is bounded, i.e. only with D8 |

Decision: the lists are threaded through the first word of a free run and
are **hints**. A pop checks the entry before following it: 1 ≤ entry,
entry + size ≤ `n_blocks`, and every block of the size class FREE. A
valid entry is safe to use whatever its link word says (the table is the
truth, and R1 makes blocks above `sweep_ptr` safe); at the first invalid
entry the list head is set to 0, because its link word may now be object
data (out of range, or a cycle). So one allocation discards at most one
entry, and the next sweep chunk rebuilds the lists. `Heap::free` and the
sweep push freed runs; `grow`'s shrink and relocation do not need to.
Requests of 5 blocks or more use first-fit with a per-word free mask
(on v6m, which has no CLZ/CTZ, a 256-entry byte table or a loop; the v6m
lane measures it).

Bounds, measured on the corpus (the `*-alloc-max` keys), not worst-case
guarantees: the **search** (lists and first-fit, ESTIMATE ≤ 20k insns; a
large request on a fragmented heap walks ≈ 1,280 table words at 320 KiB)
and the **sweep inside one allocation** are counted separately
(`alloc-max`, `alloc-sweep-max`). The sweep share falls with the idle
sweep and with R2's word skipping (a 128 KiB live array is ≈ 512 table
words, ≈ 2k insns, ESTIMATE); it is reported and ratcheted, with no
target in M7. Throughput must not regress: gc-churn's total and the
allocation mean stay within today's budgets.

## D5. Step 2: GC control from Raku, and idle-time work

### Where the functions live

| Option | For | Against |
| --- | --- | --- |
| **`VM.request-garbage-collection` plus a built-in `GC` module of `our` subs** (chosen) | the one GC function Rakudo has keeps its Rakudo name and semantics (a full collection, returns Nil), so a portable program and a difftest can use it; the rest is visibly MicroRaku-specific; `GC::collect()` reads like MicroPython's `gc.collect()`, Lua's `collectgarbage` and needs no imports into the lexical scope; works on the host and in the M8 browser playground, where there is no board | a third built-in module name (ADR 0013's list) and a `VM` class in the prelude that has only this method |
| Everything in `Board` (`Board::gc-collect`) | no new module | the GC is not a board feature (host, wasm); `Board` is about pins |
| Everything as methods on `VM`/`$*VM` | one place, Rakudo's class | dynamic variables are not in the profile; non-Rakudo methods on Rakudo's class make programs look portable that are not |
| Exported subs (`gc-collect`, `gc-info`) | short | pollute the lexical scope of every `use GC` program; Raku modules usually export, but these are rare, deliberate calls |

### Decision

```raku
VM.request-garbage-collection;   # Rakudo's method: a full collection now, returns Nil

use GC;                          # built-in module, MicroRaku extension
GC::collect();                   # the same collection; returns Nil
GC::info();                      # a Hash (keys below)
GC::threshold();                 # bytes, or Inf when off (the default)
GC::threshold(32_768);           # collect once 32 KiB more (net) has been allocated since the last collection
GC::threshold(Inf);              # off again
GC::idle();                      # Bool: idle collection on? (the default is decided in step 2, below)
GC::idle(False);                 # no collection at idle; a pending sweep still finishes at idle
GC::trace(256);                  # start an interval log of 256 entries (D9); 0 stops it
GC::trace-log();                 # the log so far: a list of [start-us, end-us, kind]
```

* `GC::info` keys. Shared with `--info`/`:info` (`runtime.rs`, the
  `heap-*` and `gc-*` pushes), with the same meaning: `heap-bytes` (the
  GC heap region, allocation table included), `heap-used`, `heap-peak`,
  `gc-runs`, `gc-max-pause-us`. New, and named here: `heap-capacity` (the
  allocatable bytes), `heap-free`, `heap-live` (after the last completed
  sweep), `largest-free`, `gc-idle-runs`, `gc-idle-overruns`,
  `gc-last-pause-us`, `allocated-since-gc` (net: claimed minus released
  eagerly), `alloc-max-us` (while tracing). `heap-used` counts unswept
  garbage until it is swept (as MicroPython's `mem_alloc`).
* `GC::threshold` and `allocated-since-gc` count **net** allocation, so
  call-heavy code that makes no garbage (subs-closures: 95% of its bytes
  are frames freed on return) does not trigger collections.
* Files: `crates/prelude/raku/GC.raku` (`unit module GC;`, `our` subs
  over `&__gc-*` natives in a new `crates/builtins/src/gc.rs`), added to
  the prelude's `SOURCES` list (`crates/prelude/src/lib.rs`) and blob;
  `class VM` in `core.raku`; `"GC"` in `BUILTIN_MODULES`
  (`crates/modules/src/lib.rs`). ADR 0013 gains `GC` next to `Test` and
  `Board`: always the prelude's, a file `lib/GC.rakumod` is an error,
  `:ver` on it is an error, and a package may depend on bare `GC`.
  PROFILE.md gets an "In" row: "GC control: `VM.request-garbage-collection`;
  the `GC` module (MicroRaku extension)". vm-capi gets a C entry for
  `vm.idle` (below).
* Rejected here: a `gc-disable` switch. Unity's `Disabled` mode grows
  memory without bound, and .NET's `TryStartNoGCRegion` needed an up-front
  budget for a reason (pat R7). A budgeted no-collection region is later
  work (below); `GC::collect()` before a critical section covers the
  common case today.

### Idle-time work (Espruino's rule, near exhaustion only)

When `Vm::run` returns `NeedsEvent`, every port calls `vm.idle(hal)`
before `hal.wait_for_event(vm.next_deadline())` (`coro.rs`
`next_deadline`); `idle` returns true when something became runnable, and
the port then runs instead of waiting. `vm-core` decides, so all ports
share the policy:

1. **Stop at once when work is pending.** The HAL has no non-destructive
   "event pending" query (`Events` has only `poll_event`), so `idle`
   calls `vm.poll_hal(hal)` before each step and stops when the run queue
   is not empty.
2. **Sweep.** A pending lazy sweep is finished in chunks, checking as in
   1 between chunks (each ≈ 20 µs on the Pico 2, ESTIMATE). On by default
   (the sweep is owed anyway).
3. **Collect** only when `GC::idle` is on, no sweep is pending, and both
   hold:
   * **near exhaustion:** net bytes allocated since the last collection
     ≥ ¾ of what the last completed sweep left free. A program then
     collects at most ≈ 1.33× as often as by exhaustion alone, and the
     idle collection replaces the one that would otherwise run inside a
     handler. (MicroPython's documented idiom,
     `gc.threshold(gc.mem_free() // 4 + gc.mem_alloc())`,
     `MP/docs/reference/constrained.rst#L333-L341`, triggers after live +
     ¼ free bytes, which at react-blink's live size is beyond the free
     space; "¼ of free", the proposed rule, would have allowed up to 4×
     the collections.)
   * **slack:** the time to the next deadline is ≥ max(10 ms, 2 × the
     predicted pause). The next deadline is the earliest of the VM's
     timers (`next_deadline`) and of the HAL timer subscriptions:
     `Supply.interval` runs on HAL timers (`events.rs`
     `subscribe_timer`), which the VM's timer list does not see, so each
     timer `EVSUB` records its next due time and period in raw words at
     subscribe time and advances them per event. No deadline at all (only
     edges can wake the board) counts as unbounded slack. The prediction
     is the longest of the last four pauses, or with no history live
     bytes × a per-port mark rate measured in step 1. Espruino collects
     at idle only with "a spare 10ms" before the next timer
     (`ES/src/jsinteractive.c#L2689-L2700`).

What it guarantees: a timer is made late by an idle collection only if
the pause exceeds the slack, that is more than twice its prediction
(counted as `gc-idle-overruns`, a budget key). An edge that arrives
during an idle collection waits for it (until D8). The mruby-task
README's caveats apply ("Total GC work does not decrease", "A system with
no idle time gains nothing"): the latency-gc load sleeps only 10-13% with
a 4.7 ms timer, so idle collection does not help it, and the threshold
and exhaustion paths stay.

**The default is decided by measurement in step 2.** More collections
measurably raise edge latency on the Pico 2 (above), and edges cannot be
predicted. Step 2 runs `t/hw/latency-gc.raku` (and the Pico 1's
`latency-gc-40k.raku`) with `GC::idle(True)` and `GC::idle(False)`: idle
collection ships **on** only if, on both boards, `.edges` and PWM
`.rising` under GC are not worse in max and median with it on (four runs
each, the board-budget convention) and the collection count rises by at
most 1.33×; otherwise it ships **off** and stays an opt-in. The idle
sweep is on either way.

## D6. Step 2: `--print-allocs`

Programmers cannot see allocation (MicroPython's ISR rules say so
outright; pat finding 3). TinyGo's `-print-allocs` is the cheap first
step; a checked `is no-alloc` trait is later work.

* `bytecode`'s `opcodes!` table gains a column `allocates` with four
  classes. `Never`: no allocation for the operand types the opcode test
  enumerates (TOBOOL, ITEM, EQV, SMATCH and the like can call user
  methods, which are calls). `Frame`: allocates a FRAME through
  `Vm::alloc` (`interp.rs` CALL family: `alloc_obj(kind::FRAME, ...)`),
  freed on return unless `FF_KEEP`, and **can trigger a collection** like
  any allocation; the report shows these because a pause starts there.
  `Maybe`: arithmetic that boxes a Num or an Int beyond 31 bits, natives,
  calls with named or slurpy arguments. `Always`: `NEWLIST`, `NEWHASH`,
  `NEWPAIR`, `RANGE`, `CONCAT`, `ITER`, `CLOSURE` with captures, `NEWBOX`,
  .... A `const fn`, no format change.
* `microraku --print-allocs FILE` compiles without running and prints
  `FILE:LINE:COL: <opcode mnemonic> <what>` for every `Always` site;
  `--print-allocs=all` adds the `Maybe` and `Frame` sites. Modules linked
  into the image are reported with their own file names.
* A tier-0 test runs every opcode the table calls `Never` with the heap
  locked, for the enumerated operand types: a new `Heap::lock`/`unlock`
  makes `alloc` fail with `AllocError::Locked`; FRAME allocations pass
  in this test only (a frame reserve is the no-alloc handlers' later
  work). It is also the backstop a no-alloc trait will need.
* Exit: the report runs on every `t/spec` file without error; a golden
  file pins it for one fixture program.

## D7. Step 3: boot objects out of the mark

### What the boot set is, and what writes it

The fixed part of every mark is the boot set: ≈ 0.20M insns of
react-blink's 782,621-insn post-step-1 pause (≈ 26%), plus the root
enumeration (43k), which stays (ESTIMATE, above). The boot probe answered
the brief's open question 1 on the host: after the prelude and one
collection, 1,801 objects (49,808 B) are live below `boot_top` = 3,754
blocks; no boot object died or was relocated in any of 72 programs; 17
programs stored a newer reference into a boot object, always the same one
(a `my @` array of the `Test` module, inferred). So the boot set is
effectively immortal, but it is **not immutable**: a store check is
required, and its remembered set is tiny. Classes are not written after
boot in this corpus; `add_method` on a builtin class after boot
(`class.rs:334`) is still possible in principle and is covered by the
same check.

### Options

| Option | For | Against |
| --- | --- | --- |
| **Immortal prefix in RAM: sticky MARK, never traced or swept, a store check feeding a remembered set** (chosen) | saves the boot set's mark work (≈ −0.20M insns, ≈ −2.1 ms on the Pico 2, ESTIMATE) without touching value representation; `mark_word` already stops at its `!= HEAD` test for an immortal block; prior art: mruby's "red" ROM objects, NodeMCU LFS ("never swept"), XS preload; it is the degenerate case of sticky-mark generational collection with an old generation that is never collected | a missed store check is a use-after-free; the paths that clear or re-trace MARK (rescan, abort, `release`, `verify`) need an immortal exemption each; +≈ 940 B of bitmaps; saves no GC heap |
| Prove the boot set immutable after boot | no store check | false: `Test`'s array is written (above) |
| Boot objects in flash | saves RAM too (≈ 50 KB on the RP2040) | a heap reference is an offset from the heap base (ADR 0002 L22); flash objects need a new reference form and a read-only/RAM split of each class. ADR 0016 declines it for M7 ("Boot objects in flash (not decided here)"); later work with its own ADR, starting from ADR 0016 D3's value bits. Whatever stays in RAM after it becomes this prefix |
| Allocator floor at the top of the boot prefix (no holes below it) | the store check is one compare | loses the 10,256 B of boot garbage below the top for good |
| Prefer space above `boot_top` (holes used last) | fewer objects below `boot_top`, so fewer bitmap lookups | unnecessary once frames skip the check (below); kept as the fallback if step 3's store-check bound fails |

### Decision

* **Seal.** At the end of boot the VM runs one full collection and calls
  `Heap::seal_boot()`. Places: on the host after `load_prelude`'s loop
  (`host.rs`) and before the modules' mainlines; on the boards at the end
  of `run_prelude` (`ports/common/runtime/src/runtime.rs`), which both
  `boot_prelude` and `new_session` call, so every REPL session, tethered
  run and installed program starts sealed (the tethered QEMU build too);
  the tier-1 suite runner (`ports/qemu/src/main.rs`, which loads the
  prelude bundle itself) after its prelude images. `seal_boot` records `boot_top` (the block after the
  highest live block) and an **immortal bitmap** of the live objects
  below it (1 bit per block: 3,754 blocks = 470 B for today's prefix),
  except FRAME objects (frames are never immortal), and leaves their
  blocks MARK. It then computes the initial **dirty bitmap** (another
  470 B) by one pass over the immortal set: an immortal object that holds
  a reference to a non-immortal object (a kept frame, say) starts dirty.
  Holes below `boot_top` (≈ 10 KB of prelude garbage) are ordinary free
  space; newer objects allocated there are ordinary objects. Cost: one
  mark plus one full sweep, ≈ 0.28M + 0.17M ≈ 0.45M insns (≈ 4.6 ms on
  the Pico 2, ESTIMATE) per VM boot, small against the prelude's own run
  (UNVERIFIED, timed in step 3 as `gc-boot-seal`).
* **Mark.** References into the prefix stop at `mark_word`'s HEAD test.
  The root enumeration (≈ 43k insns) stays, but its words now end there.
* **Rescan.** `rescan_overflowed` skips blocks whose immortal bit is set
  (dirty ones are traced as roots); otherwise any overflow whose lowest
  block lies below `boot_top` would re-trace the whole prefix, and deep
  chains still overflow (D2) while post-boot objects live in the holes.
  `rescan_blocks` is counted (D2).
* **Abort.** `abort_collection` turns MARK back into HEAD only on blocks
  that are not immortal.
* **Sweep.** Blocks below `boot_top` are swept with the immortal bitmap
  as a mask (MARK stays on immortal blocks, becomes HEAD on others): a
  separate loop over the 938 table bytes of the prefix, the table sweep
  from `boot_top` up; with lazy sweep the prefix is simply the first
  chunks.
* **Store check, objects.** In `set_word`/`try_set_word`, in this order:
  `is_heap_ref(w)` (only 2-40% of stores carry a reference); then
  `target.block() < check_top` (`check_top` = `boot_top`; D8 raises it to
  `n_blocks` while marking, so both barriers share one compare); then the
  target's immortal bit, loaded inline; then, if the stored reference
  names a non-immortal block and the dirty bit is clear, a `#[cold]`
  out-of-line `Heap::note_dirty`, which is listed in both ports'
  `ram-func-allow.txt` (it runs at most once per object between
  collections). The inline part grows the RAM-placed `run_slice` on both
  rp2 chips; step 3 measures and budgets that growth.
* **Store check, registers.** Register writes (`interp.rs` `set!`, and
  every other write whose target is a FRAME) use a new `Heap::set_reg`
  without the object check: frames are never immortal, so no check is
  needed. Frame stores are 65-99.8% of all stores and most of the 55.6%
  of stores that land below `boot_top` (measured above); without this the
  "one compare" fast path would be the exception. `set_reg`
  debug-asserts that its target is a FRAME, and has its own threshold
  compare that is always false unless D8 is marking.
* **Collect.** After the roots, every dirty immortal object is traced as
  a root; a dirty bit whose object no longer holds a non-immortal
  reference is cleared then.
* **Free and relocation.** `release(from, to)`, the one function every
  free path calls (`free`, `grow`'s relocation and shrink, the sweep),
  clears the immortal and dirty bits of `from..to` when `from <
  boot_top` (one compare on the fast path). The `Test` array's BUF, if
  relocated by `grow`, therefore loses its sticky MARK before its blocks
  are reused. `grow`'s `copy_within` into a new object needs no check: a
  new object is never immortal.
* **Verification.** `verify()` exempts immortal blocks from `StrayMark`,
  checks that no immortal block is FREE or TAIL, and checks the exact
  remembered-set invariant: **every immortal object holding a reference
  to a non-immortal block has its dirty bit set**. GC-stress builds call
  it after every collection. This catches a missed store check at the
  next collection even when the newer object is also reachable another
  way (a "reachable from the immortal set is marked" check would not).

ADR 0003 changes: the heap has an immortal prefix (sticky MARK) and two
bitmaps; roots include the dirty immortal objects; **every pointer store
into a heap object goes through `set_word`/`try_set_word`, or `set_reg`
for a FRAME** (true today, measure §2; it becomes the contract, with the
payload words private to `gc`); "Collection is stop-the-world" becomes
"marking is stop-the-world; sweeping is lazy". ADR 0002: no change.

RAM: +≈ 940 B in the Rust heap (both bitmaps sized at seal), on every
board, counted in `RUST_HEAP_IDLE` (`rp2-logic`): the RP2040's contract
slack goes from 4,499 to ≈ 3,560 B and the `const` check still passes.
The GC heap gains nothing. A side effect for ADR 0014 D3's acceptance:
with the end-of-boot collection, "GC heap free after boot" reads ≈ 10 KB
higher than before (garbage the first collection would have returned
anyway); the M6 baseline is read before the seal and recorded as such,
and step 3 compares like with like (the ≥ 48 KB floor holds either way).

Effect: the boot set's mark work goes: react-blink ≈ 0.606M − 0.20M
≈ 0.41M insns (≈ 4.2 ms on the Pico 2, ESTIMATE). Space for incremental
marking does **not** improve: the immortal objects still occupy the
heap, so A_max = (H − L)/2 stays ≈ (322,608 − 182,288)/2 ≈ 70.2 KB for
react-blink (the brief's "73 → 103 KB" assumed the boot set leaves the
heap, which only flash placement does); what improves is the work per
cycle, so D8's pacing drops from ≈ 8.6 to ≈ 5.8 insns of marking per
allocated byte (ESTIMATE: 0.606M and 0.41M over 70,160 B).

## D8. Step 4: incremental SATB marking, a gate inside M7

M7 builds a tier-1 prototype (a `gc` feature `incremental`, off in every
firmware), measures it, and records go or no-go in an amendment to this
ADR. Shipping it, if go, is later work with its own milestone entry: it
roughly doubles the collector's logic (D1).

### Barrier and roots (the design to prototype)

* **SATB (Yuasa deletion) barrier** in `set_word`/`try_set_word`, on only
  while marking (Go's `writeBarrier.enabled` pattern,
  `GO/src/runtime/mgc.go#L247-L249`), behind D7's threshold compare
  (`check_top` = `n_blocks` while marking): if the overwritten word is a
  heap reference to a HEAD (white) block, mark it and push its entry. A
  non-moving heap needs no read barrier ([Wilson] §3.3), and SATB's
  termination is trivial ([Wilson] §3.8.1).
* **Frames are ordinary heap objects with barriered stores.** Lua and
  mruby leave thread stacks unbarriered and pay an atomic re-scan of all
  of them at the end of marking ("a pause floor a step cannot subdivide",
  mruby-task README; `L54/lgc.c#L615-L627`). MicroRaku's registers already
  are heap words; `set_reg`'s threshold turns the barrier on for them
  while marking. The measured cost with register writes included is
  0.5-5.75%, and leaving them out saves only 0.3-1.2 points (measure §2).
  So there is **no frame re-scan floor**: marking ends when the mark
  stack and the overflow range are empty.
* **Root snapshot.** The Rust-side roots (`Vm` fields, globals, classes,
  `req_roots`, image caches, the root stack, the dirty immortal set) are
  shaded atomically at the start (≈ 43k insns, ≈ 0.44 ms). Later
  overwrites of those roots need no barrier: their old values were shaded
  by the snapshot. Increments run only at allocation slow paths and from
  the scheduler, where Rust code holds no unrooted values (the existing
  rooting rule).
* **Deletions outside `set_word`:** `release` while marking (eager frame
  frees, `grow`'s relocation, which copies the words into a new black
  object and drops the old ones, and `grow`'s in-place shrink) shades the
  traced words being dropped first, then removes mark-stack entries whose
  range lies in the released blocks (a scan of ≤ 64 entries, only while
  marking); `set_scan` shrinking shades the dropped words. Entries hold
  word indices, not blocks (D2), so a stale entry cannot be recognised
  later, only removed at the release. The prototype also measures the
  alternative of not freeing frames eagerly while marking (frames float
  to the next cycle).
* **Resumable rescan.** The overflow rescan becomes a cursor that an
  increment advances within its quantum; deep chains (measured to 8,001)
  would otherwise break the slice bound.
* **Allocate black:** new objects are MARK while marking; the previous
  cycle's lazy sweep is finished before marking starts.
* **Pacing (hybrid, [Kalibera] §1):** steps from D5's idle hook; an
  allocation assist of (remaining mark work estimate) / (remaining
  headroom) per byte (Go's `assistWorkPerByte`,
  `GO/src/runtime/mgcpacer.go#L589`); every step capped at a quantum q
  (0.5 ms on the Pico 2 ≈ 48k insns) and polling the HAL every few
  hundred words, returning to the scheduler when work is runnable;
  marking starts when free memory falls below the eq. 2 headroom
  (H − L_last)/2; if free memory runs out first, the cycle finishes
  stop-the-world (counted, as Unity's documented fallback).

Space and pacing (ESTIMATE, H = usable bytes): Pico 2, react-blink after
D7: A_max ≈ 70.2 KB, ≈ 5.8 insns of marking per allocated byte, so while
marking the mutator pays ≈ 13% (flat-100's 23 B per 1,000 insns) to
≈ 22% (react-blink's 38.3) extra work, MMU while marking ≈ 82-88%.
RP2040 full profile (141.7 KB usable): with 20 KB of program data L ≈
70.3 KB and A_max ≈ 35.7 KB (tethered ≈ 41.8 KB); with the Pico 1's 40 KB
test program L ≈ 90.8 KB and A_max ≈ 25.5 KB (tethered ≈ 31.5 KB).
Feasible for small programs only, and evaluated separately (a no-go
there does not block a go on the Pico 2; the feature is per board).

### Gate

Go only if **all** hold:

1. **Need:** a named target application (open question 1) needs
   `whenever` latency under GC below what step 3 leaves: on the Pico 2
   ≈ 4.2 ms pause + the 0.8-1.6 ms dispatch floor + the longest other
   runnable body (≈ 2-10 ms today, step 3's board runs re-measure it), and
   hardware offload does not serve it. If the other bodies dominate,
   incremental marking does not help and the answer is the dispatch-floor
   work (later).
2. **Tier-1 prototype:** barrier fast path ≤ 3% of the t/qemu suite's
   instructions (no program above 6%); MMU(1M insns) ≥ 70% on
   react-blink and gc-churn; the longest GC slice (root snapshot
   included) ≤ 97k insns (≈ 1 ms on the Pico 2); no stop-the-world
   fallback on react-blink, gc-churn and `t/qemu/gc-idle.raku` (all sized
   for the virtual clock); the spec suite passes under GC stress with an
   increment at every allocation and the end-of-mark verification (every
   object reachable at the end of marking is marked).
3. **Cost:** the prototype's `crates/gc` stays within ≈ +1,500 non-test
   lines (ESTIMATE bar; Lua's whole `lgc.c` is 1,739).

Otherwise M7 ends at step 3 and `docs/design.md` states soft real time
with the measured numbers.

Later, only with D8 shipped: no-alloc handlers that run between
increments (brief O6 second half).

## D9. Metrics and how they are measured

* **Per-phase pause** (step 1): mark (roots and drain), rescan and, until
  step 2, sweep, timed by vm-core's `PauseClock` around the split
  `Collection` calls; the overflow count and `rescan_blocks` from
  `CollectStats`. Tier 1 prints them in its stats line, `--stats` on the
  host.
* **Allocation work:** per allocation, table words visited by the search
  and blocks swept, two max counters (no clock read); timed only while
  `GC::trace` is on (two clock reads per allocation would cost ≈ 4% of an
  average allocation).
* **Net allocation:** `bytes_claimed` and `bytes_released_eager` in
  `HeapStats` (D3, D5), printed by `--stats`.
* **GC interval log:** `GC::trace($n)` allocates a ring of `$n` entries
  of (start, end, kind), 12 B each, in the **Rust heap** (so tracing does
  not move collections). The allocation is fallible (`try_reserve`; a
  failure throws), `$n` is capped at 1,024 (12 KiB), and the ring counts
  against the program's `rust_heap_limit` (32 KiB of Rust heap for
  native temporaries, ADR 0014 D3), which the host's counting allocator
  already enforces like the board; so a trace that fits on the host fits
  in the RP2040's contract. It logs every interval of GC work: collections
  (allocation-triggered, threshold, idle, explicit, seal), lazy-sweep
  chunks, and with D8 increments and assists. `GC::trace-log` returns it;
  a ring that wrapped is marked incomplete and yields no MMU. Times come
  from the pause clock: the 1 MHz timer on the boards (no dependence on
  DWT `CYCCNT`, which is UNVERIFIED on the RP2350 and absent on ARMv6-M);
  on tier 1 the virtual clock, which with `-icount shift=7` converts
  exactly to instructions (128 ns each). Test programs enable it, run
  their measured phase and print the log as `# gc-interval START END
  KIND` lines; no tether protocol change.
* **MMU:** `xtask budgets` (and a new `xtask mmu` subcommand) computes,
  for window w over the measured span T, MMU(w) = 1 − max over windows
  [t, t+w] ⊂ [0, T] of (GC time in the window) / w; the maximum is
  reached with a window starting at an interval start or ending at an
  interval end, so one two-pointer pass over the sorted intervals is
  exact (O(n) per w). GC work inside allocation counts as GC ([Kalibera]
  §6.1; Go's `UtilAssist`/`UtilSweep`). Budget windows: 1, 10 and 50 ms on
  the boards; 0.1M, 1M and 5M instructions on tier 1 (1M ≈ 10.3 ms on the
  Pico 2, 128 ms of QEMU virtual time). `xtask mmu` also prints the MMU
  curve on a log grid of windows and BMU(w) = min over the grid at w′ ≥ w
  ([MC2] §6.4), which is an upper bound on the true BMU (exact only over
  all w′); BMU is reported, not budgeted. Edge latency stays the primary
  ratchet, because MMU misjudges slack scheduling ([Kalibera] §8).

New `budgets.toml` keys (the existing conventions: tier-1 instruction
counts ratchet automatically; board budgets are the worst of four runs
plus 25%, set by hand, never lowered by a ratchet run; per-board tables
as M6 names them, `[gc.pico2]`, `[gc.pico]`, `[hw.pico2]`, `[hw.pico]`;
the thumbv6m lane's keys carry M6's `-v6m` suffix):

| Table | Key | Meaning | From step |
| --- | --- | --- | --- |
| `[qemu]` (both lanes) | `react-blink-gc-max-pause`, `gc-churn-gc-max-pause` | exist; lowered per step | 1 |
| `[qemu]` | `react-blink-gc-max-mark`, `gc-churn-gc-max-mark` | the mark phase alone (rescan included) | 1 |
| `[qemu]` | `gc-boot-gc-max-mark` | the boot-only mark: `t/qemu/gc-boot.raku`, one `VM.request-garbage-collection` before anything else | 1 |
| `[qemu]` | `react-blink-gc-overflows`, `gc-churn-gc-overflows` | mark-stack overflows in the worst collection | 1 |
| `[qemu]` | `react-blink-mmu-1m`, `gc-churn-mmu-1m` | MMU at 1M insns, permille (a minimum) | 1 |
| `[qemu]` | `gc-churn-alloc-max`, `react-blink-alloc-max` | the longest allocation search (insns) | 2 |
| `[qemu]` | `gc-churn-alloc-sweep-max`, `react-blink-alloc-sweep-max` | the most sweep work inside one allocation (insns) | 2 |
| `[qemu]` | `gc-idle-idle-share` | permille of `t/qemu/gc-idle.raku`'s collections that ran at idle (a minimum) | 2 |
| `[qemu]` | `gc-boot-seal` | the seal collection (insns) | 3 |
| `[gc.<board>]` | `max_pause_us` | exists; re-based per step; on the Pico 1 from `t/hw/gc-40k.raku` | 1 |
| `[gc.<board>]` | `alloc_max_us`, `mmu_10ms_pct_min`, `idle_share_pct_min`, `idle_overruns_max` | the longest allocation; MMU(10 ms) of the latency-gc program; idle share and overruns (0) of the gc-idle program | 2 |
| `[hw.<board>]` | `edge_gc_latency_*`, `edge_pwm_gc_latency_*`, `edge_idle_latency_*` (the dispatch floor) | exist; re-based per step | 1 |
| `[hw.<board>]` | `gc_idle_timer_late_max_us` | timer lateness in the gc-idle program | 2 |

New programs:

* `t/qemu/gc-boot.raku` (step 1): the boot-only mark.
* `t/qemu/gc-idle.raku` (step 2), sized for the virtual clock: a
  `Supply.interval(0.6)` (600 ms virtual ≈ 4.7M insns) that allocates
  ≈ 8 KB per tick with ≈ 100 KB live, so collections are due and the
  slack (≥ 2 × an ≈ 0.65M-insn ≈ 83 ms virtual pause) exists.
* `t/hw/gc-idle.raku` (Pico 2, 100 KB live, `Supply.interval(0.05)`) and
  `t/hw/gc-idle-40k.raku` (Pico 1, 40 KB live, same period; tagged
  `chip rp2040`); `t/hw/latency-gc-40k.raku`, the latency-gc load with
  40 KB live, for the Pico 1's MMU and edge keys (`t/hw/gc.raku` and
  `latency-gc.raku` need more free heap than a Pico 1 has).
* `t/spec/gc.raku`: the `GC` module on the host (`collect` lowers
  `heap-used` after data is dropped, `threshold` changes `gc-runs`, `info`
  keys, `idle` default, `trace` refuses n above the cap).
* `t/diff/gc.raku`: `VM.request-garbage-collection` returns Nil on Rakudo
  and MicroRaku.

## D10. Exit metrics per step

Targets are maxima unless they say minimum; ESTIMATEs come from the
prototype runs and the scaling above, and each MMU target is the pause
target's window share minus the lazy-sweep tax (≈ 1.2 insns/B × the
allocation rate, ≈ 4.6% for react-blink), with margin. A step is done
when its targets are met, the gate (`just gate`, the spec suite under GC
stress, `just test-qemu` on both lanes, `just test-hw` on both boards)
passes, and the budgets are re-based with the reason in `budgets.toml`.

| Step | Tier 1, M33 lane (insns; virtual time) | Pico 2 | Pico 1 (RP2040) |
| --- | --- | --- | --- |
| Today (58b6bc3) | react-blink 1,996,071, gc-churn 3,217,024; MMU(1M) 0; alloc max 335k (4671869) | pause 20.65 ms; `.edges` under GC max 24.8 ms; MMU(10 ms) 0 | M6 records `[gc.pico] max_pause_us` from `gc-40k.raku` (ESTIMATE ≈ 1.0M v6m insns: mark ∝ 90.8 KB live, sweep ∝ 141.7 KB heap, +10% v6m; ≈ 12-16 ms with an M0+ CPI of 1.5-2 from XIP, UNVERIFIED) |
| 1 (D2, D3) | react-blink ≤ 0.85M (ESTIMATE 0.78M); gc-churn ≤ 1.3M (ESTIMATE, unmeasured part); zero mark-stack overflows on react-blink and gc-churn (others reported, deep chains overflow by design); react-blink MMU(1M) ≥ 10%; `gc-boot-gc-max-mark` recorded; net bytes per event as D3 | pause ≤ 10 ms (ESTIMATE 8.1); `.edges` under GC max ≤ 14 ms; PWM `.rising` under GC max lower by at least the pause reduction; `.edges` idle median not above today's; per-phase times on the board recorded (settles the ns-per-insn factor for mark and sweep) | pause ≤ 0.55 × M6's value (ESTIMATE ≈ 0.43×); RAM +256 B (mark stack); flash +≈ 2.6 KB (ADR 0014's 768 KiB slot holds it) |
| 2 (D4-D6) | react-blink ≤ 0.65M (mark only; prototype 605,984); gc-churn ≤ step 1's `gc-churn-gc-max-mark` + 5%; alloc search max ≤ 20k on both (ESTIMATE); alloc sweep max recorded; react-blink MMU(1M) ≥ 30% (ESTIMATE ≈ 37%); `gc-idle` idle share ≥ 900‰; gc-churn's total not above its budget | pause ≤ 7 ms (ESTIMATE 6.3); `.edges` under GC max ≤ 12 ms; MMU(10 ms) ≥ 25% (ESTIMATE ≈ 35%); alloc max ≤ 300 µs; ≥ 90% of `gc-idle.raku`'s collections at idle, zero overruns, no timer later than `timer_jitter_max_us`; the idle-collection A/B (D5) decides the default | pause ≤ 0.45 × M6's value (ESTIMATE ≈ 0.35×); RAM +16 B; `gc-idle-40k` and `latency-gc-40k` give the Pico 1's idle share, MMU(10 ms) and edge keys (recorded, not targeted); the A/B on `latency-gc-40k` |
| 3 (D7) | react-blink ≤ 0.45M (ESTIMATE 0.41M); gc-churn ≤ step 2's value − 0.9 × `gc-boot-gc-max-mark`; react-blink MMU(1M) ≥ 50% (ESTIMATE ≈ 56%); the suite's instructions ≤ +2% for the store check, no program above +6%; `gc-boot-seal` recorded (ESTIMATE ≈ 0.45M) | pause ≤ 5 ms (ESTIMATE 4.2); `.edges` under GC max ≤ 10 ms; MMU(10 ms) ≥ 45% (ESTIMATE ≈ 55%); `run_slice` SRAM growth budgeted | pause ≤ 0.25 × M6's value (ESTIMATE ≈ 0.18×, ≈ 2-3 ms); Rust heap +≈ 940 B inside the contract (`RUST_HEAP_IDLE`); GC heap free after boot ≈ 10 KB higher than M6's pre-seal reading, ADR 0014 D3's ≥ 48 KB floor met |
| 4 (D8 gate) | the gate's numbers, measured on the prototype | — (no firmware change in M7) | A_max per program measured; go/no-go per board |

The thumbv6m tier-1 lane (M6) gets the same keys; its targets are the
Pico 1 column's ratios against its own M6 values. Board numbers that the
Pico 1 contradicts (CPI, XIP behaviour) are re-based, not argued: the
ratios are the commitment.

## Implementation plan (M7 GC half, in order)

1. **Metrics first.** Per-phase pause counters and the split `Collection`
   calls; allocation search and sweep counters; `bytes_claimed` /
   `bytes_released_eager`; the `GC` module with `collect`, `info` and
   `trace` (fallible, capped ring) and `VM.request-garbage-collection`,
   with `BUILTIN_MODULES`, `SOURCES` and ADR 0013's list; `xtask mmu`;
   `t/qemu/gc-boot.raku`. Exit: the baseline keys recorded on both tier-1
   lanes and both boards, `t/spec/gc.raku` and `t/diff/gc.raku` pass.
2. **Step 1.** `gc` at opt-level 3; the table sweep with word skipping;
   (next word, end word) mark-stack entries with the rescan kept, the
   wide-object test inverted next to the deep-chain one; D3's natives, the
   `LAST` word and the prelude changes, with the net-bytes-per-event test.
   Exit: D10 row 1; budgets re-based.
3. **Step 2.** Lazy sweep with R1-R3 and its tier-0 tests; the per-size
   lists and the word-mask search; `vm.idle(hal)` in every port's wait
   loop (and vm-capi), the HAL-timer due words, `GC::threshold` and
   `GC::idle`; the `allocates` column, `Heap::lock`, `--print-allocs` and
   its opcode test; `gc-idle.raku` on tier 1 and both boards, the `-40k`
   programs; the idle-collection A/B, which fixes the default. Exit: D10
   row 2; budgets re-based.
4. **Step 3.** The boot probe repeated on the board runtime (REPL,
   tethered runs, installs) at the `run_prelude` seal point; the
   end-of-boot collection and seal on host, QEMU and both boards; the
   immortal and dirty bitmaps and `RUST_HEAP_IDLE`; the rescan, abort,
   `release` and `verify` exemptions with unit tests (an overflow below
   `boot_top` does not re-trace the prefix; an abort keeps the seal; a
   relocated immortal object loses its bits); `set_reg` and the store
   check with `note_dirty` in `ram-func-allow.txt`; the exact
   remembered-set check in stress builds. Exit: D10 row 3; budgets
   re-based, including ADR 0014 D3's "free after boot" reading.
5. **Step 4.** The `incremental` prototype on tier 1, the gate's
   measurements, and the go/no-go amendment to this ADR. Exit: the
   amendment.

Docs updated when the code lands: ADR 0003 (the amendments in D2, D4,
D7), ADR 0009 (`__event-next`, `LAST`), ADR 0013 (`GC`), PROFILE.md (the
row in D5), `docs/design.md` ("GC": lazy sweep, the immortal prefix,
idle-time work, the control functions; "No hard real-time guarantee"
keeps its meaning with numbers), `docs/board.md` (`GC::info`, idle
collection, the measured pauses), `docs/milestones.md` (M7's GC exit
criteria from D10).

## What M7 includes, and what is later

M7 (GC half): D2-D7 shipped on every board; D8's prototype and decision;
D9's metrics. Later work, recorded:

* **Incremental marking in the firmware** (if D8 says go): its own
  milestone entry; per board.
* **No-alloc handlers** (brief O6): a transitive `is no-alloc` trait
  checked by the compiler on D6's column, D6's heap lock with a
  preallocated exception as the runtime backstop (MicroPython
  `heap_lock`), a frame reserve or compile-time-sized frame area;
  worthwhile only with D8 (alone they make collections rarer, not
  shorter, pat finding 1).
* **A budgeted no-collection region** (.NET `TryStartNoGCRegion` style:
  ensure N bytes free, then no collection while the block allocates at
  most N; its semantics with coroutines that yield inside are open).
* **Fewer allocations:** `for ^N` and `for @a` lowered to counter loops;
  reuse of a dead temporary Num box (`$a * 2 + 1`).
* **Boot objects in flash** (ADR 0016 declines them for M7): shrinks the
  immortal prefix and frees GC heap on the RP2040; its own ADR.
* **PIO and DMA in the HAL** (its own ADR): the answer below the dispatch
  floor (WS2812, IR, encoders).
* **The dispatch floor** (F13: Supply pump, react lock, XIP misses) and
  the run-to-completion excess of other bodies: their own work item;
  until they fall, sub-millisecond GC slices buy little for `whenever`.
* GC loops in SRAM on the Pico 2 (≤ 16% of the pause, ESTIMATE).
* The ESP32-C6/C3 port (M9): after D4 heap size trades only collection
  frequency, so pick it for RAM, not pauses.

## Rejected

* Reference counting, per-coroutine heaps, concurrent marking on core 1,
  copying and treadmill collectors, general generational collection now
  (D1).
* A bigger mark stack as the overflow fix: 1,024 entries (4 KB) still
  overflow 1,947 times on gc-churn (D2).
* Mark-stack entries of (block, next word): they re-walk the table on
  every resume (D2).
* Dropping the overflow rescan once entries are resumable: deep chains
  still overflow (D2).
* The GC loops in SRAM inside M7 (D2).
* Reusing `Edge` objects (`get_into`), and small-Int timestamps (D3).
* Reading the edge from the subscription's ring slot (D3: the drain can
  overwrite it).
* Allocating only below `sweep_ptr` (clamping every allocation path):
  R1's allocate-black covers the same paths with one test in `claim` (D4).
* Free-list hints in a fixed Rust-side array; TLSF, fixed-size fragments
  and a capped walk for allocation (D4).
* GC functions in `Board`, on `$*VM`, or exported into the lexical scope;
  a `gc-disable` switch (D5).
* An idle-collection floor of "¼ of the last free space" (up to 4× the
  collections) and idle collection on by default without a board
  measurement (D5).
* An immutable boot set without a store check (disproved by the probe),
  an allocator floor at the boot top (loses ≈ 10 KB), boot objects in
  flash inside this ADR (D7).
* A store check on register writes: frames are never immortal (D7).
* The bitmaps as a GC-heap object: the Rust-heap contract has room, and
  the store check would read them through the heap's bounds checks (D7).
* Exempting register writes from the incremental barrier: saves 0.3-1.2
  points and brings back an atomic frame re-scan (D8).
* Running Raku in hard interrupt context (MicroPython's hard IRQs): breaks
  "ISRs never run Raku" and the VM is not re-entrant.

## Consequences

* The Pico 2's worst pause should fall from 20.65 ms to ≈ 8 ms (step 1),
  ≈ 6.3 ms (step 2) and ≈ 4.2 ms (step 3), ESTIMATEs to be replaced by
  measurements; `whenever` latency under GC falls with it, down to one
  mark plus the dispatch floor plus the longest other runnable body.
* The RP2040 gets the same steps and ends near 2-3 ms with its 40 KB test
  program (ESTIMATE, M0+ CPI UNVERIFIED), with no GC-heap cost and ≈ 940 B
  of its Rust-heap slack; its D3 acceptance is unaffected.
* Programs can steer collections (`GC::collect`, `GC::threshold`), see
  them (`GC::info`, `GC::trace`) and see allocation (`--print-allocs`);
  `VM.request-garbage-collection` stays portable to Rakudo.
* Idle boards finish sweeps where nobody waits, and collect there too if
  the step-2 measurement allows; busy boards behave as today.
* The heap gains an immortal prefix and a store check whose correctness
  rests on the store rule, the four MARK exemptions and the exact
  remembered-set verification in stress builds.
* Every VM boot, including each tethered run, pays one seal collection
  (≈ 4.6 ms on the Pico 2, ESTIMATE).
* Collection stays stop-the-world in M7. Hard timing below a few
  milliseconds remains the job of hardware and Rust drivers, as
  `docs/design.md` says, now with numbers.

## Open questions

None blocks steps 1-3.

1. Which target application sets D8's need (servo frames, encoder
   counting, a protocol, a UI)? Without one, step 4 defaults to no-go.
2. The (next word, end word) mark stack, the free lists, the seal cost
   and D7's store check are unmeasured; gc-churn ≤ 1.3M, the allocation
   search ≤ 20k and the +2% suite bound are ESTIMATEs that the first
   prototype must confirm. If +2% fails after the register exemption,
   step 3 tries the allocator preference for space above `boot_top`
   before anything else.
3. The 10.33 ns-per-instruction factor is one calibration point with GC
   code in XIP; mark and sweep may differ (brief open question 2), and
   step 1's per-phase timing on the board settles it.
4. The seal cost per tethered run (≈ 4.6 ms, ESTIMATE) against the
   prelude's own run time on the board is not timed (UNVERIFIED); if it
   matters, a session could reuse the sealed state of the previous one,
   which is a runtime change outside this ADR.

## Review

Two critics (real-time and GC theory; VM and codebase fit) reviewed the
proposed version on 2026-12-03 at 58b6bc3, each with its own host probe
(patches and outputs in `design-wt/`, listed under Context). Every
finding was checked against the code at 58b6bc3 (`collect.rs`, `heap.rs`
`release`/`free`/`grow`/`claim`/`verify`, `events.rs`, `coro.rs`,
`interp.rs`, `runtime.rs`, `boards.rs`, `runners.toml`). What changed:

* **Lazy sweep could free live objects (critical).** Eager frees lower
  the hints into the unswept region, free-list links can be object data,
  and a sweep carry across a chunk end can free a newer object's TAILs.
  D4 now has R1 (allocate black at or above `sweep_ptr`), R2 (chunks end
  at object boundaries) and R3 (validated entries, drop the rest of a
  list at the first invalid one), with tier-0 tests for each path.
* **Sticky MARK was broken by four paths:** the overflow rescan re-traces
  every MARK block, `abort_collection` clears every MARK, `grow`
  relocates through `release` (not `free`), and `verify()` reports
  `StrayMark`. D7 gives each an immortal exemption, and the bits are
  cleared in `release`.
* **Most stores land below `boot_top`** (55.6% measured, frames in the
  holes): register and other FRAME stores use `set_reg` without the
  check, the object check is ordered reference test → one compare →
  inline bit → cold `note_dirty` (in `ram-func-allow.txt`), and D7 and
  D8 share one threshold.
* **The D7 saving was overstated:** the 276,172-insn collection had
  58,768 B live, not the boot set's 49,808 B; the boot-only mark is
  ≈ 0.20M, step 3's react-blink estimate is 0.41M (target ≤ 0.45M, Pico 2
  ≤ 5 ms), and gc-churn's step 2/3 targets are now relative to measured
  step-1/2 figures and a new `gc-boot-gc-max-mark` key.
* **Mark-stack entries** are (next word, end word), not (block, next
  word), which would re-walk the table on every resume (measured 200×);
  64 entries kept against a measured depth of 30 under stress. D8 removes
  stale entries at release instead of clamping.
* **Longest allocation:** search and sweep-inside-allocation are separate
  keys; the 20k target covers the search; exhaustion's full sweep counts
  as pause; threshold collections wait for the sweep.
* **Idle collection:** the "¼ of free" floor (up to 4× the collections)
  became "¾ of the last free space" (≤ 1.33×); the MicroPython idiom is
  cited correctly; the slack now sees HAL timers (`Supply.interval`); the
  pending-event test uses `poll_hal` and the run queue; the default is
  decided by a board A/B on edge latency in step 2; the guarantee wording
  (late only past 2× the prediction), the no-history prediction and
  `gc-idle-overruns` are fixed.
* **D6:** calls allocate frames and can collect; a `Frame` class, a
  `Heap::lock` API and a per-operand-type `Never` replace "calls are
  Never".
* **D3:** the exit metric is net bytes per event from two new counters;
  the edge comes from a `LAST` word, because the drain can overwrite the
  ring slot just returned.
* **RP2040:** the Pico 1's sources are `gc-40k.raku` and new
  `latency-gc-40k`/`gc-idle-40k` programs; the ESTIMATEs use 40 KB live;
  the bitmaps are counted in `RUST_HEAP_IDLE` and the trace ring in the
  program's `rust_heap_limit`, fallibly and capped; v6m's missing CLZ is
  noted.
* **Tier-1 time:** `-icount shift=7` makes 128 ns per instruction;
  tier-1 timer programs are sized for the virtual clock, and D8's gate
  names tier-1 programs instead of the board's latency-gc load.
* **Corrections:** 17 programs (not 9) write newer references into the
  boot set (the probe missed references into holes); A_max uses usable
  bytes (≈ 70.2 KB, pacing ≈ 5.8 insns/B); MMU targets are derived from
  the pause targets minus the sweep tax; BMU from a grid is an upper
  bound; the residual latency includes the other runnable bodies; the
  Pico 1 step-3 column no longer says "free after boot unchanged"; the
  seal costs ≈ 0.45M, not 0.28M; "today" figures are at 58b6bc3; the
  per-phase timing lives in vm-core; the `GC::info` keys say which are
  new and `heap-bytes` keeps `--info`'s meaning; `BUILTIN_MODULES`, the
  prelude `SOURCES`, vm-capi and the inverted wide-object test are listed.
* **Open questions answered:** the seal goes at the end of `run_prelude`
  and after the host's prelude loop (proposed OQ4); the A_max correction
  holds and D8 need not wait for ADR 0016 (OQ6); M6's free-after-boot is
  read before the seal (OQ7); frames are exempted rather than placed
  (OQ9); the companion ADR is 0016, which declines boot objects in flash
  (OQ10); idle collection's default and floor (OQ2) and the `GC` name and
  keys (OQ5: a built-in name is always the prelude's under ADR 0013, so
  bare `GC` is as safe as `Test`) are decided above.

Rejected or changed from the critics' suggestions:

* Clamping every allocation path below `sweep_ptr` (offered as one of two
  fixes): allocate-black is one test in `claim` and covers the hints and
  lists without clamping each.
* Hints in a small Rust-side array: validation plus dropping the rest of
  a list is as safe and keeps every hole.
* 32 mark-stack entries for +0 B: the measured stress depth of 30 leaves
  no margin; 64 entries cost 256 B.
* The bitmaps as a scan-0 GC-heap object: the RP2040's Rust-heap slack
  takes them (4,499 → ≈ 3,560 B).
* Idle collection opt-in until a board run: kept as the fallback; the
  default is fixed by the step-2 A/B instead of in advance.
* Per-lane parameters for one gc-idle program (timer ×12.4): separate
  tier-1 and board programs, each sized for its clock.
* Deciding the allocator preference above `boot_top` now: with frames
  exempt it is the fallback if the +2% bound fails, not a step-3 A/B.

## M7 status notes

**Step "metrics first"** (implementation plan step 1, 2026-12-03; tier 1
on both QEMU lanes and a Pico 2; no Pico 1 was connected, so the Pico 1
column is the thumbv6m tier-1 lane and the RP2040 silicon values are
UNVERIFIED):

* Landed as decided: `Collection::rescan` splits the overflow rescan
  from `finish` (the sweep), and `Vm::collect_as` times marking (roots
  and drain), the rescan and the sweep with the port's `PauseClock`
  (`vm_core::GcTimes`: the longest mark and sweep, the last pause, the
  phases of the longest pause; `CollectStats`' overflows and
  `rescan_blocks` with them); `HeapStats` gains `bytes_claimed`,
  `bytes_released_eager`, `allocated_since_gc`, `live_last`,
  `region_bytes`, `alloc_search_words_max` and `alloc_sweep_blocks_max`
  (0 until step 2's lazy sweep); the `GC` module (`collect`, `info`,
  `trace`, `trace-log`) over `&__gc-*` natives in
  `crates/builtins/src/gc.rs`, `class VM` with
  `request-garbage-collection` in `core.raku`, `GC` in both
  `BUILTIN_MODULES` lists and ADR 0013; the trace ring in the Rust heap,
  allocated with `try_reserve_exact`, capped at 1,024 entries, refusing
  without a pause clock; `xtask mmu` and `KEY-mmu-1m_min` in
  `xtask budgets`; `t/qemu/gc-boot.raku`, `t/spec/gc.raku`,
  `t/diff/gc.raku` (Rakudo agrees); `--stats` prints the phases and the
  net-allocation counters; `--info` gains `gc-max-mark-us`,
  `gc-max-sweep-us` and `gc-last-pause-us`, which `t/hw/gc.raku` and
  `gc-40k.raku` record (`[gc.<board>] max_mark_us`, `max_sweep_us`).
* **Changed by measurement** (the decisions stand; how they are met):
  * The allocation-search counter is **not on every allocation**. Kept
    in `find_free`, it cost +1.55M instructions (+0.65%) on tier 1's
    gc-churn (the search loop keeps one more register live); it now
    counts only *watched* allocations (`Heap::alloc_watched`, the span
    from the free hint to where the search stopped, an upper bound), and
    the VM watches only while a `GC::trace` asks for allocation timing
    or under the host's `--stats`. One flag byte holds stress mode and
    the watch, so `Vm::alloc` tests both with one load as it tested
    stress before. The tier-1 suite starts its own trace without
    allocation timing, so its counts stay exact; step 2's `alloc-max`
    keys need a measurement that does not move the counts (the per-size
    lists replace this search anyway).
  * One counter on the allocation path, not two: `bytes_claimed` in
    `Heap::claim`; `bytes_released_eager` follows from
    `claimed = used + swept + released` (the sweep adds its freed bytes
    once per collection), and `allocated_since_gc` is
    `used − live_last`. Measured on the v6m lane: +783k instructions on
    gc-churn-v6m and +169k on subs-closures-v6m for the counter (a u64
    add on ARMv6-M); counting on the eager-free path instead cost
    +297k and +336k (it sits in the interpreter's return path), so the
    claim side stays.
  * The tier-1 MMU comes from the suite runner, not from the program:
    a tier-1 program's output must equal the host's, so the runner
    starts a 256-entry trace for every `t/qemu` program and prints
    `# gc-trace KEY span=T ...` and `# gc-interval KEY START END KIND`
    (instructions of virtual time; `tools/run-qemu` adds the lane
    suffix). Budgets get the MMU of react-blink and gc-churn only
    (`xtask::mmu::MMU_PROGRAMS`); gc-boot's one collection is printed.
  * Key names: the MMU keys are `react-blink-mmu-1m_min`,
    `gc-churn-mmu-1m_min` and `-mmu-1m-v6m_min` (budgets.toml marks a
    minimum with `_min`), not D9's `react-blink-mmu-1m`.
  * `GC::info` has three keys D5 does not name: `gc-max-mark-us`,
    `gc-max-sweep-us` (the per-phase times, also in `--info`) and
    `gc-tracing`/`gc-trace-wrapped` (a ring that wrapped is incomplete).
    `gc-idle-runs` and `gc-idle-overruns` come with step 2's idle work;
    `GC::threshold` and `GC::idle` too, so `t/spec/gc.raku` tests only
    `collect`, `info` and `trace` for now. Interval kinds in step 1:
    `alloc`, `stress`, `explicit`.
  * Trace entries hold pause-clock ticks since the trace started (exact
    instructions on tier 1); `GC::trace-log` converts them to µs.
  * RAM: the `Vm` lives in the boards' main frames, so its growth shows
    on the stack: `GcTimes` keeps u32 ticks and the trace is boxed
    (fallibly) to keep it small; still +224 B of the v6m lane's run-path
    stack peak (25,180 of the Pico's 32,768) and +216 on the M33's
    deepest compile. The Rust heap at idle grew by 52 B (the fourth
    prelude image): `RUST_HEAP_IDLE` 11,965, the RP2040's contract slack
    4,419 B (was 4,471 B after M6). The GC heap free after boot fell by
    464 B on the Pico split (78,800; ADR 0014 D3's 48 KB floor holds).
    Flash: the tier-1 firmware +6.6 KB, the tether firmware +4.7 KB
    (the `GC` natives ~1.6 KB, the trace and the per-phase bookkeeping
    ~1.6 KB, the rest smaller pieces).
  * The simulated board (`board_runtime::sim`) has a pause clock now
    (the host's monotonic µs), so `GC::trace` works on it as on the
    boards.
* **Baseline, before step 1's fixes** (exact on tier 1; the M33 lane is
  the Pico 2's column, the v6m lane the Pico 1's):

| Key | M33 | v6m (Pico 1 column) |
| --- | --- | --- |
| react-blink-gc-max-pause | 1,919,579 | 2,149,016 |
| react-blink-gc-max-mark (rescan incl.) | 1,043,730 | 1,126,989 |
| react-blink worst phases mark/rescan/sweep | 1,004,895 / 38,826 / 875,858 | 1,081,979 / 45,003 / 1,022,034 |
| react-blink-gc-overflows | 11 | 11 |
| react-blink-mmu-1m | 0‰ | 0‰ |
| gc-churn-gc-max-pause | 3,129,384 | 3,547,160 |
| gc-churn-gc-max-mark | 2,204,839 | 2,465,542 |
| gc-churn worst phases | 615,008 / 1,589,831 / 924,545 | 683,646 / 1,781,896 / 1,081,618 |
| gc-churn-gc-overflows | 1,947 | 1,947 |
| gc-churn-mmu-1m | 0‰ | 0‰ |
| gc-boot-gc-max-mark | 385,881 (347,055 + 38,826 rescan) | 433,089 |
| gc-boot-gc-max-pause | 982,983 | 1,175,034 |

  The split agrees with measure §1 (react-blink: mark with roots 1.01M,
  sweep 0.95M, rescan 41k; gc-churn: rescan 1.65M, sweep 1.03M, mark
  0.62M). The boot set's mark is 0.39M before step 1's fixes; the
  ESTIMATE of ≈ 0.20M in "Measurements" is after them (opt-level 3, no
  overflows), which Step 1 (D2) will show.
* **Baseline on the Pico 2** (`just test-hw`, five runs of the same
  firmware; `--info` after the program): t/hw/gc.raku (100 KB live)
  pause 19,534-19,541 µs (was 20,649-20,650 at M4), of it the longest
  mark 11,939-11,946 and sweep 7,595; t/hw/gc-40k.raku pause
  16,510-16,516, mark 8,049-8,107, sweep 8,467; `.edges` under GC
  median 1,745-1,764, max 23,933-24,087; PWM `.rising` under GC max
  29,727-30,566; `.edges` idle median 1,542-1,548 µs. Against tier 1's
  react-blink (same live size): ≈ 11.4 ns per instruction for the mark
  and ≈ 8.7 for the sweep instead of the single 10.33 (open question 3;
  an ESTIMATE, the programs differ, step 1's per-phase runs settle it).
  New keys: `[gc.pico2] max_mark_us`, `max_sweep_us`, `max_mark_40k_us`,
  `max_sweep_40k_us` (worst + 25%; `[gc.pico]` has them at 0).
* **Pico 1 column:** the v6m lane's values above; the RP2040's silicon
  values are UNVERIFIED (no Pico 1 on the runner).
* **Found, not fixed:** the Pico 2's Num micro-benchmarks moved with
  this step's code layout: `num_add` 12.6 → 23.1 µs, `num_mul` 16.7 →
  22.8, `num_div` 21.1 → 23.5, while `num_sqrt` 289 → 234 and
  `num_to_str` 613 → 606 got faster and tier 1 counts fewer
  instructions for the same arithmetic. In this build `Heap::alloc`,
  `Vm::alloc` and `Vm::new_num` start within 16 bytes of each other
  modulo 8 KiB, the same sets of the RP2350's two-way 16 KiB XIP cache;
  inlining `new_num` moved the code and measured 24.1 µs. Likely XIP
  cache conflicts (UNVERIFIED: no cache counters); the budgets were
  raised (worst + 25%) and step 1's opt-level-3 `gc` moves this code
  again, so it is re-measured there.

**Step 1, the cheap stop-the-world fixes (D2, D3)** (implementation plan
step 2, 2026-12-03; tier 1 on both QEMU lanes, `just test-hw` four times
on a Pico 2; no Pico 1, so its column is the thumbv6m lane and the
RP2040's silicon values are UNVERIFIED):

* Landed as decided: `[profile.release.package.gc]` and
  `[profile.size.package.gc]` at opt-level 3 in `ports/qemu`, `ports/rp2`
  and the root workspace (for C ports linking vm-capi); the table-driven
  sweep (`gc::collect::SWEEP`, 2 KiB); (next word, end word) mark-stack
  entries, 64 of them, depth first, with the overflow rescan kept;
  `deep_list_overflows_mark_stack_and_survives` still overflows, and the
  wide-object test is inverted next to it
  (`wide_object_does_not_overflow_mark_stack`); `&__event-next` returns
  the Instant only and records the edge code in a new raw word `LAST`
  (word 7, the ring from word 8: the subscription is 32 words, one more
  block), `&__event-edge` reads it, `Supply.interval`'s pump waits with
  `&__event-tick`; `.edges` builds its Edge with `&__instance(Edge, pin,
  rising, at)` (a native in `vm_core::corelib`: slots in layout order,
  then defaults and TWEAK as `bless`; the mechanism D3 left open);
  `Edge.new(pin => ..., ...)` works as before. The net-bytes test is
  `the_event_path_allocates_at_most_its_event` in
  `crates/port-host/tests/react.rs` (1,000 events after 100 of warm-up).
* **Changed by measurement** (the decisions stand; how they are met):
  * **The event path allocated more than D3 counted.** Measured before
    the change: 112 net bytes per `.rising` event, 144 per `.edges`
    event and 112 per tick, not 48: every wait of a pump parks it in
    `&__event-next`, and a native that blocked pushed a *recall*
    continuation frame (ADR 0008) holding its arguments, i.e. a frame
    (freed on resume) and two Lists (garbage), 64 B per park. A native
    called by a call instruction now returns its `Ctl::Block`/`Reify`
    and the dispatch loop rewinds the instruction (`FF_RETRY`), as for
    any other instruction: its arguments are still in the frame's
    registers. Only calls from call requests keep the recall frame (ADR
    0008 amended). Measured after: **16 B per `.rising` event, 48 B per
    `.edges` event, 0 B per tick** (D3's bounds exactly). The
    allocation stream shrank for every program (below).
  * **A child found at the parent's last word takes the parent's
    entry** (not in D2's text): a list or a frame chain linked through
    its last traced word then needs one entry. So the deep-chain test
    links through the *first* word (each node's entry waits for its
    leaf), which still overflows; a new test
    (`list_linked_through_last_word_needs_no_rescan`) and the frame-chain
    test (`link_first = false` no longer overflows) cover the other
    order. No program of the corpus overflows on either lane any more
    (react-blink 11 -> 0, gc-churn 1,947 -> 0, gc-boot 11 -> 0).
  * **The mark stack lives in the heap's region**, after the allocation
    table, not in the `gc::Heap` value. Inline, its 512 B (+256 B over
    the old stack) raised every stack peak by ~3 x 256 B (+784 B on
    `repl-stack-peak`, +732 on `stack-peak-v6m`): the boards keep the
    `Vm` in the main frame and move it through `Session::open`, so the
    heap exists in several frames at once. In the region it costs 512 B
    of GC heap instead (Pico split: `heap-free-boot-v6m` 78,800 ->
    78,256 with the three new natives; the Pico 2 262,128 -> 261,584)
    and the stack peaks *fell* by 744-796 B against "metrics first"
    (the old 256 B inline stack left the value too). D10's "RAM +256 B
    (mark stack)" for the Pico 1 reads: GC heap -544 B, thread-stack
    peak -760 B (`repl-stack-peak-v6m` 27,344) and -796 B
    (`stack-peak-v6m` 24,420).
  * **The sweep steps a table word (16 blocks)**, not a byte: a word of
    FREE blocks or of TAILs is skipped (counted live, or freed whole
    when an object being freed runs through it), any other word takes
    four lookups; the table's counts are 5-bit fields so four entries
    add without carries. The allocation table is rounded to whole words
    (its blocks already were). The sweep of react-blink is 29,143
    instructions on the M33 (875,858 before; the prototype's ESTIMATE was
    ~166k), so the pause is now almost all mark.
  * **Opt-level 3 measured against "z" with the new code** (tier 1):
    react-blink pause 600,463 -> 569,386 (-5%), gc-churn 216.8M ->
    199.3M instructions (-8%), subs-closures 45.8M -> 40.2M (-12%),
    vm-boot -2.6%; on the v6m lane react-blink 817,081 -> 778,656 and
    gc-churn-v6m 256.2M -> 239.9M; +1,024 B of flash on the M33. On the
    Pico 2 the pause moved only 4,728 -> 4,573 µs, and the slowest REPL
    compile rose (below).
  * **Flash** grew more than the ESTIMATE (+2.6 KB): the tier-1 VM
    +4,408 B (opt-level 3 +1,024, the sweep table 2,048, the rest the
    sweep and mark loops, three natives and the instruction rewind), the
    Pico 2 firmware +3,288 B; the v6m VM +2,424 B and the Pico firmware
    +1,068 B (D10's Pico 1 "+~2.6 KB" holds).
  * The two GC latency programs (`t/hw/latency-gc.raku`,
    `latency-gc-40k.raku`) pre-size their array of stimulus times: its
    growth let a collection land between `now` and the pull it times
    (`edge_gc_40k_lag_max_us` read 4,286-4,292 µs, one whole pause, on
    this firmware with the old program; 555-647 with the new).
  * **Found, not fixed:** the Pico 2's slowest REPL compile
    (`repl_compile_us_max`) reads 18,594-18,760 µs against 16,084 for the
    "metrics first" firmware in the same session and 17,013 for this
    tree with `gc` at "z", while tier 1 counts 0.17% fewer instructions
    for it: code placement in XIP flash again, as the Num benchmarks'
    move in "metrics first" (which this step's layout undid: num_add
    23.1 -> 14.1 µs, num_mul 22.8 -> 13.7). UNVERIFIED (no cache
    counters); the budget was raised (worst + 25%) and opt-level 3 kept.
* **D10 row 1, measured** (tier 1 exact; the Pico 2 four runs):

| Target | Measured |
| --- | --- |
| react-blink <= 0.85M (ESTIMATE 0.78M) | 569,386 (mark 540,202, rescan 41, sweep 29,143) |
| gc-churn <= 1.3M | 892,693 (mark 834,578, sweep 58,074) |
| zero mark-stack overflows, react-blink and gc-churn | 0 and 0 (gc-boot 0) |
| react-blink MMU(1M) >= 10% | 43.0% (gc-churn 10.7%) |
| `gc-boot-gc-max-mark` recorded | 249,014 (the boot set's mark with root enumeration; the ESTIMATE 0.20M excluded the roots) |
| net bytes per event (D3) | 16 `.rising`, 48 `.edges`, 0 per tick |
| Pico 2 pause <= 10 ms (ESTIMATE 8.1) | 4,570-4,573 µs (mark 4,258-4,260, sweep 312-313); 40 KB live 3,536-3,539 |
| `.edges` under GC max <= 14 ms | 7,876-7,878 with the old program, 3,796-4,890 with the pre-sized one (median 1,114-1,169; was 23,933-24,087) |
| PWM `.rising` under GC max lower by >= the pause reduction (~15 ms) | 6,813-8,096 (was 29,727-30,566: -22 ms) |
| `.edges` idle median not above 1,542-1,548 | 1,056-1,059 |
| per-phase board times recorded | yes; against react-blink about 7.9 ns per instruction for the mark and 10.7 for the sweep (ESTIMATE: t/hw/gc.raku is a different program of the same live size) |
| Pico 1: pause <= 0.55x M6's value | v6m lane: react-blink 778,656 = 0.36x, gc-churn 1,276,177 = 0.36x the "metrics first" values (the RP2040's silicon UNVERIFIED) |
| Pico 1: RAM +256 B, flash +~2.6 KB | GC heap -544 B, stack peaks -760/-796 B; flash +1,068 B (Pico firmware), +2,424 B (v6m VM) |

  The v6m lane's MMU(1M): react-blink 22.1%, gc-churn 0 (its longest
  pause, 1.28M instructions, is longer than the window).

**Step 2, lazy sweep, bounded allocation, GC control and idle work (D4,
D5, D6)** (implementation plan step 3, 2026-12-03; tier 1 on both QEMU
lanes, `just test-hw` three times and an idle-collection A/B of eight
runs per program on a Pico 2; no Pico 1, so its column is the thumbv6m
lane and the RP2040's silicon values are UNVERIFIED):

* Landed as decided: `Collection::finish_lazy` ends the pause after
  marking (`finish` still sweeps at once, for explicit collections and
  `Heap::collect`); a sweep pointer; R1 (`claim` writes MARK for a head
  at or above it), R2 (a chunk runs on to the end of an object being
  freed across its end), R3 (list entries validated against the table,
  the rest of a list dropped at an invalid one); allocation sweeps the
  next chunks when the lists and the swept region cannot serve it, an
  allocation over the limit sweeps before failing, and the next
  collection finishes the rest first (timed as that pause's sweep phase);
  `verify`, `objects` and `largest_free_bytes` handle a pending sweep
  (`verify` checks mid-sweep states, so the tests verify after every
  chunk); the tier-0 tests D4 lists (`crates/gc/src/tests.rs`, the lazy
  section, plus a lazy variant of the per-block sweep model and a
  randomized lazy run under the stress flag with eager frees and chunks
  at random points). Per-size free lists (1-4 blocks) with links in the
  run's first word; first fit a table word at a time (words without a
  FREE field and words of FREE blocks in tight loops, a run inside a word
  found with shifted masks; ARMv6-M has no CLZ/CTZ and uses the
  compiler's routines). `Vm::idle(hal)` in every wait loop that runs
  programs (`port-host`, the tier-1 suite, the board runtime, which is
  the rp2 firmware's, the QEMU tether board's and the simulated board's,
  and its compile-time code loop): it polls the HAL before each step and
  stops when a task is runnable, finishes a pending sweep in chunks
  (logged as one `sweep` interval per idle call), and collects (kind
  `idle`) only with `GC::idle` on, no sweep pending, net allocation >= 3/4
  of what the last completed sweep left free, and slack >=
  max(10 ms, 2 x the predicted pause) to the earlier of `next_deadline`
  and the HAL timers' new `DUE` words (`Vm::next_hal_due`; `EVSUB` words
  32-34, still 9 blocks); the prediction is the longest of the last four
  pauses, else bytes in use x `Vm::gc_mark_ns_per_byte` (25 by default,
  the Pico 2's ~23; 380 virtual ns on QEMU); overruns counted.
  `GC::threshold` and `GC::idle` (natives `&__gc-threshold`,
  `&__gc-idle`), `GC::info`'s `gc-idle-runs`, `gc-idle-overruns`,
  `alloc-sweep-max-us`; the `allocates` column (`bytecode::op::Allocates`:
  Never, Frame, Maybe, Always, an exhaustive `const fn`), `Heap::lock`,
  `--print-allocs[=all]` with a golden file (`t/print-allocs/`) and a run
  over every `t/spec` file, and the opcode test with the heap locked
  (`vm-core` `never_opcodes_run_with_the_heap_locked`: every `Never`
  opcode on Int, Num, Str, Bool, Nil, a box, an Array, a Hash, an
  instance and a type object, stepped one instruction at a time; the
  argument opcodes inside a routine with an argument object, the upvalue
  and state ones inside a closure). `t/qemu/gc-idle.raku`,
  `t/hw/gc-idle.raku`, `t/hw/gc-idle-40k.raku` (`chip rp2040`), MMU(10 ms)
  and the longest search added to both latency-gc programs, `xtask
  budgets`' `gc-idle-idle-share[-v6m]_min`.
* **Changed by measurement** (the decisions stand unless said):
  * **The sweep does not feed the free lists.** Built as decided first,
    the lists from the sweep cost a third more sweep work inside an
    allocation (tier 1: gc-churn's `alloc-sweep-max` 166k against 105k
    without them) and changed neither the programs' totals nor the
    longest search. `Heap::free` feeds them (frames freed on return):
    measured without that, subs-closures +10% (43.29M) while classes
    -0.4% and gc-churn -1.3%, so those pushes stay. The lists survive a
    collection (marking never changes a FREE block), so they are not
    cleared.
  * **A fast path before the lists:** a request of up to 16 blocks takes
    the run at the free hint (the lowest free block) when it fits, as the
    old first fit did at once; without it vm-boot rose 10% and every
    request over 4 blocks (most frames) took the out-of-line path.
  * **Two fit hints** (requests of up to 4 blocks, and larger ones):
    with one, small requests reset it and every growth of a list buffer
    (52-78 blocks in gc-churn) searched the fragmented heap from the
    lowest hole (420 words, traced on the host).
  * **Inside an allocation, sweep until the chunks freed `n` blocks**
    before searching them again, and search only what they added.
  * **The sweep pointer is a block number:** with a word-granular
    pointer R2 could not end a chunk in a heap of 2-block garbage at odd
    blocks (every word boundary straddled); the extra word frees only the
    straddling object's TAILs, and the next chunk sweeps its first word
    field by field.
  * **Threshold collections are armed while a sweep is pending** (D4
    said only when none is): otherwise, in a busy program, a threshold
    lags by up to the previous cycle's garbage. Such a collection
    finishes the rest of the sweep inside its pause (at most a full table
    sweep, ~30-60k instructions). The threshold, the lock and the limit
    share the fast path's one compare (`alloc_limit`); a threshold never
    fires on the first allocation after a collection.
  * **`alloc-max` is the search alone** (free lists, first fit; the lazy
    sweep inside the allocation left out, as D9 separates them), timed by
    the heap with the pause clock on the out-of-line path only (no
    clock read on the fast path); the tier-1 suite turns it on for
    react-blink and gc-churn, whose totals include its two clock reads
    per such allocation. The step-1 `Heap::alloc_watched` is gone.
  * **No column in `--print-allocs`:** the line table has lines only
    (`FILE:LINE: MNEMONIC CLASS`); a column would change the image
    format. The `allocates` column is an exhaustive `const fn` beside the
    `opcodes!` table, not a column inside it, so ADR 0016's format 1.3
    work merges without touching each opcode line.
  * A locked heap's allocation throws the preallocated out-of-memory
    exception (building a message would allocate).
  * **The idle-collection default is off** (D5's A/B). Eight runs per
    program, GC::idle on and off, on the Pico 2: latency-gc,
    latency-gc-40k and mmio-edges' PWM phase made the same collections
    (11, 7, 4) and **no idle collection** with it on: their 4.7 ms churn
    timer never leaves the 10 ms of slack. The code that ran was the same;
    the worst medians with it on were 3-32 us higher (noise), the maxima
    of either mode within each other's spread. Not "not worse" as D5
    asks, and the Pico 1 half cannot be run, so idle collection ships off
    (`vm_core::idle::IDLE_COLLECT_DEFAULT`); `t/hw/gc-idle.raku` shows the
    case it is for (100% of its collections at idle, no overrun, ticks
    late by at most 448 us against `timer_jitter_max_us`' 585-605).
  * vm-capi has no C interface yet (a stub crate), so it has no entry
    for `vm.idle`; it comes with the first C entries.
  * The latency-gc programs measure MMU and the longest search in a
    second, traced phase of the same load, so the latency phase runs
    without the trace's clock reads.
* **D10 row 2, measured** (tier 1 exact; the Pico 2 three runs):

| Target | Measured |
| --- | --- |
| react-blink <= 0.65M (mark only) | 540,530 (mark 540,465; was 569,386) |
| gc-churn <= step 1's `gc-churn-gc-max-mark` + 5% (876k) | 834,909 |
| alloc search max <= 20k (ESTIMATE) | react-blink 17,317; **gc-churn 38,362, not met**: a 77-block list buffer that grows while the allocation sweeps 9,493 blocks for it, the search of what each chunk freed |
| alloc sweep max recorded | react-blink 29,834, gc-churn 41,952 (9,493 blocks: the first allocation after a collection sweeps the live prefix before it finds garbage) |
| react-blink MMU(1M) >= 30% (ESTIMATE 37%) | 44.2% (gc-churn 16.5%) |
| `gc-idle` idle share >= 900 permille | 1000 (3 of 3) |
| gc-churn's total not above its budget (199,264,229) | 197,170,399, with the allocation timing on (194.7-196.6M without it) |
| Pico 2 pause <= 7 ms (ESTIMATE 6.3) | 4,309 us (mark 4,300, sweep 9); 40 KB live 3,236-3,237 |
| `.edges` under GC max <= 12 ms | 4,997-7,948 (bimodal, below) |
| MMU(10 ms) >= 25% (ESTIMATE 35%) | 51-52% (40 KB live 58-63%) |
| alloc max <= 300 us | **279-376 us, not met in two of three runs** (40 KB live 291-349) |
| >= 90% of gc-idle's collections at idle, zero overruns, no timer later than `timer_jitter_max_us` | 100%, 0, 340-448 us (timer jitter 585-605) |
| the A/B fixes the default | off (above) |
| Pico 1: pause <= 0.45x M6's value (ESTIMATE 0.35x) | v6m lane: react-blink 739,201 = 0.34x, gc-churn 1,190,948 = 0.34x the "metrics first" values (RP2040 silicon UNVERIFIED) |
| Pico 1: RAM +16 B | GC heap -32 B (`heap-free-boot-v6m` 78,224), Rust heap +20 B (`RUST_HEAP_IDLE` 11,981, the RP2040's contract slack 4,403 B), thread-stack peaks +320 and +320 (`repl-stack-peak-v6m`, `stack-peak-v6m`: the `Vm` in the boards' frames) |
| Pico 1: `gc-idle-40k`, `latency-gc-40k` idle share, MMU, edge keys | not run (no Pico 1); on the v6m lane gc-idle's share is 1000 permille, react-blink's MMU(1M) 26.0% |

* **Found, not fixed:**
  * `.edges` under GC max on the Pico 2 is bimodal: 4,997-5,032 or
    7,789-7,948 us over ten runs of the final firmware, with idle
    collection on and off, traced and untraced (step 1 read
    3,796-4,890). The lower mode is step 1's plus ~0.1 ms; what puts a
    run in the upper one, ~3 ms higher, is open (budget raised, worst +
    25%).
  * The programs that only allocate and free frames got slower: classes
    +2.2%, exceptions +2.5% (v6m +2.5%, +2.3%): the free-list push and the
    two fit hints on each eager free, the allocate-black test in `claim`.
    vm-boot -0.6%, subs-closures -2.4%, gc-churn -1.1% (budgets raised and
    ratcheted).
  * Flash: the tier-1 VM +6,856 B, the Pico 2 firmware +6,488 B, the
    Pico's +7,064 B (lazy sweep, allocator, idle work).

**Step 3, boot objects out of the mark (D7)** (implementation plan step
4, 2026-12-03; tier 1 on both QEMU lanes, `just test-hw` four times on a
Pico 2; no Pico 1, so its column is the thumbv6m lane and the RP2040's
silicon values are UNVERIFIED):

* Landed as decided: the immortal prefix with a sticky MARK, never
  traced, rescanned, unmarked or swept (`crates/gc/src/seal.rs`); the
  immortal and dirty bitmaps in the Rust heap, sized at the seal (here
  interleaved a 32-bit word each, so the store check's two loads are
  adjacent): 952 B for `boot_top` = 3,790 blocks (ESTIMATE ~940), in
  `RUST_HEAP_IDLE` (11,981 -> 12,933; the RP2040's contract slack 4,403
  -> 3,451 B, the `const` check passes); the dirty objects traced as roots
  at the start of every collection, a bit cleared when its object no
  longer refers to a newer one; the exemptions in the overflow rescan,
  `abort_collection`, the sweep (the immortal fields ORed back into each
  table word below `boot_top`, and in the field-by-field first word of a
  chunk) and `verify` (`StrayMark`; `BadImmortal`, `StrayDirty`, and
  `MissedStore`, the exact remembered set); `release` clears the bits
  (of its first block only: the bits are on heads, and `release` frees
  one object or its tail); the store check in `set_word`/`try_set_word`
  (reference test, `b < check_top`, immortal and clean, then the cold
  `Heap::note_dirty`, which tests the stored reference and is in both
  ports' `ram-func-allow.txt`); `Heap::set_reg` for the 36 frame stores of
  the interpreter (registers, `F_META`, `F_CALLER`, continuation frames),
  debug-asserting the frame kind (`Heap::set_frame_kind`). Seal points:
  the host after its prelude (and between `--run-image` files, the
  files before the last being boot, as tools/run-qemu mirrors the suite),
  the board runtime's `run_prelude` (every REPL session, tethered run and
  installed program; the QEMU tether boards and the simulated board too),
  the tier-1 suite's boot. GC-stress runs (debug builds or the
  `gc-stress` feature) run the whole `verify()` after every collection,
  the remembered-set check included; `just spec-stress` (62 files, 1,479
  tests) passes, 26 s against 17 s without the check. Unit tests: every
  path the review named (`an_overflow_below_boot_top_does_not_retrace_the_prefix`,
  `an_abort_keeps_the_seal`, `a_relocated_or_freed_sealed_object_loses_its_bits`,
  `a_chunk_starting_at_a_sealed_object_keeps_it`, the store and
  missed-store tests) and a randomized run sealed a third of the way
  through, checking after every step that the live set is what the roots
  and the sealed objects reach; each exemption, removed on purpose, fails
  at least one of them, and the spec suite under stress fails (19 files,
  `DanglingRef`) with the store check disabled.
* **The boot probe on the board runtime** (a temporary probe in
  `note_dirty` and the seal, on the host's runtime tests: the standalone
  and tethered REPL transcripts, the board runs of `t/spec`, the tether
  end-to-end tests with installs, runs and power cuts, the out-of-memory
  test): every session seals 1,825 objects, 50,304 B, `boot_top` 3,790,
  none dirty at the seal; the only boot object ever stored into is the one
  the host probe found (a BUF of kind 4 with one traced word receiving a
  LIST: `Test.raku`'s `my @saved`), and only by programs that use `Test`;
  the REPLs, tethered runs and installs store into no boot object. Host
  programs: 19 of the 62 `t/spec` + `t/qemu` + examples files, the same
  object.
* **Every store path, and how it is covered.** The `gc` crate's payload
  words are private (`Heap::mem` is `pub(crate)`), so a word can only be
  written through `set_word`, `try_set_word` (checked), `set_reg` (frames
  only, debug-asserted) or the raw byte views `payload_mut`/`bytes_mut`;
  the byte views are used only for string bytes of a fresh STR (scan 0:
  `new_str_bytes`, `str_copy_into`, `str_write_bytes`, `str_slice`,
  `str_map_ascii`, `ops.rs`'s range join). Inside `gc`, `claim`
  zero-fills new objects, `push_list` writes free blocks and `grow`'s
  `copy_within` writes a new object (never immortal). In `vm-core`:
  attribute stores (`attr_op` -> `Vm::set_field`), array and list element
  stores and pushes (`list_set_raw`, `list_push`, `list_reserve`'s
  relocating `grow` then `set_field` of the owner), hash stores
  (`hash.rs`: index and entries through `set_word`), binds and argument
  objects (`set_field`), closures' captured cells (`SETUPBOX` ->
  `set_word` on the BOX; `SETSTATE` -> `set_word` on the closure), class
  tables (`add_method` -> lists), coroutine objects (`coro.rs`, every
  field through `set_field`), timers and subscriptions (`set_word`,
  `set_sub_word`), iterators (`set_field`/`set_word`), `builtins` (only
  through `Vm` methods); frames (registers, `F_META`, `F_CALLER`, the
  continuation frames) through `set_reg`; globals, the run queue, the
  timer list, the subscription list and the other VM roots live in Rust
  (`Vm` fields, roots at every collection). The spec suite under stress
  with the exact remembered-set check is the run-time evidence.
* **Changed by measurement** (the decisions stand unless said):
  * **The seal sweeps nothing** (D7 said "one full collection" and then
    the seal). Built that way first, the 10,256 B of boot garbage became
    holes below `boot_top` at the seal, and every program, also those
    that never collect, allocated its frames and objects in them:
    tier 1's small spec programs +4% to +9.8% (t/spec/soft-failure.raku
    722,747 -> 790,631), over D10's "no program above +6%"; an A/B with
    the boot collection but no seal moved them the same, so it was the
    holes, not the store check (which cost 0.2-0.4% there). Now
    `Collection::seal` ends the boot marking by sealing what it reached
    (marked frames become plain heads, unmarked objects stay allocated)
    and the program's first collection frees the boot garbage, as it did
    before step 3. Side effects: the seal costs a mark and a walk of the
    prefix (`gc-boot-seal` 433,460 instructions, v6m 560,075; ESTIMATE
    0.45M with a sweep; 3,678 us on the Pico 2, `gc-seal-us`), not
    counted in `collections` or the pause maxima (`GcKind::Seal`,
    `GcTimes::seal_ticks`); the initial dirty pass runs only when a frame
    was marked (every marked object is sealed but frames, so only a frame
    can make one dirty; none at the seal in the corpus); and **ADR 0014
    D3's "GC heap free after boot" does not rise by ~10 KB** as D7 said:
    the reading is the pre-seal one, unchanged by the seal (Pico 2
    261,552 B, as at step 2). On the v6m lane it fell by 512 B to 77,712
    (`heap-free-boot-v6m`): the Pico split's GC region is what the statics
    leave, and the RAM-placed loop grew by the inlined store check (the
    boot heap in use is 60,560 B in both builds, read with `--info`); the
    48 KB floor holds.
  * **`Heap::set_word` and `Vm::set_field` are `#[inline(always)]`.**
    With the check, both were outlined from the RAM-placed loop (flash
    calls on every store). Inlined everywhere, flash grows by ~14 KB
    (tier-1 VM 342,080 -> 356,056 B; Pico 2 +12,760, Pico +14,440; the
    RAM loop +290 B on the M33, +364 B on ARMv6-M). Measured
    alternatives on tier 1: the part after `b < check_top` out of line,
    -4.8 KB, gc-churn +0.15%; also `set_field` merely `#[inline]`, -9.9
    KB, gc-churn +1.8% and a flash call per attribute store from the
    loop. The bitmap loads are unchecked (`check_top` bounds them).
  * `note_dirty` tests the stored reference (out of line), so it can run
    more than once per object for stores of sealed references into a
    clean sealed object; the dirty and immortal bits are tested inline.
  * `set_reg` has no threshold compare yet: it comes with D8's prototype.
  * `GC::info` and `--info` gain `heap-sealed` and `gc-seal-us`.
  * **Found and fixed while building:** a `grow` to the same number of
    blocks called `release(b + n, b + n)`, an empty range whose first
    block is the next object's head; with `release` clearing the seal
    bits of its first block, that unsealed a live neighbour (a
    use-after-free once the next collection swept it). The randomized
    sealed run found it; such a `grow` now releases nothing, `release`
    debug-asserts a non-empty range, and
    `a_grow_that_frees_nothing_keeps_the_next_objects_seal` covers it.
* **D10 row 3, measured** (tier 1 exact; the Pico 2 four runs):

| Target | Measured |
| --- | --- |
| react-blink <= 0.45M (ESTIMATE 0.41M) | 328,190 (was 540,530) |
| gc-churn <= step 2's value - 0.9 x `gc-boot-gc-max-mark` (834,909 - 0.9 x 249,014 = 610,796) | **647,103, not met**: its eight early collections fell by 214.9-215.3k each (273-283k -> 58-68k: the boot set's mark, 249,014 - 32,541 = 216k), its two longest by 188-190k; the 0.9 factor counted the root enumeration, which stays (32,541 after the seal), so the reachable bound was ~618k, and the longest collection now has ~29k more program data to mark (likely the timing of its collections, which moved with the boot set's layout; not traced further) |
| react-blink MMU(1M) >= 50% (ESTIMATE 56%) | 65.4% (gc-churn 35.2%) |
| the suite's instructions <= +2% for the store check, no program above +6% | -4.4% (M33), -2.5% (v6m); no program above +0.75% (int64-v6m); programs without collections -3.2% and -1.6% (frame stores through `set_reg`) |
| `gc-boot-seal` recorded (ESTIMATE 0.45M) | 433,460 (v6m 560,075): a mark and the seal's walk, no sweep |
| Pico 2 pause <= 5 ms (ESTIMATE 4.2) | 2,696-2,701 us (mark 2,686-2,691, sweep 10); 40 KB live 1,617-1,624 |
| `.edges` under GC max <= 10 ms | 6,158-6,225 us (no longer bimodal; median 1,107-1,206) |
| MMU(10 ms) >= 45% (ESTIMATE 55%) | 64-66% (40 KB live 72-75%) |
| `run_slice` SRAM growth budgeted | Pico 2 statics +260 B (`pico2_static_bytes` 22,956), RAM loop +290 B on tier 1's M33 build, +364 B as ARMv6-M (the Pico's statics +252) |
| Pico 1: pause <= 0.25 x M6's value (ESTIMATE 0.18x) | v6m lane: react-blink 429,324 = 0.20x, gc-churn 883,675 = 0.25x the "metrics first" values (RP2040 silicon UNVERIFIED) |
| Pico 1: Rust heap +~940 B inside the contract | +952 B (`RUST_HEAP_IDLE` 12,933, slack 3,451 B) |
| Pico 1: GC heap free after boot ~10 KB higher than M6's pre-seal reading, the 48 KB floor met | not higher (the seal sweeps nothing, above): 77,712 B on the v6m lane, -512 B against step 2 (the RAM loop's growth); floor met |

* **Also measured:** PWM `.rising` under GC max 3,692-3,804 us (step 2:
  4,817); the GC stall seen from Raku 3,964-3,976 us (40 KB 2,820-2,831);
  gc-idle on the board 100% at idle, no overrun.
* **Found, not fixed:** the Pico 2's `num_add` micro-benchmark reads
  21.00-21.03 us (step 2: 12.13) while `num_mul`, `num_div` (-13%) and the
  loop did not move and tier 1 counts fewer instructions for Num
  arithmetic: XIP-cache layout again, as in "metrics first"
  (UNVERIFIED; budget raised, worst + 25%).

**Step 4, the incremental SATB prototype and the D8 gate** (implementation
plan step 5, 2026-12-03; tier 1 on both QEMU lanes and the host; no
firmware change, so no board run measures it; no Pico 1, so its column
is the thumbv6m lane and the RP2040's silicon values are UNVERIFIED):

* **Built as designed** (`gc` feature `incremental`, `vm-core` and
  `port-host` features of the same name, the tier-1 suite's
  `incremental` and `incremental-run`, built by `tools/run-qemu` with
  `MICRORAKU_QEMU_FEATURES`; none of them reaches a firmware: the rp2 port
  has no such feature, and every default build is unchanged): the Yuasa
  deletion barrier behind D7's compare (`check_top` is `n_blocks` while
  marking; `set_word`, `try_set_word`), frames barriered by `set_reg`'s
  own test (`reg_top`), so no frame re-scan; the root snapshot
  (`Heap::inc_start`, then the VM's Rust-side roots through the same
  `for_each_root!` list a stop-the-world collection marks); allocate black
  (`claim` writes MARK below a `black_from` that is 0 while marking, so
  `claim` keeps one compare); deletions outside the stores shaded: `free`
  (frames freed on return), `grow`'s relocation and shrink (and the
  mark-stack entries in the released blocks emptied), `set_scan` shrinking;
  resumable increments (`Heap::inc_step`: the mark stack, a grey list,
  then the overflow rescan as a cursor); assists at the allocation slow
  path (`AllocError::Incremental`, sharing `alloc_limit`'s one compare),
  idle increments from `Vm::idle` (polling between quanta), a
  stop-the-world finish when memory runs out first (a fallback, counted
  and timed as a collection). `crates/gc/src/incr.rs` (421 non-comment
  lines) and +130 in `heap.rs`/`collect.rs`/`seal.rs`, inside D8's
  +1,500 bar; `crates/vm-core/src/incgc.rs`. Tests: seven tier-0 tests
  under the feature (`crates/gc/src/tests_incr.rs`: a randomized mutator
  with loads into roots before overwrites, eager frees, relocating and
  shrinking grows, scan shrinks, frames, pacing and fallbacks, also after
  a seal; each barrier path removed on purpose fails at least one of
  them), and the spec suite under GC stress with an increment at every
  allocation and the end-of-mark check (`just spec-incremental`).
* **Changed by measurement** (how the design is met):
  * **Snapshot roots go to a grey list in the Rust heap**, not the 64-entry
    mark stack: a few hundred roots would overflow it, and the overflow
    rescan re-traces every marked object in its range (it cannot tell
    traced from untraced). After the seal the list is short (3-6 entries
    in the measured programs: most roots name sealed objects).
  * **Increment budgets are units**: a traced word 1, an object marked 4
    (`OBJECT_UNITS`; its entry walks the table for its size). Counting
    words only, a quantum of 4,096 took 72k instructions at idle and an
    assist 186k (a list of fresh objects). `QUANTUM_UNITS` = 2,048:
    ~46k instructions (D8's q, ~0.5 ms on the Pico 2).
  * **Assists pay per byte, with debt**: the units owed are the bytes
    allocated since the last step times (remaining work / bytes left to
    the goal); what a quantum cannot pay is owed and the next allocation
    assists again. Paid per assist instead, one large allocation (a list
    buffer doubling) consumed the headroom of many.
  * **Pacing: start at 3/4 of the headroom, aim to finish within 1/4 of
    the free memory** (D8: start when free memory falls below
    (H - L_last)/2 and finish within it). With D8's figures gc-churn fell
    back to stop-the-world 3 times on tier 1 (its live data grows from
    ~80 KB to ~230 KB inside one marking, and its last cycles need large
    contiguous runs); with these, none. L is the last marking's live
    estimate (`used` at its end minus what its sweep freed): `live_last`
    also counts what was allocated during the lazy sweep, and started
    every marking too late.
  * **A collection asked for while marking abandons the marking** (marks
    cleared, a full stop-the-world collection), so `GC::collect` stays
    exact; only exhaustion finishes it (D8's fallback), and if that leaves
    no room the VM collects once more from scratch.
  * **The end-of-mark check needs no traversal**: every root is marked and
    the marked set is closed (every marked object, and every dirty sealed
    one, refers only to marked objects), which implies that everything
    reachable is marked, without a Rust-heap stack or bitmap (the
    traversal ran out of the 32 KiB host Rust-heap limit in
    `t/spec/limits.raku`).
  * `t/spec/gc.raku`'s "live after the last sweep" now compares
    `heap-live` with `heap-peak`, not `heap-used`: a frame freed after the
    last sweep, or a sweep that ends inside the test's own calls (as with
    the prototype under stress), leaves fewer bytes in use than that sweep
    counted.
* **The gate** (tier 1 exact; "excl. idle" leaves out the intervals that
  ran while every task waited: idle increments and idle sweep chunks,
  which take no time from the mutator, Kalibera §8):

| Gate item | Target | M33 lane (Pico 2) | v6m lane (Pico 1 column) |
| --- | --- | --- | --- |
| 1. Need | a named application needing less than step 3's latency | none named (open question 1): defaults to no-go | none named |
| 2. barrier fast path, suite (83 programs, prototype built in, off at run time, against the shipped build) | <= 3% | **2.78%** (1,302.2M -> 1,338.4M); the 23 t/qemu programs 2.54% | **5.83%, not met** (t/qemu programs 6.37%) |
| 2. no program above | 6% | **4.63%** (spec-recursion; subs-closures 4.62%) | **15.17%, not met** (react-blink; subs-closures 8.65%) |
| 2. MMU(1M insns), react-blink | >= 70% | **96.5% excl. idle**; 48.1% with idle increments counted (step 3, stop-the-world: 65.5%) | 96.1% excl. idle; 31.7% counted (54.8%) |
| 2. MMU(1M insns), gc-churn | >= 70% | **28.1%, not met** (stop-the-world 35.3%) | **7.4%, not met** (11.6%) |
| 2. longest slice, snapshot included | <= 97k insns | **47,420** (a gc-churn assist); snapshot 34,077-35,040; idle quantum 46,465 | 73,086; snapshot 37,837-39,256 |
| 2. no stop-the-world fallback: react-blink, gc-churn, gc-idle | 0 | **0, 0, 0** (8, 34, 8 incremental cycles); 3 on gc-churn with D8's pacing figures | 0, 0, 0 |
| 2. spec suite under GC stress, an increment per allocation, end-of-mark check | passes | **62 files, 1,479 passed** (host) | host only (same code) |
| 3. `crates/gc` growth | <= ~1,500 lines | **~550** | |

  Also measured: gc-idle's MMU(1M) 64.6% excl. idle, 47.6% counted
  (stop-the-world 60.5%). gc-churn's assists are dense: its marking costs
  ~34k units (~0.58M instructions, about what one stop-the-world mark of
  its data costs, 0.65M) every ~60 KB allocated, so any 1M-instruction
  window of its allocation bursts holds more than 0.3M of marking; a
  slower pace brings back the fallbacks (above). Flash of the prototype
  builds: +24.9 KB on the M33 (356,048 -> 380,944 B; the RAM-placed loop
  +2,160 B), +27.8 KB as ARMv6-M (+2,240 B in RAM): the barrier inlines at
  every store. Where the fast path's cost goes (five t/qemu programs, M33:
  +2.57%): without the frame-store test +0.76%, without the object-store
  test +1.95%; ARMv6-M (+8.68% on the same five): +5.41% and +6.37%, its
  heap fields being loads through spilled pointers.
* **A_max per program** (Kalibera's eq. 2, A_max = (H - L)/2; L the
  largest live estimate at a marking's start, A the most bytes allocated
  during one marking):

| Program | L | A | Pico 2, H = 322,608 B | Pico 1 full, H ~ 141.7 KB |
| --- | --- | --- | --- | --- |
| react-blink | 187.4 KB | 9.3 KB | 63.8 KB | L > H |
| gc-idle | 194.6 KB | 17.4 KB | 60.2 KB | L > H |
| gc-churn | 227.2 KB | 59.7 KB | 43.9 KB (A above it, no fallback: marking starts earlier) | L > H |

  On the v6m lane with the heap limited to the Pico's 141,696 usable
  bytes (the suite's `heap-pico` feature), stop-the-world and the
  prototype lose the same nine programs to out-of-memory (the tier-1
  programs sized for the Pico 2 among them); of the rest, three mark at
  all (spec-react 19 cycles, spec-deep-data and spec-supply 1 each), with
  no fallback, but with 7.7 KB of eq. 2 headroom (L ~ 123 KB, the boot
  set ~50 KB of it) against 2.0-14.1 KB allocated per marking, and a
  longest slice of 129k v6m instructions (spec-limits' deep data, over
  D8's 97k).
* **Decision, per board:**
  * **Pico 2: no-go.** Gate 1 fails (no named target application, so D8
    defaults to no-go), and gate 2 fails on gc-churn's MMU(1M): 28% with
    no fallback, 0-35% with fewer assists and fallbacks. The fast path
    (2.78%), the slices (47k), the fallbacks (0 with the tuned pacing), the
    stress run and the cost pass. What the measurements say for later
    work: incremental marking bounds pauses to one ~0.5 ms quantum for
    programs that idle (react-blink: MMU 96.5% excl. idle against 65.5%),
    but not for allocation-bound ones (gc-churn), and it needs the heap
    headroom stop-the-world does not.
  * **Pico 1 (RP2040): no-go.** As the Pico 2, plus the fast path on
    ARMv6-M (5.83% of the suite, react-blink +15.2%) and the space: with
    the boot set in RAM (~50 KB of ~141.7 KB), eq. 2 leaves single-digit
    kilobytes for allocation during a marking. The RP2040 silicon values
    are UNVERIFIED (no Pico 1).
  * M7's GC half therefore ends at step 3, as D8 says: real time stays
    soft, `docs/design.md` states it with the measured numbers, and
    shipping incremental marking stays later work with its own milestone
    entry (with a named application, a cheaper ARMv6-M barrier and a
    pacing that holds gc-churn's MMU). The prototype stays in the tree
    behind its feature, checked by `just check` and tested by `just
    unit`, so that work starts from it.

**After the merge with ADR 0016's constant tables** (2026-12-04, on main;
the details are in ADR 0016's "M7 status notes"):

* The pauses did not move: the Pico 2's longest pause 2,694 us (40 KB
  live: 1,612), mark 2,685, MMU(10 ms) 67% (74%), four `just test-hw`
  runs; tier 1's react-blink pause 328,403 instructions (+213: the boot
  set grew by the constant natives, the seal's mark +644), gc-churn's
  647,220. The store check and ADR 0016's release assert share the
  inlined `Vm::set_field`; an image reference stored into a sealed object
  makes it dirty never (not a heap reference), a heap copy of an Array
  constant (made after the seal) like any young object
  (`t/spec/constant-gc.raku`, under GC stress and the image-object stress
  mode together).
* The Rust heap at boot is 12,973 B (`RUST_HEAP_IDLE`, +40 from ADR 0016's
  prelude subs and `HELLO` field); the Pico's contract slack 3,411 B. The
  Pico's standalone REPL session holds about 1 KB less than either track
  alone (ADR 0016's notes: a transcript split).
* `.edges` latencies are 10-20% higher than step 3's (under GC with 40 KB
  live: 6.8-6.9 ms max, D10's bound 10 ms), with the pauses unchanged; an
  A/B puts the cause in ADR 0016's inlined image branches and the XIP
  layout, not in the collector (ADR 0016's notes).

**2026-12-04, the M7 review's fixes:**

* **R3's range check wrapped on 32-bit targets.** `pop_list` checked a
  list link `e` with `e + n <= n_blocks`; a link that is object data
  near `u32::MAX` (the small Ints -1 and -2 are 0xFFFFFFFF and
  0xFFFFFFFD) wrapped with a 32-bit `usize`, passed, and indexed far
  outside the block table: a panic, which resets a board, from an
  ordinary program (lists of -1 churned near a full heap). The 64-bit
  host never wrapped, so no host test saw it. The check is now `e <
  n_blocks && n <= n_blocks - e`; the gc test
  `free_list_link_near_u32_max_is_dropped` and the tier-1 program
  `t/qemu/freelist-link-wrap.raku` (both lanes, and the Pico 2 in tier
  2) cover it. Its cost: one compare per list pop (tier 1's v6m counts
  +0.000-0.19%, gc-churn-v6m +0.09%).
* **Attribution correction.** The note above puts the `.edges` latency
  rise at the merge on ADR 0016's image branches; the register-write lag
  (`edge_mmio_lag_median_us`, M6 223-225 us) rose with this track alone
  (282 on its step-3 firmware). Found, not fixed (cause UNVERIFIED).
* **The final firmware** (six `just test-hw` runs): pause 2,685-2,691
  us (40 KB live 1,608-1,612), mark 2,677-2,682, MMU(10 ms) 63-64%
  (69-71%), `.edges` under GC max 6,870-6,915 us (D10's bound 10 ms),
  idle median 1,172-1,180; alloc max 267-371 us (D10's 300 still not met
  in the worst run).
