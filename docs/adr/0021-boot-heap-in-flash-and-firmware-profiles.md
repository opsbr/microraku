# ADR 0021: The boot heap in flash, leaner firmware and size classes

Status: Accepted (2026-12-04) after review ("Review" at the end). Plans
milestone M12 "Size" (`docs/milestones.md`), after M11 (ADR 0020's
checked rooting). D4 follows the size pass planned before M10's USB
drive and counts from the figures that pass leaves.

When implemented it amends:

- ADR 0003 and ADR 0015 D7: the immortal boot prefix moves from RAM to
  flash;
- ADR 0007: prelude images without line tables;
- ADR 0010 and ADR 0014 D7: `HELLO` reports the firmware's features;
- the board definitions (`port_common::board`): a size class, a feature
  set, and the Rust-heap limits per board.

It changes neither the value tags (ADR 0002) nor the bytecode format nor
the tether protocol's framing. From ADR 0020 it relies on one rule:
objects in flash never move.

## Context

### Where the bytes go

The Pico 2's tethered firmware (`microraku-pico2-tethered.elf`, built
2026-12-04, 446,596 B of flash, `budgets.toml`). The figures come from
section sizes and `llvm-nm` symbol sizes.

**By section:**

| Section | Bytes | Notes |
| --- | --- | --- |
| `.text` | 313,152 | |
| `.rodata` | 52,180 | message text ≈ 14,300 (68 strings with spaces), other names ≈ 3,400 |
| `.data` load image | 14,648 | mostly the RAM-placed interpreter loop |
| prelude images | 66,320 | four images, below |

**By crate** (code plus named read-only data):

| Crate | Bytes | Notes |
| --- | --- | --- |
| `vm_core` | 110,470 | |
| `builtins` | 70,990 | |
| `board_runtime` | 43,738 | runtime, tether server, sessions, info pages |
| `core` | 25,996 | of it core's float parser (`dec2flt`) 15,140, with its `POWER_OF_FIVE_128` table 10,416 |
| C, asm, other | 21,048 | |
| Embassy and the port's tasks | 12,642 | Embassy's own code ≈ 5-6 KB; the rest is the port's async tasks |
| `gc` | 10,302 | of it the sweep table 2,048 |
| `bytecode` | 7,942 | mostly the verifier and `Image::from_bytes` |
| `compiler_builtins`, `alloc` | 13,436 | |

The prelude (48,668 B of Raku source in `crates/prelude/raku`) compiles
to **more** bytes than its source. Shares of the images' 62,968 B of
contents:

| Prelude part | Bytes | Share |
| --- | --- | --- |
| instructions (7,992 × 4 B) | 31,968 | 51% |
| strings | 13,656 | 22% |
| code object headers (312 × 24 B) | 7,488 | 12% |
| line tables | 5,568 | 9% |
| constant and globals tables | 4,288 | 7% |

`Test.raku`'s image is 13,308 B of it. The global names table
(`builtins::NAMES`) is another 2,444 B of `.rodata`.

RAM on the Pico's tethered profile (`[ram]` in `budgets.toml`, the
board split in `rp2-logic`):

- **Statics:** 25,764 B, of it 15,880 B the RAM-placed interpreter loop.
- **Stacks:**
  - a 20 KiB thread stack, a 4 KiB handler stack and a 1 KiB guard;
  - the run path's peak is 14,008 B on the M33 and 15,648 B on
    ARMv6-M (ADR 0014);
  - the deepest tier-1 peaks are 22,052 B (v6m) and 16,244 B (rv32).
- **Rust heap:**
  - 12,973 B after boot (`RUST_HEAP_IDLE`), mostly inline caches and
    globals;
  - the Rust-heap contract (`port_common::board::check_rust_heap`):
    `rust_heap − idle − max_ram_image ≥ RUST_HEAP_LIMIT` (32 KiB). So a
    board's Rust heap is at least ≈ 61 KB (12.7 + 16 + 32 KiB).
- **GC heap after boot:** about 60 KB, of it 50,304 B live in 1,825
  objects (ADR 0015's board probe). The rest is boot garbage. The Pico
  has 77,472 B free after boot.

### The boot set: immortal, rarely written, position-independent

What ADR 0015 measured:

- **No boot object dies or moves** in any program.
- **Writes after boot:** ADR 0015's probe counted only stores of newer
  references into boot objects. Across 72 host programs, the board
  transcripts, tethered runs, installs and power-cut tests, one boot
  object received one: the `BUF` behind `Test.raku`'s `my @saved`.
  - Other writes were not counted: small-Int stores (the same `LIST`'s
    length word), flag and scan updates, payload writes. Neither were
    the board REPL's and the tether's paths. Step 0 counts every write
    into the boot set, by path.
- **The boot words name nothing that depends on the machine:**
  - a `NATIVE` object holds a table id, not a function pointer;
  - a `CLOSURE` holds an image reference into a prelude image;
  - heap references are offsets (ADR 0002), and hashes are unseeded;
  - the host and the board share one 32-bit layout.

  The boot heap a host builds should therefore be, word for word, the
  one a board builds. D3's tier-1 test checks that rather than assuming
  it.

### Targets

The comparison with MicroPython, mruby/c and Moddable XS (2026-12-04)
found footprint to be MicroRaku's largest gap. The Arduino Uno R4 WiFi
(RA4M1, Cortex-M4F: 256 KB flash, 32 KB SRAM) shows how large:

- **Flash:** 245,760 B is free behind its bootloader, against 446,596 B
  for the tethered firmware.
- **RAM:** the boot objects alone take about 60 KB, against 32 KB in
  total.

The ideas on the table:

- boot objects in flash (ADR 0016's "Boot objects in flash", left for an
  ADR of its own);
- message text moved to the host;
- firmware built per program. That is Raku++'s tradeoff: the program
  becomes the firmware. It gives up design.md's "code reloading without
  reflashing", so it is not proposed here (Rejected).

## Decisions in one table

| | Decision | Saves (ESTIMATE unless measured) |
| --- | --- | --- |
| D1 | The boot heap is built on the host and lives in flash, above the RAM arena in the heap's offset space | RAM: ~50 KB of GC heap; boot time. Flash: costs ~51 KB |
| D2 | Copy-on-write at a fallible VM boundary, behind an alias bit | — (a few hundred bytes of RAM) |
| D3 | The snapshot's fingerprint, a layout constant, a word-for-word test and the fallback | — |
| D4 | Flash cuts that change no behaviour: a small `f64` parser, compressed messages, prelude without line tables | flash: ~22-25 KB |
| D5 | Firmware features per board, with stub natives, reported in `HELLO` | flash: ~21 KB when all three are off |
| D6 | RAM knobs for small boards: the interpreter loop in flash, Rust-heap limits per board, capped inline caches | RAM: ~16 KB + ~16-24 KB + ~4 KB |
| D7 | Size classes with budgets; class M is the micro:bit v2 (ADR 0022) and its tier-1 lane | — |

## D1. The boot heap in flash

### Options

1. **Keep building it in RAM** (today). Costs about 60 KB at boot.
2. **Build it on the host and copy it into RAM at boot.** Faster boot
   but no RAM saved.
3. **Class descriptors as image objects** (ADR 0016 D3's route). It
   needs a second method-table reader on the hottest path (every method
   call), and a new image object kind for every boot kind (`CLASS`,
   `HASH`, `NATIVE`, `CLOSURE`, ...).
4. **The heap's offset space reaches into flash.** Chosen.

### Layout

- **Above the arena.** Heap references stay byte offsets (ADR 0002,
  which leaves them the whole `u32` range). The RAM arena keeps offsets
  `0..arena_len`, exactly as today. The flash part starts at a fixed
  `ROM_BASE` (`0x4000_0000`), above any arena a board or the playground
  has.
- **Why above, not below:**
  - every RAM index (the allocation table, the sweep, the mark) keeps
    its arithmetic;
  - the region test on a read is the slice bounds check accessors
    already make, so a RAM read pays nothing new;
  - `mark_new` already stops at a block past `n_blocks`, so a reference
    into flash ends the mark.
- **Reads of flash** go to a cold path after the bounds check fails.
  Class method tables and closures live there, so method-heavy code pays
  the cold path. Step 1 measures it on tier 1 and a Pico 2.
- **ADR 0015 D7's immortal prefix becomes this flash part.** Its objects
  are immortal, never traced, swept or moved (ADR 0020 D3).
- **`GC::info`** reports the flash part as `heap-sealed` and counts it
  in `heap-live`, so `t/spec/gc.raku`'s `0 < heap-sealed <= heap-live`
  still holds.
- **Frames get a read accessor, `reg()`,** mirroring `set_reg`, so the
  interpreter's register reads stay on the RAM path.

### The flash part's allocation table

Object extent comes only from the allocation table's HEAD and TAIL bits.
`is_head`, `object_blocks` and `word_plausible`, and through them
`is_object`, `try_header`, `try_word`, `size_blocks`, `bytes` and
`traced_words`, all rely on them. The section therefore carries its own
read-only 2-bit table, 2 bits per 16-byte block: about 0.8 KB for the
measured 50,304 B. The accessors read it for offsets at or above
`ROM_BASE`.

### `grow`, `free` and the emergency reserve

- **A flash object never grows in place.** A relocating `grow` copies
  from its alias copy if there is one (D2), then drops the alias. The
  caller stores the new reference, as today.
- **`free` and `release` do nothing** on a flash offset.
- **The emergency reserve** (allocated at boot, `vm.rs` 700, freed on
  out-of-memory) is not part of the snapshot. Boot reserves it in RAM.

### Rust-side boot state

| State | Where it goes |
| --- | --- |
| the image link tables | stay in flash (read-only after load) |
| the globals table, `Vm::wk`, `Vm::classes`, `generation`, `oom_exc` | copied into RAM at boot (mutable) |
| the RAM part of `names`, `lazy_seen`, the REPL's `base_slots` | copied into RAM at boot |
| the inline caches | built empty (D6) |
| `natives`, `conts` | rebuilt at boot: function-pointer tables whose ids follow install order |
| `images` | rebuilt at boot: each `ImageView` holds a flash address, which differs between host and board |

Rebuilding `natives` and `conts` needs a pass of `builtins::install` and
`corelib::install` that registers tables without allocating heap
objects. That refactor is step 1's first part.

### Building it

A host tool (`xtask boot-image --board B`):

1. Runs the VM's boot with the board's features (D5) and its prelude
   images.
2. Checks what the snapshot may hold:
   - it refuses `FRAME`, `CORO`, `PROMISE`, `TIMER` and `EVSUB` objects
     (`seal_marked` exempts frames because boot objects can refer to
     kept frames, `seal.rs` 120-150);
   - it refuses any untraced word (beyond an object's `scan`) that looks
     like a reference into the boot set, since the renumbering cannot
     see it.
3. Slides the live objects down in address order, renumbering
   references. The result has no boot garbage and no holes, and keeps
   today's layout order (layout changes speed by about 1%,
   `builtins/lib.rs` 51-53).
4. Writes the section: objects, their allocation table and the
   fingerprint (D3).

**Where the section goes in flash:**

- On ESP boards it goes inside the app image, beside the prelude.
- On rp2 boards it goes into the prelude region (128 KiB on the Pico
  today). The prelude and the section come to ≈ 117 KB, so that region
  grows to 192 KiB.
- On class L boards this flash is cheap. On class M it is the largest
  single cost (D7).

**The playground** (ADR 0017) uses the same image: faster start-up, less
linear memory.

## D2. Copy-on-write

Flash cannot be stored into, and the `gc` setters (`set_word`,
`set_flags`, `set_scan`, `payload_mut`, `bytes_mut`) cannot fail: they
return nothing, and `set_field` and its callers assume success. A copy
allocates, and an allocation can fail with every out-of-memory reason,
including while the VM handles out-of-memory. So:

- **The copy happens at a fallible VM boundary.**
  `Vm::make_writable(v) -> VmResult<()>` is called by the few mutators
  of kinds that boot objects have: `list_push` and growth, `hash_set`,
  `add_method`, `set_class_flags`, `mark_cached` and `unlazy`.
  - It copies the object into the RAM arena and records (flash block →
    RAM copy) in an **alias table**: a sorted array in a GC heap object,
    as ADR 0020 D5's id table.
  - It sets the block's bit in an **alias bitmap**, 1 bit per flash
    block: ≈ 400 B.
  - A failed copy raises out-of-memory like any allocation.
- **The `gc` setters on a flash offset** assert in debug builds and do
  nothing in release builds. Step 0's write census (Context) names every
  path that must call `make_writable` first, and GC-stress runs with the
  assertion on.
- **Reads of a flash object** test the alias bit and read the copy when
  it is set.
  - Every value keeps naming the flash offset, so identity (`===`,
    inline caches, `.WHICH`) does not change, and the copy's own offset
    never escapes as a value.
  - Readers that read many words of one object (hash lookups in method
    tables) resolve the alias once, through `heap.resolve(r)`, not on
    every word.
- **The collector** treats the alias table as roots. It traces each
  copy and, under ADR 0020, updates the moved copies.
- **No dirty bitmap.** ADR 0015 D7's dirty bitmap is no longer needed:
  a flash object cannot hold a RAM reference except through its copy.
- **Expected use:** `Test`'s `@saved` (its `LIST` and `BUF`), and a
  REPL redefinition of a builtin class's method, which aliases that
  class's method table. Step 0's census replaces this guess.

## D3. Fingerprint and fallback

- **The fingerprint** is a CRC-32 over everything boot depends on:
  - the prelude images' CRCs and their load order;
  - the native tables (ids, names, arities);
  - `builtins::NAMES` and `VmConfig.builtin_names`;
  - the class list (`Bt::ALL`);
  - the features (D5) and `BoardIdentity`;
  - the bytecode format version;
  - **`BOOT_LAYOUT`,** a hand-bumped constant in `vm-core`. Bumping it
    is the rule for any change to:
    - kind numbers, object or class word layouts;
    - the `CF_`/`LF_`/`HF_` flag bits;
    - `hash_bytes`, `NATIVE_INDEX_BITS` or `num32`;
    - the snapshot's own format.

    None of these moves a CRC or a name.

  The firmware computes the fingerprint at build time from its own
  tables; the section carries the one the host tool saw.
- **A word-for-word test.** Tier 1 builds the boot heap at run time on
  the M33 and RISC-V lanes and compares it with the host tool's section.
  That proves the section is machine-independent, and catches a layout
  change made without bumping `BOOT_LAYOUT`.
- **At boot** the VM compares the two fingerprints.
  - If they match, it maps the section, rebuilds the Rust-side tables
    (D1) and is ready.
  - If not, it builds the heap in RAM as today and reports it
    (`--info boot: built`, a line on the console).
  - A board whose RAM cannot hold a built heap (class M, D7) refuses to
    start with that message instead.
- **Safe boot** (ADR 0018 D3) and the program store are unaffected. The
  section is part of the firmware, not of the program partition.

## D4. Flash cuts that change no behaviour

- **`f64` parsing.** Core's float parser (`dec2flt`) takes 15,140 B with
  its table. The replacement:
  - **Algorithm.** Clinger's fast path for exact cases. Otherwise a
    big-decimal slow path, as core's own fallback does: shift-based,
    table-free, with a bounded buffer of about 800 B of stack.
    Double-double arithmetic cannot decide inputs near a halfway point
    that have many digits, so `ddmath` is not used for this.
  - **Callers.** `parser/ast.rs` 566 and `compiler/native.rs` 176 also
    call `parse::<f64>`. They switch too, or the full profile keeps
    `dec2flt` linked.
  - **Tests.** The oracle is core's parser on the host: the hard-case
    corpora plus random inputs. Rakudo is not the oracle, and the
    difftests are not either.
  - ESTIMATE ~2 KB, so about −13 KB.
- **Compressed messages.** The ~14 KB of message text is stored with a
  small static dictionary (frequent words and fragments) and expanded
  only on error paths.
  - `.message` still returns the full text, which rules out IDs
    expanded on the host (Rejected).
  - **Kept plain:** the out-of-memory and `NO_MEMORY` texts, since
    expanding allocates. `LoadError::Limit(&'static str)` gets an API
    that does not need a `&'static str`.
  - ESTIMATE −4.5-6 KB, with under 0.5 KB of decoder.
- **Prelude images without line tables** (5,568 B). Nothing visible
  changes: board backtraces already skip prelude frames
  (`runtime.rs` 1159), the verifier accepts `nlines = 0` (`verify.rs`
  547, 820) and `line_of` returns 0. User images keep theirs.
- **Total, ESTIMATE:** −22-25 KB of flash on every board. The size pass
  planned before M10's USB drive (`core::fmt` in compiler messages,
  generic sorts and `BTreeMap`s) runs first. Step 2 counts from what it
  leaves.

## D5. Firmware features per board

Today a board picks a size profile (`standalone-repl` on or off, ADR
0014). This adds further features. Each is a cargo feature of `vm-core`
and `builtins`; **the prelude is the same on every board**.

| Feature | What it holds | Flash (from symbol sizes; step 3 measures builds) |
| --- | --- | --- |
| `num-math` | `sin`/`cos`/`exp`/`log` and their kernels. Not `pow`, which backs `**` (`ops.rs` 733, 788) | ~10-11 KB |
| `mmio` | `repr('MMIO')`, its natives and messages (ADR 0011) | ~6.3 KB |
| `sprintf` | `sprintf`/`fmt` | 4,628 B |
| `standalone-repl` | the parser and compiler (exists) | 281,572 B (Pico 2: full 728,168 − tethered 446,596, measured) |

- **No feature changes the language** inside what a board has. Int
  stays 64-bit, Num stays `f64`, and `**` stays everywhere. A feature
  only removes routines.
- **Stub natives.**
  - A routine whose feature is off stays in the native tables as a
    shared stub. It throws "`&sin` needs the firmware feature
    `num-math`, which this board does not have".
  - So every board keeps the same global names. `builtins::NAMES` stays
    one table, its slots stay fixed, `build_id` (a CRC of the global
    names, ADR 0019) stays the same, and a host built with every feature
    talks to every board.
  - The stub costs one table entry per name.
- **Board definitions name their features.** `HELLO` reports them as a
  bit set (a trailing field, as `max_ram_image` was added in ADR 0016
  D8), and the fingerprint (D3) includes them.
- **Install and tethered compiles check what an image needs.** A static
  map from feature to names lets the install's trial link (which already
  refuses an unresolved global) and the host compiler say which feature
  a program needs. An image that calls a stubbed sub is refused at
  install with the stub's message.
- **Method calls are dynamic.** The host warns, best effort, from the
  static method tables when a program calls a method that only a missing
  feature defines. At run time the stub's message names the feature.

## D6. RAM knobs for small boards

- **Interpreter loop in flash.** It is in RAM (15,880 B of statics)
  because the RP2350's XIP cache made flash-resident dispatch slow
  (design.md, "Interpreter placement"; ADR 0006). On chips with fast
  internal flash, or where RAM is scarcer than speed, a board definition
  places it in flash. A knob, measured per board.
- **Rust-heap limits per board.** `RUST_HEAP_LIMIT` (32 KiB) and
  `max_ram_image` become board fields, and `check_rust_heap` checks each
  board's own pair.
  - A class M board sets, for example, a 16 KiB limit and 8 KiB images.
  - The host enforces both: a tethered compile refuses an image over
    `max_ram_image` (`HELLO` reports it today), and the limit is in
    `--info`.
- **Stack: sized, not cut.** The stack covers the recursion of
  formatting, `eqv`, `cmp` and flattening, bounded by `MAX_NEST` = 64
  (`ops.rs` 26). That bound is global, so a smaller depth on one board
  would be a language limit, and this ADR does not change it.
  - A board's thread stack is set from its architecture's measured peak:
    16 KiB where the peak is ~16 KB (M33, M4F, rv32), 24 KiB on ARMv6-M.
  - The handler stack and the guard stay as they are.
- **Inline caches.** Each call site of every loaded image has a 12 B
  Rust-heap slot; the prelude's core image alone has 451 sites, 5,412 B.
  A board may cap them with one shared, direct-mapped method cache keyed
  by (class, name), 64-256 entries. It is a measured trade: hit rate and
  tier-1 instruction counts against the RAM saved.

## D7. Size classes

| Class | RAM | Flash | Boards | This ADR |
| --- | --- | --- | --- | --- |
| L | ≥ 256 KB | ≥ 2 MB | Pico, Pico 2, ESP32-C3/C6/S3 | today. D1 gives them ~50 KB more GC heap (the Pico: ~128 KB free after boot); D4 takes ~23 KB of flash |
| M | 128-255 KB | 512 KB-1 MB | BBC micro:bit v2 (nRF52833), STM32F411, SAMD51 | **the target:** firmware with its boot section ≤ 450,560 B (110 pages, ADR 0022 D4) on a 512 KB chip, fixed RAM ≤ 64 KB on a 128 KB chip |
| S | ≤ 64 KB | ≤ 256 KB | nRF52832, RA4M1 (Uno R4), SAMD21 | out of reach (below) |

### Class M, ESTIMATE

- **Flash:**
  - today's 446.6 KB;
  - plus the boot section, ~51 KB;
  - minus D4, ~23 KB;
  - minus `num-math`, `mmio` and `sprintf` where a board drops them,
    ~21 KB.

  That comes to ≈ 452 KB, at the 450,560 B target. The nRF port's own
  code (embassy-nrf instead of embassy-rp) and step 0's string-duplicate
  measurement decide the last few KB. If the target is missed:
  - smaller program slots (ADR 0022 D4: 28 or 24 KiB instead of 32);
  - or `Test` out of the prelude (Rejected for now, below).
- **Fixed RAM:**
  - statics without the RAM loop: ~10 KB;
  - thread stack 16 KiB, handler stack 4 KiB, guard 1 KiB;
  - Rust heap: ~8 KB idle (caches capped) + a 16 KiB limit + 8 KiB
    images ≈ 32 KB;
  - boot GC heap: under 1 KB.

  That comes to ≈ 63 KB, leaving ≈ 65 KB of GC heap on a 128 KB chip.
  With today's 32 KiB limit it is ≈ 49 KB.
- **Without D1 a class M board does not boot.** The micro:bit v2 today
  would have statics ~26 KB + stacks 25 KiB + the contract's ≈ 61 KB of
  Rust heap: 112 KB, before a ~60 KB boot GC heap.

### The class M boards

- **Tier 2: the user's BBC micro:bit v2** (nRF52833, Cortex-M4F, 128 KB
  RAM, 512 KB flash), with its own port: ADR 0022.
- **Tier 1: the same split on QEMU.** ADR 0022's ARMv7E-M lane runs on
  `mps2-an386` (Cortex-M4) with the micro:bit's RAM split and flash
  limit, tethered-only. Its `[ram]`, `[flash]` and `[qemu]` budgets keep
  class M true as the code grows.
  - The M33 and RISC-V lanes keep their class L splits, and budgets stay
    per architecture: RV32 code is ~19% larger.
  - `ports/qemu`'s build-time check of at least 64 KiB of GC heap
    becomes a per-board minimum.

### Why class S needs more than this ADR

Its RAM cannot hold the Rust-heap contract and a stack, even at the
reduced limits, and `vm_core` and `builtins` alone are about 180 KB of
code. Reaching it would mean dropping parts of the language: lazy lists
and `Seq` machinery, junctions, hyper operators, `Failure`, 64-bit Int.
That is a PROFILE.md decision, recorded here as later work with these
numbers as its starting point.

## Implementation plan

0. **Measure, from symbols and probes** (no feature builds yet):
   - each D5 feature's symbols, and what `pow` and the Num formatter
     keep;
   - strings shared between the prelude images and with
     `builtins::NAMES`;
   - the write census of the boot set, by path, on the host, the board
     REPL and the tether;
   - the Rust heap's idle breakdown on the Pico 2.

   Exit: D5's table and D6's figures measured, and D2's list of
   `make_writable` callers complete.
1. **D1-D3, on every board.**
   - The install refactor (tables without allocation).
   - The builder, the section, its allocation table, `make_writable`.
   - Exit:
     - `pico2_gc_free_after_boot_min` rises by ≥ 48 KB;
     - tier-1 instruction counts within +1% on the whole suite, and
       method-call-heavy programs measured on a Pico 2;
     - boot time measured;
     - the word-for-word test passes on the M33 and RISC-V lanes;
     - the fallback is tested (a deliberately wrong fingerprint boots
       by building);
     - GC-stress passes with the setter assertion on.
2. **D4,** after the pre-M10 size pass.
   - Exit:
     - `microraku_pico2_tethered_bytes` falls by ≥ 20 KB;
     - the `f64` corpora and random tests pass against core's parser;
     - the transcripts and difftests pass unchanged.
3. **D5:** the features with stub natives, `HELLO`, the install check,
   the compile-time warning, board definitions.
   - Exit: each feature's flash measured by a build; a board with all
     three off passes every `t/spec` file that does not call a stub.
     Those files get a `requires` tag.
4. **D6 and D7:** the knobs, the Rust-heap fields, the class M budgets.
   The tier-1 lane comes with ADR 0022's step 1.
5. **Docs:**
   - design.md: flash layout, GC;
   - PROFILE.md: features per board;
   - docs/board.md;
   - amendments to ADR 0003, 0007, 0014 and 0015.

## Rejected

- **Firmware per program.** Moddable's model, and close to Raku++'s:
  any change that needs a removed routine means a reflash, which breaks
  "code reloading without reflashing". D5's fixed features per board
  keep that promise. An opt-in "deploy" trim may come later.
- **Message IDs expanded on the host.** It saves more than compression,
  but `.message` on the board would no longer be the message, and
  standalone boards have no host.
- **Copying the snapshot into RAM:** see D1 option 2.
- **Class descriptors as image objects:** see D1 option 3.
- **Flash below the RAM arena** (the proposed layout). Every RAM index
  would shift and every read would gain a compare; reads are far more
  frequent than stores.
- **Removing names per feature** (a filtered `NAMES` and `build_id` per
  feature set). Every feature set would need its own names table and
  host build. The stubs cost less.
- **`Test` out of the lean preludes, for now.**
  - Tethered images load into the Rust heap, so every run with `use
    Test` would need ~13 KB there, more than a class M board's
    `max_ram_image`, and the `t/spec` subset could not run.
  - The host's `prelude_crc` would differ per profile, and `--compile
    --chip` offline does not know the profile.
  - It returns only if class M's flash target needs it, with images run
    from flash.
- **A smaller recursion depth per board:** `MAX_NEST` is a language
  limit, the same on every board (D6).
- **Variable-length instructions.** The instructions are half the
  prelude (32 KB), but decoding costs on every instruction, and a
  rewrite of the verifier and the interpreter is out of proportion.
  Revisit with tier-1 counts if class S is ever attempted.
- **Creating builtin classes on first use.** It saves only the classes
  a program does not touch, and D1 makes all of them free in RAM.

## Consequences

- **All boards gain ~50 KB of GC heap** and start faster. The Pico's
  77 KB free after boot becomes ~128 KB.
- **Reads of boot objects take the flash path,** which step 1 measures.
  RAM reads are unchanged.
- **The firmware build gains a host step.** Every firmware embeds a
  boot section generated by a VM built with its features. A mismatch
  shows as a slower boot on class L, and as a refusal to start on class
  M (D3).
- **Flash grows by the boot section** (~51 KB) before D4's and D5's
  cuts. The rp2 prelude region grows to 192 KiB.
- **Board definitions grow** a size class, a feature set and the
  Rust-heap limits, and `HELLO` grows a field.
- **Class S is documented as out of reach,** with the numbers a smaller
  profile would start from.

## Open questions

- Whether the RP2350's XIP cache makes flash-resident class reads slower
  than today's RAM reads. Step 1's tier-2 run on a Pico 2 measures
  method-call-heavy programs.
- Whether one boot section per board definition, or one per chip and
  feature set, is the right granularity for the release builds (ADR
  0019).

## Review

Two critics reviewed the proposed version on 2026-12-04:

- critic 0 on the VM, heap and bytecode (D1-D5), from the code;
- critic 1 on the sizes, against the ELF, the budgets and the board
  definitions.

The reviser re-read the cited code for the findings that changed a
decision: the heap reference range in ADR 0002, `t/spec/gc.raku` line
29, M10's planned size pass, and the QEMU machine list for
`mps2-an386`.

### Accepted

| Finding | Severity | Change |
| --- | --- | --- |
| c0 H1: extent and liveness come only from the allocation table | high | the section carries a read-only 2-bit table (D1) |
| c0 H2: copy-on-write inside setters that cannot fail | high | `Vm::make_writable` at a fallible boundary; the setters assert (D2) |
| c0 H3: writes into boot objects were never fully counted | high | the Context corrected; a write census in step 0 |
| c1 H1: the boot section's ~51 KB of flash is omitted, and it overflows the Pico's prelude region | high | counted in D7 and the Consequences; the region grows to 192 KiB |
| c1 H2: the Rust-heap contract and the handler stack are missing from class M's RAM | high | D6's per-board Rust-heap limits, enforced by the host; class M re-estimated and re-bounded to 128 KB |
| c0 M1: flash below the arena puts a compare on every read | medium | flash above the arena at `ROM_BASE`; `reg()` (D1) |
| c0 M2: `grow`, `free` and the emergency reserve | medium | D1's rules |
| c0 M3: what the builder may snapshot; Cheney is not address order | medium | the refused kinds, the untraced-word check, sliding |
| c0 M4: the Rust-side boot state list; tables that cannot be stored | medium | D1's table; the install refactor in step 1 |
| c0 M5: the fingerprint misses layout changes | medium | `BOOT_LAYOUT` and the word-for-word tier-1 test |
| c0 M6, c1 M4: features break the fixed names, `build_id` and `**` | medium | stub natives; `pow` stays out of `num-math` |
| c0 M7: double-double cannot round all inputs; other `parse::<f64>` callers | medium | Clinger plus a big-decimal slow path; the callers switch; core's parser as the oracle |
| c1 M1: `num-math` is overstated | medium | ~10-11 KB, without `pow` |
| c1 M2: D4's figures | medium | `dec2flt` 15,140 B; messages −4.5-6 KB; total −22-25 KB |
| c1 M3: `MAX_NEST` is global; a depth knob is a language limit | medium | the stack is sized per architecture, not cut |
| c1 M6: step 0 cannot build features that do not exist yet | medium | step 0 measures from symbols; step 3 builds |
| c0 L1: line tables change nothing visible; `gc.raku` checks `heap-sealed` | low | D4's wording; `GC::info` keeps the check true |
| c0 L2: the out-of-memory messages must stay plain | low | D4 |
| c0 L3: resolve the alias once per object | low | `heap.resolve` (D2) |
| c1 L1, L2, L3, L4, L7: `Test`'s size, the prelude shares, `NAMES`, Embassy, the Pico's free heap, `mmio` and `sprintf` | low | figures corrected |
| c1 L5: the first table mixes sections and crates | low | split in two |
| c1 L6: sequence D4 with M10's size pass | low | D4 and step 2 |

### Accepted in part

| Finding | Change |
| --- | --- |
| c0 M8: `Test` out of lean preludes costs Rust heap on the small boards and makes `prelude_crc` per profile | the cut is withdrawn instead of reworked (Rejected); it returns only if class M's flash target needs it |
| c1 M5: the class M QEMU lane is not feasible as described | the lane is ADR 0022's tethered `mps2-an386` lane with the micro:bit's split, not new M33 and RISC-V class M builds; budgets per architecture |

### Added by the reviser

- **Class bounds.** With the Rust-heap contract and a 16 KiB stack, a
  64 KB chip keeps almost no GC heap, so class M starts at 128 KB and
  the nRF52832 moves to class S.
- **Milestone.** M12, after M11's checked rooting (both rewrite the `gc`
  accessors) and before ADR 0022's port (M13), which depends on D1, D4
  and D6.
