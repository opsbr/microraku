# ADR 0021: The boot heap in flash, leaner firmware and size classes

Status: Accepted as a design (2026-12-04) after two reviews ("Review"
at the end). **The work starts only with the maintainer's go-ahead:**
the standing go-ahead runs through M10 (`docs/milestones.md`), and the
go-ahead for M12 must confirm the choices listed under "Decisions for
the maintainer" below. No step of the plan, step 0 included, starts
before it. Plans milestone M12 "Size", after M11 (ADR 0020's checked
rooting). D4 follows the size pass planned before M10's USB drive and
counts from the figures that pass leaves.

When implemented it amends:

- ADR 0003 and ADR 0015 D7: the immortal boot prefix moves from RAM to
  flash, and the seal goes with it, its store check and dirty bitmap
  included (D2);
- ADR 0007: prelude images without line tables;
- ADR 0010 and ADR 0014 D7: `HELLO` reports the firmware's features and
  its Rust-heap limit;
- ADR 0018 D6 and its status note "The prelude is in the app image": on
  ESP boards the prelude blob, now with the boot section, moves to the
  reserved `mr_prelude` partition (D1);
- ADR 0019 D2, D5 and D10: every ESP board's release ships its prelude
  `.bin`, at its plan's `mr_prelude` offset (`0x20_2000` on `ESP_4MB`,
  `0x30_2000` on `ESP_S3_8MB`), the manifest lists it among the
  `regions`, and `microraku flash` writes it (D1);
- the prelude blob (`port_common::prelude`): a third entry kind, the
  boot section (D1);
- the board definitions (`port_common::board`): a size class, a feature
  set, and the Rust-heap limits and idle figure per board;
- PROFILE.md: features per board and the per-class limits (D5, D6).

It changes neither the value tags (ADR 0002) nor the bytecode format nor
the tether protocol's framing, nor any flash plan (`port_common::layout`).
From ADR 0020 it relies on one rule: objects in flash never move.

### Decisions for the maintainer

The go-ahead for M12 confirms these, or changes them first:

1. **Board-dependent routines** (D5). On a board without a feature,
   `sin`/`cos`/`exp`/`log`, `sprintf`/`fmt` or `repr('MMIO')` throw a
   message naming the feature. PROFILE.md's In rows for them then hold
   per board, not everywhere. Proposed: class L boards keep all three,
   and class M drops what its flash needs.
2. **Per-class resource limits** (D6). Class M runs with a 16 KiB
   Rust-heap limit and 8 KiB RAM images. Some programs that run on the
   host or on a class L board then run out of memory there, and the
   `t/spec` files that need more are tagged and skipped on class M.
   Class M's GC-heap floor of 56 KiB is missed on the estimate (D7:
   53,488 B with the stack D6's rule needs); ADR 0022 step 3 measures
   it, and the fallback is ADR 0022's Decision 8.
3. **The size classes** (D7): class L and M as budgets, class S
   documented as out of reach, with no reduced language now. Also
   whether class M is worth the feature and stub machinery at all: it
   serves ADR 0022's micro:bit.
4. **Flashing an ESP board becomes two writes** (D1): the app image and
   the `mr_prelude` partition, or one merged image. A board with an old
   or missing blob refuses to start with the prelude's message, as a
   Pico does today.
5. **No fallback** (D3). A firmware whose boot section does not match
   refuses to start on every board. It does not build its heap in RAM
   instead.
6. **`GC::info`** (D1). `heap-live` stays RAM-only, `heap-sealed`
   reports the flash part, and `t/spec/gc.raku`'s check changes.
7. **Order.** M12 after M11 and before ADR 0022's M13, and where ADR
   0023's proposed M15 (Renesas) goes relative to them.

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

On ESP boards the same prelude blob is inside the app image today (ADR
0018's status notes). The C6's app image is ≈ 942.8 KB and the C3-RUST's
≈ 938.4 KB (`budgets.toml`, M9 step 10), of a 983,040 B app partition
(`layout::ESP_4MB`, which is `layout::RP2350`). That leaves ≈ 40-45 KB.
The S3 boards outgrew that partition and use `layout::ESP_S3_8MB` (a
1,984 KiB app partition, app images ≈ 1.06 MB).

RAM on the Pico's tethered profile (`[ram]` in `budgets.toml`, the
board split in `rp2-logic`):

- **Statics:** 25,764 B, of it 15,880 B the RAM-placed interpreter loop.
- **Stacks:**
  - a 20 KiB thread stack, a 4 KiB handler stack and a 1 KiB guard;
  - the run path's peak is 14,008 B on the M33 and 15,648 B on
    ARMv6-M (ADR 0014);
  - the deepest tier-1 peaks are 22,052 B (v6m) and 16,244 B (rv32).
    No M33 or ARMv7E-M `stack-peak` is recorded.
- **Rust heap:**
  - the contract's idle figure is `RUST_HEAP_IDLE` = 12,973 B, one
    global constant for every board. Measured idle: 12,232 B on the
    Pico 2 (`pico2_rust_heap_idle_bytes`), mostly inline caches and
    globals;
  - the Rust-heap contract (`port_common::board::check_rust_heap`):
    `rust_heap − RUST_HEAP_IDLE − max_ram_image ≥ rust_heap_limit`, and
    `validate()` holds `rust_heap_limit` to `RUST_HEAP_LIMIT` (32 KiB)
    on every board ("the host enforces RUST_HEAP_LIMIT"). So a board's
    Rust heap is at least ≈ 61 KB (12.7 + 16 + 32 KiB).
- **GC heap after boot:** about 60 KB, of it 50,304 B live in 1,825
  objects (ADR 0015's board probe). The rest is boot garbage.
  - Free after boot: 77,472 B on tier 1's v6m lane, which runs the
    Pico's split with the full profile (`heap-free-boot-v6m_min`). The
    Pico board is not measured yet (`pico_gc_free_after_boot_min` = 0).
    rp2040js measured 91,760 B for the tethered firmware (ADR 0014).
  - Other boards: 261,520 B on the Pico 2, and 152,144 B on the
    PaperS3 (ESP32-S3).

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
    into the boot set, by path and by object.
- **The boot words name nothing that depends on the machine:**
  - a `NATIVE` object holds a table id, not a function pointer;
  - a `CLOSURE` holds an image reference into a prelude image;
  - heap references are offsets (ADR 0002), and hashes are unseeded;
  - the host and the board share one 32-bit layout.

  The boot heap a host builds should therefore be, word for word, the
  one a board builds. D3's tier-1 test checks that on every lane rather
  than assuming it. The boards are built by three compilers: the repo's
  stable Rust for Arm, RISC-V and wasm, and Espressif's esp toolchain
  (1.97, `-Zbuild-std`) for the S3's Xtensa.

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
| D1 | The boot heap is built on the host and lives in flash, above the RAM arena in the heap's offset space, as an entry of the prelude blob | RAM: ~50 KB of GC heap; boot time. Flash: costs ~51 KB plus the state record |
| D2 | Copy-on-write at a fallible VM boundary, behind an alias bit, object by object; a store into flash panics | — (a few hundred bytes of RAM) |
| D3 | The section's CRC embedded in the firmware, a word-for-word test on every lane, and no fallback | — |
| D4 | Flash cuts that change no behaviour: a small `f64` parser, compressed messages, prelude without line tables | flash: ~22-25 KB |
| D5 | Firmware features per board, with stub natives, reported in `HELLO` | flash: ~20-21 KB when all three are off |
| D6 | RAM knobs for small boards: the interpreter loop in flash, Rust-heap limits and idle figure per board, capped inline caches | RAM: ~16 KB + ~16-24 KB + ~4 KB |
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
  has (the largest is the S3's 8 MiB `gc-psram` heap).
- **Why above, not below:**
  - every RAM index (the allocation table, the sweep, the mark) keeps
    its arithmetic;
  - the region test on a read is the slice bounds check accessors
    already make, so a RAM read pays nothing new;
  - `mark_new` already stops at a block past `n_blocks`, so a reference
    into flash ends the mark.
- **Reads of flash** go to a cold path after the bounds check fails.
  Class method tables and closures live there, so method-heavy code pays
  the cold path. Step 1 measures it on tier 1, a Pico 2 and an ESP
  board.
- **ADR 0015 D7's immortal prefix becomes this flash part.** Its objects
  are immortal, never traced, swept or moved (ADR 0020 D3). The seal
  (`seal_marked`, its immortal bitmap) goes.
- **`GC::info`.** `heap-sealed` reports the flash part's bytes. The
  other keys (`heap-live`, `heap-used`, `heap-peak`, `heap-capacity`,
  `heap-free`, `heap-bytes`) stay RAM-only, so `heap-live <= heap-peak`,
  `heap-free = capacity − used` and `heap-bytes > heap-capacity` keep
  holding, and so does `heap-live < $with` after a collection.
  `t/spec/gc.raku`'s `0 < heap-sealed <= heap-live` becomes
  `0 < heap-sealed` in step 1: the RAM part's live bytes can now be fewer
  than the flash part's.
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
| the globals table, `Vm::wk`, `Vm::classes`, `generation`, `oom_exc` | the section's state record; copied into RAM at boot (mutable) |
| the RAM part of `names`, `lazy_seen`, the REPL's `base_slots` | the section's state record; copied into RAM at boot |
| the inline caches | built empty (D6) |
| `natives`, `conts` | rebuilt at boot: function-pointer tables whose ids follow install order |
| `images` | rebuilt at boot: each `ImageView` holds a flash address, which differs between host and board |

The **state record** is a list of 32-bit words and heap offsets, in a
fixed order the snapshot's format defines. ESTIMATE 2-3 KB; step 1
measures it. It is part of the section, so the section's CRC (D3) and
the word-for-word test cover it.

Rebuilding `natives` and `conts` needs a pass of `builtins::install` and
`corelib::install` that registers tables without allocating heap
objects. That refactor is step 1's first part. Its allocating half runs
only where a section is built or checked: the builder, the host's own
start-up, and the test builds of D3's word-for-word test. Those get it
through a test-only cargo feature, `boot-check` of `board-runtime`,
which `test-commands` turns on (like `test-commands`, never in a
release build). A release firmware does not link it. The test builds:

- `ports/qemu`'s and `ports/qemu-esp`'s test firmware; on the class M
  lane a separate build (D3);
- the `test-commands` firmware `tools/run-hw` builds, in a **step of
  its own**: it flashes that firmware, asks it for the comparison and
  flashes the run's firmware back. Test 10, the overflow test that
  flashes it today, cannot carry the comparison: it skips on
  `esp32c3-qemu`, which has no overflow guard (`tools/run-hw`
  2101-2105; `esp-logic` `boards.rs` 1214 asserts its
  `overflow_guard()` is `None`), so the esp32c3 lane would never flash
  it. The new step runs wherever run-hw can flash: a runner, or runner
  `none` with `tools/test-qemu-esp`'s flash hook, which serves every
  flash of the run. So it runs on both Espressif QEMU lanes and on tier
  2, and where test 10 also runs, the two share one flash. It needs the
  boot heap built at run time, about 60.6 KB of GC heap: a board whose
  split has less (class M, the micro:bit, ADR 0022 D8) skips it by its
  board definition (an expected skip, not a failure), and its
  comparison runs on its tier-1 lane's separate `boot-check` build
  instead (D3);
- a test build of `ports/wasm` that `just test-wasm` runs under node.

### Building it

The builder is the host `microraku`. The firmware build already runs
it for the prelude blob (`--compile-prelude --blob`, found by
`MICRORAKU_BIN` or as the newest `target/*/microraku`,
`ports/rp2/build.rs` 35-48, and likewise `ports/esp/build.rs`). That
command gains the board's feature set and writes the section into the
blob. There is no separate builder; an `xtask` command, if one is
added, only wraps it. It:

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
   references, in the objects and in the state record. The result has
   no boot garbage and no holes, and keeps today's layout order (layout
   changes speed by about 1%, `builtins/lib.rs` 51-53).
4. Writes the section: a header (what it was built from: the prelude
   images' CRCs, the features, `BoardIdentity`, the bytecode format, for
   diagnostics), the objects, their allocation table and the state
   record. Then it gives the section's CRC-32 to the firmware build
   (D3).

**The host** (`port-host`, the tether's compile-time VM) runs the same
builder at start-up and maps the result read-only above `ROM_BASE`. Every
host test, GC-stress included, therefore runs with a flash part.

**Where the section goes in flash:**

- **In the prelude blob, on every board.** The section is a third entry
  kind of the prelude blob (`port_common::prelude`, blob format 3),
  after the images and the name table. The blob header's checks
  (format, build id, payload CRC) then cover it too. The blob stays
  wherever the board keeps it: the prelude region on rp2 and, after this
  ADR, on ESP; inside the firmware's pages on the micro:bit, whose
  number follows from the slot size (ADR 0022 D4).
- **The prelude region stays 128 KiB.** `RP2350`, `PICO`, `ESP_4MB`
  (= `RP2350`) and `ESP_S3_8MB` all have 128 KiB.
  - ESTIMATE: the images 66,320 B, the section ≈ 51,100 B and the state
    record 2-3 KB come to ≈ 120 KB of 131,072 B. D4's line-table cut
    takes 5.6 KB off.
  - The blob build fails when the blob outgrows its region. Step 1 adds
    that check if the build does not make it yet.
  - Growing the region is Rejected (below).
- **On ESP boards the blob moves to the `mr_prelude` partition.** Today
  it is in the app image, and `Flash::mapped` hands that copy out for
  the plan's prelude region.
  - The C6's and the C3s' app images have ≈ 40-45 KB left in their
    983,040 B partition. That is less than the section, so the section
    cannot join the prelude there.
  - The partition is reserved for this. It lies inside the program
    partition's MMU map (`esp_logic::partitions`, `mmu::ProgramMap`), so
    reads need no new mapping.
  - Moving the whole blob frees ≈ 65 KB of every ESP app image. That
    includes the S3's on `ESP_S3_8MB`, which keeps one path for every ESP
    board.
  - The cost is a second write, as ADR 0018 foresaw ("the blob can move
    to its partition with a separate write"). `tools/run-hw` writes the
    partition, so do the QEMU lanes' merged images (ADR 0018 step 7) and
    docs/board.md's flashing steps. So do M10's release tools: `xtask
    release` ships a prelude `.bin` for every ESP board at its plan's
    `mr_prelude` offset (`0x20_2000`, or `0x30_2000` on `ESP_S3_8MB`),
    the manifest lists it in `regions`, and `microraku flash` writes
    it with the app image (amending ADR 0019 D2, D5 and D10). A board
    with no blob or an old one refuses to start with the prelude's
    message (D3).
- On class L boards this flash is cheap. On class M it is the largest
  single cost (D7).

**The playground** (ADR 0017) uses the same blob, section included:
faster start-up, less linear memory.

## D2. Copy-on-write

Flash cannot be stored into, and the `gc` setters (`set_word`,
`set_flags`, `set_scan`, `payload_mut`, `bytes_mut`) cannot fail: they
return nothing, and `set_field` and its callers assume success. A copy
allocates, and an allocation can fail with every out-of-memory reason,
including while the VM handles out-of-memory. So:

- **The copy happens at a fallible VM boundary.**
  `Vm::make_writable(v) -> VmResult<()>` is called by the mutators of
  kinds that boot objects have: `list_push` and growth, `hash_set`,
  `add_method`, `set_class_flags`, `mark_cached` and `unlazy`, and
  whatever else step 0's census finds.
  - It copies the object into the RAM arena and records (flash block →
    RAM copy) in an **alias table**: a sorted array in a GC heap object,
    as ADR 0020 D5's id table.
  - It sets the block's bit in an **alias bitmap**, 1 bit per flash
    block: ≈ 400 B.
  - A failed copy raises out-of-memory like any allocation.
- **The rule is per object, not per mutator.** Every object a mutator
  will write is made writable before the first store, each one on its
  own:
  - a push into a `LIST` with spare capacity writes the `BUF` and the
    `LIST`'s length word, so both are made writable;
  - `hash_set` writes the entries `BUF`, the `RAW` index and the `HASH`'s
    counts, so all three are made writable;
  - the census (step 0) records each path with the objects it writes.

  Readers resolve each part separately. A `LIST`'s copy may still name
  its flash `BUF`, and the `BUF`'s own alias bit decides where it is
  read.
- **A store into flash panics, in every build.** A `gc` setter given a
  flash offset fails the RAM arena's bounds check, or an explicit check
  where an accessor skips it, and panics. It never stores nothing
  silently.
  - On a board the panic path records it, and safe boot reports it
    (ADR 0018 D3).
  - Step 0's census names every path that must call `make_writable`
    first. GC-stress runs on the host, which maps a flash part (D1),
    look for the paths it missed.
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
- **No dirty bitmap for the boot set.** A flash object cannot hold a RAM
  reference except through its copy, and a copy is an ordinary RAM
  object.
  - ADR 0015 D7's seal and immortal bitmap go (D1).
  - **So do its store check and dirty bitmap, in step 1.** They live in
    the seal's array and test its threshold (`seal` and `seal_top`,
    `gc/src/heap.rs` 324, 1083, 1403), traced as roots by `trace_dirty`
    (`gc/src/seal.rs` 248) and `inc_shade_dirty` (`gc/src/incr.rs`
    303), and with no RAM
    boot prefix on any board, the host or the playground (D3: no
    fallback) they have nothing left to record. ADR 0020 agrees (its
    header): its D4 old-to-young barrier (M14) is new code behind
    `young` with its own bitmap, not D7's. Their removal is an
    unmeasured flash credit (D7).
- **Expected use:** `Test`'s `@saved` (its `LIST` and `BUF`), and a
  REPL redefinition of a builtin class's method, which aliases that
  class's method table. Step 0's census replaces this guess.

## D3. The section's CRC, the word-for-word test, no fallback

- **The firmware embeds the section's CRC.** The firmware build already
  runs the host tool (Consequences). The tool gives the firmware the
  CRC-32 of the exact section bytes it built for it, and the firmware
  embeds that CRC as a constant.
- **At boot** the VM compares the embedded CRC with the section entry's
  CRC in the blob (which the blob's payload CRC covers).
  - If they match, it maps the section, copies the state record and
    rebuilds the Rust-side tables (D1), and is ready.
  - If not, or if the blob has no section, the board refuses to start.
    It does this as it refuses a missing or mismatched prelude blob
    today, with a message naming the section's header ("boot section
    built for another firmware: ..."). The console prints it, and
    `--info` reports it.
- **What this catches.** A section from any other build does not match:
  a prelude region written separately (rp2, and ESP after D1), an older
  blob. The fingerprint of the first version, with its hand-bumped
  `BOOT_LAYOUT`, is dropped (Rejected). A missed bump would have let a
  stale section through.
- **The builder must come from the firmware's sources.** The CRC proves
  only that the blob is the one this firmware's build produced. Today
  the firmware build takes the host `microraku` by path
  (`MICRORAKU_BIN`, else the newest `target/*/microraku`) and only
  warns when it is older than the sources (`warn_if_stale`,
  `ports/rp2/build.rs` 479-500, `ports/esp/build.rs` 380-400). It also
  accepts a prebuilt blob (`MICRORAKU_PRELUDE=<file.mrpl>`). A stale
  builder would give a section whose CRC matches and whose layout does
  not: a memory-unsafe mapping. So:
  - the builder embeds a **source digest**: a hash, computed by its
    build script, of the sources the section's bytes depend on, and
    writes it into the section's header. The file set is named once,
    in a list both build scripts and the builder's read, not taken from
    `warn_if_stale`, whose list (`ports/rp2/build.rs` 481-492,
    `ports/esp/build.rs` 383-394) covers `crates/` only:
    - the crates `bytecode`, `parser`, `compiler`, `gc`, `hal`,
      `vm-core`, `builtins`, `prelude`, `port-host` (the builder) and
      `tether`, as `warn_if_stale` lists them;
    - `ports/common`: `port_common::prelude` (the blob format and its
      new entry kind) and `port_common::board`;
    - `ports/common/runtime` (`board-runtime`, the `boot-check` side of
      D3's test);
    - the board-definition crates the features come from:
      `ports/rp2/logic`, `ports/esp/logic`, and `ports/nrf/logic` from
      ADR 0022;
    - the host-only crates the builder links but the section does not
      depend on (`hal-fake`, `modules`, `pkg`, `dist`) are left out by
      name, with that reason, in the same list.

    A tier-0 test checks the list against `cargo metadata`'s path
    dependencies (dev ones included) of `port-host` and
    `board-runtime`: every one is either in the list or named as left
    out, so a new dependency cannot fall out of it;
  - the firmware's build script computes the same digest over the same
    files of its own tree and **fails** when the section's differs,
    naming the stale tool or blob. That covers a stale `MICRORAKU_BIN`
    and a prebuilt `MICRORAKU_PRELUDE` alike. `MICRORAKU_PRELUDE=none`
    (`cargo check` without a host build) still builds a firmware that
    refuses to start.
  - The digest is computed, not kept by hand: any source change makes
    the old tool fail the build, which is stricter than the layout
    needs and is what `warn_if_stale` already asks for. With it, no
    hand-kept constant is involved.
- **No fallback.** The first version built the heap in RAM on a class L
  mismatch. That needs the allocating install linked into every
  firmware, and the seal or a heap whose ~50 KB of boot objects every
  collection marks. That would be a second boot path with its own pause
  budgets. Both causes of a mismatch (a blob from another build, a
  broken build) need a reflash anyway, and the message says so.
- **A word-for-word test** proves the section is machine-independent:
  the host's compiler and layout give the bytes a board's would. It
  does not catch staleness, since both sides come from one commit: the
  CRC catches a blob from another build, and the source digest (above)
  a stale builder or a prebuilt blob.
  - The test builds with `boot-check` (D1) link the allocating
    install. They build the boot heap at run time, slide it as the tool
    does, and compare it with the host tool's section, state record
    included.
  - It runs on every lane that maps a section:
    - the M33, v6m, rv32imac and rv32imc lanes (`just test-qemu`);
    - Espressif QEMU's esp32c3 and esp32s3 lanes (`tools/test-qemu-esp`,
      in `just test-qemu` in `nix develop .#esp`). The S3's Xtensa
      firmware comes from a different compiler (esp 1.97,
      `-Zbuild-std`), so it gets its own lane, and the step's exit runs
      it with `MICRORAKU_REQUIRE_ESP=1`. Both lanes get the
      `boot-check` firmware from `tools/run-hw`'s own step (D1), since
      the overflow test skips on esp32c3;
    - the wasm port under node (`just test-wasm`);
    - the `mps2-an386` lane, when ADR 0022's M13a adds it (its step 3).
      Class M has no other path, so this lane matters most there. The
      run-time build does not fit the micro:bit's split: it needs the
      boot heap in use today, 60,560 B (`budgets.toml`, ADR 0015 step
      3's note on the v6m lane), and class M has 53,488 B of GC heap on
      the estimate (D7; 62,704 B at most, with a stack D6's rule rules
      out). So that lane runs the test in a separate `boot-check` build
      with the micro:bit's features and v7em code, whose run-time build
      uses a scratch arena in RAM the machine has beyond 128 KiB (ADR
      0022 D8). The test checks the compiler and the layout, which that
      build shares; the lane's `t/spec` run checks the split.
- **Safe boot** (ADR 0018 D3) and the program store are unaffected. The
  section is part of the prelude blob, not of the program slots.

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
  leaves and from step 1's figures.

## D5. Firmware features per board

Today a board picks a size profile (`standalone-repl` on or off, ADR
0014). This adds further features. Each is a cargo feature of `vm-core`
and `builtins`; **the prelude is the same on every board**.

| Feature | What it holds | Flash (from symbol sizes; step 3 measures builds) |
| --- | --- | --- |
| `num-math` | `sin`/`cos`/`exp`/`log` and their kernels. Not `pow`, which backs `**` (`ops.rs` 733, 788) | ~10-11 KB |
| `mmio` | `repr('MMIO')`, its natives, allow-list tables and messages (ADR 0011). The `MMIOREAD` and `MMIOWRITE` handlers stay in the loop, reduced to a cold error. Not `NCOERCE` and the native stores (below) | ~5.5 KB |
| `sprintf` | `sprintf`/`fmt` | 4,628 B |
| `standalone-repl` | the parser and compiler (exists) | 281,572 B (Pico 2: full 728,168 − tethered 446,596, measured) |

- **No feature changes the language** inside what a board has. Int
  stays 64-bit, Num stays `f64`, and `**` stays everywhere. A feature
  only removes routines. Which routines a board has is the maintainer's
  decision (Decisions 1), and PROFILE.md records it.
- **Stub natives.**
  - A routine whose feature is off stays in the native tables as a
    shared stub. It throws "`&sin` needs the firmware feature
    `num-math`, which this board does not have".
  - So every board keeps the same global names. `builtins::NAMES` stays
    one table, its slots stay fixed, `build_id` (a CRC of the global
    names, ADR 0019) stays the same, and a host built with every feature
    talks to every board.
  - The stub costs one table entry per name.
- **`mmio` is opcodes, not only natives.** MMIO access compiles to the
  `MMIOREAD` and `MMIOWRITE` opcodes (format 1.2, ADR 0011), which the
  RAM-placed loop handles. Stubs alone cannot guard them. Without
  `mmio`:
  - the board refuses a `?mmio` image at load and at install. This
    extends the existing chip check on the image's `?mmio` meta
    (`vm.rs`, ADR 0014 D7) with the feature bit;
  - the two handlers go to one cold error path with the stub's
    message, for an image that reaches them some other way.
- **`NCOERCE` is not part of `mmio`.** It shares format 1.2's opcode
  group (`op.rs` 391-397) but is the store coercion into every native
  container (`my int8 $x`, native attributes; `compiler/native.rs`
  `emit_ncoerce`; `t/spec/natives.raku`, `natives-stores.raku`). It
  stays on every board, with its code: `Vm::native_store`,
  `native_store_error` and `wrap_int`, which live in `vm_core::mmio`
  (744 + 48 = 792 B in the Pico 2's tethered ELF). The first figure,
  ~6.3 KB, was the sum of `vm_core::mmio`'s symbols (5,598 B),
  `interp::mmio_op` (256 B), `rp2_logic::mmio` (314 B) and the HAL's
  `mmio_read32`/`mmio_write32` (122 B): 6,290 B. Without the native
  stores it is 6,290 − 792 = 5,498 B, ≈ 5.5 KB. Step 0 rechecks it.
- **Board definitions name their features.** `HELLO` reports them as a
  bit set (a trailing field, as `max_ram_image` was added in ADR 0016
  D8), and the section's header (D3) names them.
- **Install and tethered compiles check what an image needs.** A static
  map from feature to names lets the install's trial link (which already
  refuses an unresolved global) and the host compiler say which feature
  a program needs. An image that calls a stubbed sub is refused at
  install with the stub's message.
- **Method calls are dynamic.** The host warns, best effort, from the
  static method tables when a program calls a method that only a missing
  feature defines. At run time the stub's message names the feature.
- **Tests that need a feature** get a `requires` tag. Every board
  definition that lacks the feature, and its variants (`-tethered`,
  `-psram`, the QEMU boards), needs entries for them in
  `t/hw/expected-skips.txt`. A missing entry fails tools/run-hw's
  runner check, as the PaperS3's tethered run showed (ADR 0018, step
  10).
  - In M12 no board lacks one: class L boards keep all three
    (Decisions 1). So M12 checks the tags on the host, with a build
    that has all three off (step 3).
  - The first entries come with the first board without a feature, the
    micro:bit (ADR 0022 step 3). From then on, a file that gains a tag
    gets entries for every such board in the same commit.

## D6. RAM knobs for small boards

- **Interpreter loop in flash.** It is in RAM (15,880 B of statics)
  because the RP2350's XIP cache made flash-resident dispatch slow
  (design.md, "Interpreter placement"; ADR 0006). On chips with fast
  internal flash, or where RAM is scarcer than speed, a board definition
  places it in flash. A knob, measured per board.
- **Rust-heap limits per board.** `max_ram_image` and `rust_heap_limit`
  are already fields of `port_common::board::ImageLimits`. Two things
  hold them to one value: `validate()` asserts
  `rust_heap_limit == RUST_HEAP_LIMIT` ("the host enforces
  RUST_HEAP_LIMIT"), and `check_rust_heap` subtracts one global
  `RUST_HEAP_IDLE`. The change:
  - `validate()` drops the equality.
  - The board definition gains its own idle figure, which
    `check_rust_heap` uses instead of `RUST_HEAP_IDLE`. Tier 1 and tier
    2 compare it with the measured `rust-heap-idle`, as they compare the
    global figure today.
  - **The host learns each board's limits.** Online, `HELLO` reports
    `max_ram_image` today and gains `rust_heap_limit`. Offline, the
    board definition named by `--compile --chip` (or the board's name)
    gives them. The tethered compile keeps an image within
    `max_ram_image` as today: it moves constant tables to run time
    (PROFILE.md, BEGIN). The limit is in `--info`.
  - **Spec runs** take the lane's limits: `MICRORAKU_RUST_HEAP_LIMIT`
    and `runners.toml`'s `rust_heap_limit` per lane.
    - In M12 (step 4) the host runs `t/spec` with class M's limits
      (`--rust-heap-limit` at class M's limit and `--heap-limit` at its
      GC-heap floor, a tier-0 run; `tools/run-host` reads the
      `requires` tag from step 3). Files that need more get a
      `requires` tag, and step 4's exit lists them. Their expected-skips
      entries come with the first class M board definition, the
      micro:bit's (ADR 0022 step 3), as for D5's tags.
    - From M13a the class M lane (ADR 0022 step 3) runs `t/spec` under
      the same limits on the micro:bit's split, with its 8 KiB image
      limit, which needs the micro:bit's board definition.
  - A class M board sets, for example, a 16 KiB limit, 8 KiB images and
    ~8 KB idle (caches capped).
- **These are resource limits, not language limits.** The GC heap's size
  already differs per board (the `gc-free` tags). The Rust-heap limit
  and the image size are the same kind of limit: they decide which
  programs fit, and a program that does not fit gets the out-of-memory
  or install message.
  - `MAX_NEST` is different. It decides what an operation on data the
    program already holds returns (formatting, `eqv` or `cmp` 64 deep),
    so a smaller depth would change results. That is why it stays global
    (Rejected).
  - PROFILE.md records the per-class figures in step 5, and the
    maintainer confirms them (Decisions 2).
- **Stack: sized, not cut.** The stack covers the recursion of
  formatting, `eqv`, `cmp` and flattening, bounded by `MAX_NEST` = 64
  (`ops.rs` 26).
  - **The rule:** a board's thread stack holds the deepest measured
    peak of its architecture's lane, what the board's own code adds
    above it, and the board's `stack_margin`, which the stack floor
    keeps free below the deepest checked frame
    (`board_runtime::stackfloor`). A board below the rule still works,
    but its programs near `MAX_NEST` get "Nesting too deep for the
    board's stack" sooner. That is a per-board language limit after
    all, so the board's expected skips list the files it hits.
  - Class L boards keep their stacks. One is already below the rule:
    the Pico's tethered split has a 20 KiB thread stack (`rp2-logic`
    `boards.rs` 286-290) against `stack-peak-v6m`'s 22,052 B, which the
    v6m lane measured on the Pico's full split (32 KiB). Whether
    `deep-data.raku` hits the floor there is unmeasured (no Pico has
    run tier 2 yet, and `t/hw/expected-skips.txt` has no such entry).
    M12 changes no class L stack, so the gap is recorded here and left
    to the Pico's first tier-2 run.
  - **Class M** (one budget with ADR 0022 D5). ADR 0022's `mps2-an386`
    lane (M13a, its step 3) measures `stack-peak-v7em`. The lane runs
    `ports/qemu`'s firmware, not `ports/nrf`, so until ADR 0022's step
    4 measures the board's own peak the extra term is
    `BOARD_STACK_EXTRA`, 7,211 B: the Pico 2's compile peak on hardware
    (42,544 B) less its QEMU lane's (35,333 B), `esp-logic` `boards.rs`
    354-358, used by its split check at 952. The margin is 2 KiB, as
    the Pico's (`rp2-logic` `boards.rs` 299).
    - ESTIMATE: v6m's 22,052 B scaled back by ADR 0014's +11.7% is
      ≈ 19,742 B; 19,742 + 7,211 + 2,048 = 29,001 B, so **29 KiB**,
      the figure D7's RAM budget uses.
    - 20 KiB is out on every recorded peak: rv32's
      16,244 + 9,259 = 25,503 B and the M33's run path (ADR 0014)
      14,008 + 9,259 = 23,267 B both exceed 20,480 B. 16 KiB leaves
      16,384 − 9,259 = 7,125 B for the VM, against a 14,008 B run path.
    - 29 KiB leaves class M's GC heap under its floor (D7). ADR 0022
      step 3 measures the peak; the fallback is ADR 0022's Decision 8.
  - The handler stack and the guard stay as they are.
- **Inline caches.** Each call site of every loaded image has a 12 B
  Rust-heap slot; the prelude's core image alone has 451 sites, 5,412 B.
  A board may cap them with one shared, direct-mapped method cache keyed
  by (class, name), 64-256 entries. It is a measured trade: hit rate and
  tier-1 instruction counts against the RAM saved.

## D7. Size classes

A board's class is the lowest class that either its RAM or its flash
puts it in. The bounds are contiguous:

| Class | RAM | Flash | Boards | This ADR |
| --- | --- | --- | --- | --- |
| L | ≥ 256 KB | ≥ 2 MB | Pico, Pico 2, ESP32-C3/C6/S3 | today. D1 gives them ~50 KB more GC heap (the v6m lane's Pico split: 77 KB free after boot becomes ~128 KB); D4 takes ~23 KB of flash |
| M | ≥ 128 KB | ≥ 512 KB | not class L: BBC micro:bit v2 (nRF52833: 128 KB, 512 KB), STM32F411 (128 KB, 512 KB), SAMD51 (192-256 KB, 512 KB-1 MB) | **the target:** firmware with its boot section within the pages ADR 0022 D4's flash plan leaves it, with that ADR's 8 KiB of headroom (with 24 KiB slots: 113 or 114 pages, 462,848 or 466,944 B, so a firmware of at most 454,656 or 458,752 B; below); GC heap ≥ 56 KiB after the fixed RAM on a 128 KB chip, **missed on the estimate** (53,488 B, below) |
| S | < 128 KB | < 512 KB | everything else: nRF52832 (64 KB RAM, 512 KB flash), RA4M1 (Uno R4: 32 KB, 256 KB), SAMD21 (32 KB, 256 KB) | out of reach (below) |

### Class M, ESTIMATE

- **Flash:**
  - today's 446.6 KB;
  - plus the boot section, ~51.1 KB, and its state record, 2-3 KB;
  - minus D4, ~23 KB;
  - minus `num-math`, `mmio` and `sprintf` where a board drops them,
    ~21 KB (10-11 + 5.5 + 4.6 = 20.1-21.1 KB, D5; taken as 21).

  That comes to 446.6 + 51.1 + 2 − 23 − 21 = 455.7 KB up to
  446.6 + 51.1 + 3 − 23 − 21 = 456.7 KB, **about 5-6 KB over** 110
  pages (450,560 B) before any new code. The first version said
  ≈ 452 KB, "at the target", and the second review ≈ 454-456 KB: both
  were mis-added.
  - **New code, not yet counted:** the accessors' flash cold path and
    alias resolve, `make_writable` and the alias table, the stub table,
    the feature check. ESTIMATE +4-8 KB on Thumb, so ≈ 459.7-464.7 KB,
    **about 460-465 KB**. For scale, ADR 0016's image branch in
    `kind_of` cost +2,456 B.
  - **Credits, not yet measured:** what a firmware no longer links
    (the allocating install, D1; the seal with ADR 0015 D7's store
    check and dirty bitmap, D2: ADR 0015 step 3 raised `vm_bytes_max`
    by 13,976 B for all of it, the inlined store check, the seal and
    its bitmaps, the dirty trace and the immortal exemptions, per
    `budgets.toml`'s note, which bounds this credit from above; the
    tethered firmware's share is not measured), no embassy-usb or USB descriptors on
    the micro:bit, and step 0's string duplicates. The nRF port's own
    code (embassy-nrf instead of embassy-rp) moves the figure either
    way.
  - **Against ADR 0022 D4's rule** (the largest slot size that leaves
    the firmware 8 KiB of headroom, fixed from the first linked
    firmware), on this estimate:
    - 28 KiB slots allow 458,752 − 8,192 = 450,560 B (no crash-log
      page) or 454,656 − 8,192 = 446,464 B: 9-14 KB short
      (459,700 − 450,560 = 9,140 B up to 464,700 − 450,560 =
      14,140 B), 13-18 KB with the crash-log page. Out.
    - 24 KiB slots allow 466,944 − 8,192 = 458,752 B (no crash-log
      page) or 462,848 − 8,192 = 454,656 B: ≈ 1-6 KB short
      (459,700 − 458,752 = 948 B up to 464,700 − 458,752 = 5,948 B),
      or ≈ 5-10 KB short with the crash-log page.
    - So **no slot size of 24 KiB or more meets the rule on the
      estimate.** 24 KiB slots need the credits above to bring the
      firmware down by those 1-6 KB (5-10 KB with the crash-log page).
      Otherwise ADR 0022's step 2 stops for the maintainer's choice
      among its levers: smaller slots (20 KiB slots allow
      475,136 − 8,192 = 466,944 B or 471,040 − 8,192 = 462,848 B,
      16 KiB slots 483,328 − 8,192 = 475,136 B or
      479,232 − 8,192 = 471,040 B),
      `Test` out of the prelude, more dropped features, or less
      headroom.
  - Step 1 bounds the new code (its exit), step 3 measures the
    features, and ADR 0022's step 2 decides from the first linked
    `ports/nrf` firmware.
  - `Test` out of the prelude remains Rejected for now (below); it is
    one of ADR 0022 D4's levers if the slots do not meet the rule.
- **Fixed RAM,** one budget with ADR 0022 D5, in bytes:
  - statics without the RAM loop: the Pico's 25,764 − 15,880 = 9,884,
    taken as 10,000;
  - thread stack: 29,696 (29 KiB), D6's rule on the estimate;
  - handler stack 4,096, guard 1,024;
  - Rust heap: an 8 KiB idle (the board's own figure, caches capped)
    + a 16 KiB limit + 8 KiB images = 32,768.

  That is 77,584 B, leaving 131,072 − 77,584 = **53,488 B of GC heap**
  on a 128 KB chip. Boot keeps under 1 KB of it in use (the emergency
  reserve, D1). **That is 3,856 B under class M's floor of 56 KiB
  (57,344 B): on the estimate the floor does not hold.**
  - The floor holds with a stack of at most 25 KiB (57,584 B), so with
    D6's rule only if the measured `stack-peak-v7em` is at most
    25,600 − 7,211 − 2,048 = 16,341 B. rv32's 16,244 B would pass; the
    scaled v6m estimate, 19,742 B, would not.
  - ADR 0022 step 3 measures the peak and the idle figure. If they
    confirm the shortfall, it stops for ADR 0022's Decision 8: a lower
    floor, a smaller Rust-heap or image limit (a 12 KiB limit alone
    gives 57,584 B), a smaller stack (per-board "Nesting too deep",
    D6), or the floor held provisionally until the board's own stack
    term is measured.
  - Other limits cost more: with the global idle figure (12,973 B)
    instead of 8,192 B, 4,781 B less (48,707 B); with today's 32 KiB
    limit, 16,384 B less (37,104 B).
  - The earlier ≈ 62 KB (and ≈ 66 KB with a 16 KiB stack) assumed a
    20 KiB stack, which the rule rules out (D6).
- **Without D1 a class M board does not boot.** The micro:bit v2 today
  would have statics ~26 KB + stacks 25 KiB + the contract's ≈ 61 KB of
  Rust heap: 112 KB, before a ~60 KB boot GC heap.

### The class M boards

- **Tier 2: the user's BBC micro:bit v2** (nRF52833, Cortex-M4F, 128 KB
  RAM, 512 KB flash), with its own port: ADR 0022.
- **Tier 1: the same split on QEMU.** ADR 0022's ARMv7E-M lane (M13a,
  its step 3) runs on `mps2-an386` (Cortex-M4) with the micro:bit's RAM
  split and flash limit, tethered-only. Its `[ram]`, `[flash]` and `[qemu]` budgets keep
  class M true as the code grows, and it measures class M's stack peak
  (D6).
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

Every step waits for the maintainer's go-ahead for M12 (Status).

0. **Measure, from symbols and probes** (no feature builds yet):
   - each D5 feature's symbols, and what `pow` and the Num formatter
     keep;
   - strings shared between the prelude images and with
     `builtins::NAMES`;
   - the write census of the boot set, by path and by object written, on
     the host, the board REPL and the tether;
   - the Rust heap's idle breakdown on the Pico 2, as the base of the
     per-board idle figure.

   Exit: D5's table and D6's figures measured, and D2's list of
   `make_writable` callers complete, with the objects each one writes.
1. **D1-D3, on every board.**
   - The install refactor (tables without allocation).
   - The builder, the section with its state record and allocation
     table, the blob's third entry kind, the embedded CRC and the
     builder's source digest (D3), `make_writable`, the panicking flash
     store, the host's mapped section, the `boot-check` feature (D1).
   - The seal goes, with ADR 0015 D7's store check and dirty bitmap
     (D2).
   - On ESP boards, the blob moves to `mr_prelude`. `tools/run-hw`, the
     QEMU merged images, docs/board.md, and M10's `xtask release`
     (its manifest's `regions`) and `microraku flash` write it (D1).
   - Exit:
     - `pico2_gc_free_after_boot_min` rises by ≥ 48 KB, and so do
       `heap-free-boot-v6m_min`, `esp32c3_qemu_gc_free_after_boot_min`
       and `esp32s3_qemu_gc_free_after_boot_min`;
     - `t/hw/expected-skips.txt` is updated for the `gc-free` tags that
       boards now pass;
     - every ESP app image fits its partition (`tools/build-esp -q` in
       `just check`; the S3 lines with `MICRORAKU_REQUIRE_ESP=1` in
       `nix develop .#esp`), and every blob fits its 128 KiB region;
     - `microraku_pico2_tethered_bytes` grows by no more than the
       section, the state record and 6 KB of new code. The figure is
       recorded as step 2's baseline;
     - tier-1 instruction counts within +1% on the whole suite;
     - a method-call-heavy program on a Pico 2 and on an ESP board (the
       PaperS3; a C6 or C3 when one is attached) is no more than 5%
       slower in wall time (ESTIMATE threshold). Otherwise the open
       question's lever applies;
     - boot time measured;
     - the word-for-word test passes on every lane D3 names that exists
       by then (`just test-qemu`, also in the esp shell with
       `MICRORAKU_REQUIRE_ESP=1`, the Espressif lanes through
       `tools/run-hw`'s own `boot-check` step, D1, and `just
       test-wasm`);
     - a blob from another build is refused with the message, on tier
       1; a stale `MICRORAKU_BIN` or a prebuilt blob from other sources
       fails the firmware build (D3);
     - GC-stress passes on the host with the flash part mapped;
       `t/spec/gc.raku` is updated (D1).
2. **D4,** after the pre-M10 size pass.
   - Exit:
     - `microraku_pico2_tethered_bytes` falls by ≥ 20 KB from step 1's
       recorded figure;
     - the `f64` corpora and random tests pass against core's parser;
     - the transcripts and difftests pass unchanged.
3. **D5:** the features with stub natives, the `mmio` refusal and cold
   `MMIOREAD`/`MMIOWRITE` path (`NCOERCE` untouched), `HELLO`, the
   install check, the compile-time warning, board definitions.
   - Exit: each feature's flash measured by a build; a host build with
     all three off (`port-host` without them, run on tier 0 by
     `tools/run-host`, which learns the `requires` tag here) passes
     every `t/spec` file that does not need a missing feature, and
     those files carry a `requires` tag. No board lacks a feature in
     M12, so no expected-skips entries are due yet; the first are the
     micro:bit's, in ADR 0022 step 3 (D5).
4. **D6 and D7:** the knobs, the Rust-heap fields and per-board idle
   figure, the host's per-board limits (D6).
   - **M12 does not need the class M lane.** That lane, the
     `mps2-an386` lane, is ADR 0022's M13a step 3, and M13 starts after
     M12. So everything that needs it moves to M13a step 3: class M's
     `[ram]`, `[flash]` and `[qemu]` budgets, `t/spec` on the lane under
     class M's limits, the word-for-word test there (D3, on its own
     `boot-check` build), and class M's stack, idle figure and GC-heap
     floor, sized from the lane's measured peaks (D6, D7), with ADR
     0022's Decision 8 when they do not fit. M12 does not build the
     lane.
   - Exit: `validate()` accepts per-board limits; `check_rust_heap` uses
     each board's idle figure; the host takes a board's limits from
     `HELLO` and from the board definition; on tier 0 the host runs
     `t/spec` under class M's Rust-heap limit and GC-heap floor (D6),
     and the files that need more are listed with their `requires`
     tags (their expected-skips entries come with the micro:bit's
     board definition, ADR 0022 step 3).
5. **Docs:**
   - design.md: flash layout, GC;
   - PROFILE.md: features per board, the per-class limits;
   - docs/board.md: the ESP flashing steps with `mr_prelude`;
   - amendments to ADR 0003, 0007, 0010, 0014, 0015, 0018 and 0019
     (the header's list).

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
- **Growing the prelude region to 192 KiB** (the first version). By its
  own figures, the blob fits 128 KiB. `ESP_4MB` is `RP2350`, so growing
  it would move every 4 MB ESP board's `mr_prelude` and littlefs rows,
  their boot-time partition-table check and the Picos' littlefs start.
  It would break `ESP_S3_8MB`'s test, which asserts the same program
  partition as `ESP_4MB`. Boards released by M10 would need a
  migration. If a measured blob ever outgrows 128 KiB, the region grows
  in an ADR of its own, which first splits `ESP_4MB` from `RP2350`.
- **The section inside the ESP app image, with D4 first on the 4 MiB
  boards.** The C6 would keep 40 + 23 − 51 = 12 KB of its partition,
  less the state record (2-3 KB) and the new code (4-8 KB on Thumb,
  ≈ 4.8-9.5 KB on RV32, whose code is ~19% larger): from
  12 − 3 − 9.5 = −0.5 KB to 12 − 2 − 4.8 = 5.2 KB, so ≈ 0-5 KB. That is one ESP-only ordering, and the
  next growth overflows it again.
- **A hand-bumped layout constant** (`BOOT_LAYOUT`, the first version).
  Its safety depended on every layout change bumping it, and the
  word-for-word test cannot see a missed bump. The embedded section CRC
  (D3) needs no such rule.
- **A fallback that builds the heap in RAM** (the first version). See
  D3.
- **Setters that ignore a store into flash in release builds** (the
  first version). A path that the census missed would lose writes
  silently on boards. D2 panics instead.
- **Removing names per feature** (a filtered `NAMES` and `build_id` per
  feature set). Every feature set would need its own names table and
  host build. The stubs cost less.
- **`Test` out of the lean preludes, for now.**
  - Tethered images load into the Rust heap, so every run with `use
    Test` would need ~13 KB there, more than a class M board's
    `max_ram_image`, and the `t/spec` subset could not run.
  - The host's `prelude_crc` would differ per profile, and `--compile
    --chip` offline does not know the profile.
  - It returns only if class M's flash target needs it beyond the slots'
    contingency, with images run from flash.
- **A smaller recursion depth per board:** `MAX_NEST` is a language
  limit, the same on every board (D6, which says why the Rust-heap
  limits are not).
- **Variable-length instructions.** The instructions are half the
  prelude (32 KB), but decoding costs on every instruction, and a
  rewrite of the verifier and the interpreter is out of proportion.
  Revisit with tier-1 counts if class S is ever attempted.
- **Creating builtin classes on first use.** It saves only the classes
  a program does not touch, and D1 makes all of them free in RAM.

## Consequences

- **All boards gain ~50 KB of GC heap** and start faster. On the v6m
  lane's Pico split, 77 KB free after boot becomes ~128 KB; on the Pico
  2, 262 KB becomes ~310 KB; on the PaperS3, 152 KB becomes ~200 KB.
- **Reads of boot objects take the flash path,** which step 1 measures.
  RAM reads are unchanged.
- **The firmware build gains a host step.** Every firmware embeds the
  CRC of a boot section generated by a VM built with its features. A
  blob from another build is refused at boot on every board (D3).
- **ESP boards are flashed in two parts,** the app image and the
  `mr_prelude` partition (or one merged image). A Pico's ELF already
  carries both, with the prelude linked at its flash address (docs/
  board.md), but an ESP app image holds only the app partition. Every
  ESP app image shrinks by ≈ 65 KB.
- **Flash grows by the boot section** (~51 KB) and its state record
  before D4's and D5's cuts. No flash plan changes: the prelude region
  stays 128 KiB.
- **Board definitions grow** a size class, a feature set, the Rust-heap
  limits and an idle figure, and `HELLO` grows two fields.
- **Class S is documented as out of reach,** with the numbers a smaller
  profile would start from.

## Open questions

- Whether flash-resident class reads are slower than today's RAM reads
  behind the flash caches: the RP2350's XIP cache, and the ESP chips'
  caches, through which they also run builtins code. The C3's cache is
  16 KB (UNVERIFIED), and the S3 shares its cache with PSRAM in
  `gc-psram` builds. Tier 1's instruction counts cannot see cache
  misses, so step 1's hardware threshold decides. If a board misses it,
  the lever is to copy the class method tables into RAM at boot on that
  board: a partial D1 option 2, a few KB of RAM.
- Whether one boot section per board definition, or one per chip and
  feature set, is the right granularity for the release builds (ADR
  0019). With D3's exact CRC, two firmwares can share a section only if
  its bytes are equal.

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
| c0 H2: copy-on-write inside setters that cannot fail | high | `Vm::make_writable` at a fallible boundary; the setters assert (D2; the second review makes them panic in every build) |
| c0 H3: writes into boot objects were never fully counted | high | the Context corrected; a write census in step 0 |
| c1 H1: the boot section's ~51 KB of flash is omitted, and it overflows the Pico's prelude region | high | counted in D7 and the Consequences; the region grows to 192 KiB (withdrawn by the second review: it fits 128 KiB) |
| c1 H2: the Rust-heap contract and the handler stack are missing from class M's RAM | high | D6's per-board Rust-heap limits, enforced by the host; class M re-estimated and re-bounded to 128 KB |
| c0 M1: flash below the arena puts a compare on every read | medium | flash above the arena at `ROM_BASE`; `reg()` (D1) |
| c0 M2: `grow`, `free` and the emergency reserve | medium | D1's rules |
| c0 M3: what the builder may snapshot; Cheney is not address order | medium | the refused kinds, the untraced-word check, sliding |
| c0 M4: the Rust-side boot state list; tables that cannot be stored | medium | D1's table; the install refactor in step 1 |
| c0 M5: the fingerprint misses layout changes | medium | `BOOT_LAYOUT` and the word-for-word tier-1 test (replaced by the second review: the section's CRC) |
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

### Second review (PR #1, 2026-12-04)

The review of PR #1 checked the ADR against the code on a main that had
gained the S3 firmware (`ESP_S3_8MB`, Espressif's Xtensa toolchain and
QEMU lanes) and the S3 on silicon. Each finding was re-checked against
the code before the change.

| Finding | Severity | Change |
| --- | --- | --- |
| adr0021-esp-app-partition, INT-1: the section overflows the C6's and C3s' 983,040 B app partition in step 1 | major | the section is an entry of the prelude blob, and on ESP the blob moves to the reserved `mr_prelude` partition (D1; amends ADR 0018 D6); step 1's exit has every ESP app image's fit; "D4 first on ESP" Rejected |
| adr0021-prelude-region-192k, INT-7: the blob fits 128 KiB, and growing `RP2350` moves `ESP_4MB`'s partitions | major | the region stays 128 KiB with a fit check (D1); the growth Rejected, with what it would move; no flash plan changes |
| adr0021-boot-layout-not-caught: the word-for-word test cannot catch a missed `BOOT_LAYOUT` bump | major | the firmware embeds the exact section's CRC (D3); `BOOT_LAYOUT` dropped (Rejected); the test's claim narrowed to machine independence |
| adr0021-release-noop-setters: release setters lose missed writes silently; the rule must be per object | major | a store into flash panics in every build; `make_writable` per object written (`LIST`/`BUF`, `HASH`/entries/`RAW`), readers resolve each part (D2); the census records objects |
| adr0021-fallback-vs-seal: the fallback either keeps the seal or breaks the pause budgets | major | no fallback on any board (D3); the seal goes; the store check is left to ADR 0020 D4 (D2) |
| adr0021-rust-heap-limits: `validate()`'s equality, the global idle, the host's offline limits, the `MAX_NEST` rationale | major | D6 restated: the equality lifted, a per-board idle figure, `HELLO` and the board definition give the host the limits, spec runs per lane, step 4's exit; resource vs language limit explained; class M RAM recomputed |
| adr0021-classM-flash-arith: ≈ 452 KB is mis-added and leaves out new code | major | ≈ 454-456 KB before code, ESTIMATE +4-8 KB of code; the slots' contingency made the plan; step 1 bounds the code; step 2's baseline is step 1's figure |
| adr0021-user-decision: Accepted although it decides the maintainer's choices | major | Status: the work waits for the maintainer's go-ahead; "Decisions for the maintainer" added |
| adr0021-wordforword-lanes, INT-3 (this ADR's part): the test skips v6m, Xtensa, wasm and an386 | minor | the test runs on every lane that maps a section, Xtensa on its own Espressif QEMU lane with `MICRORAKU_REQUIRE_ESP=1`; step 1 raises the ESP QEMU lanes' free-heap budgets |
| adr0021-gc-raku: counting flash in `heap-live` breaks two other `gc.raku` checks | minor | `heap-live` stays RAM-only; `gc.raku`'s check becomes `0 < heap-sealed` in step 1 (D1) |
| adr0021-stack-16k: 16 KiB leaves no margin; no M4F peak | minor | class M's stack is ESTIMATE 20 KiB until the an386 lane measures it with `stack_margin`; class L stacks unchanged (D6, D7). Superseded in round 3: 29 KiB by D6's rule on the estimate |
| adr0021-mmio-not-natives: MMIO is opcodes, not only natives | minor | without `mmio` a `?mmio` image is refused at load and install, and the opcodes get a cold error (D5) |
| adr0021-section-format: the Rust-side state has no source in the section | minor | the section's state record, under its CRC and the word-for-word test (D1) |
| adr0021-context-figures: 77,472 B is the v6m lane, 12,973 B the contract constant | minor | the Context's figures relabelled, with the measured idle, rp2040js's tethered figure and the S3's |
| adr0021-class-bounds: gaps between the classes; the nRF52832 against its row | minor | lowest class by either resource, contiguous bounds; boards re-checked (D7) |
| adr0021-cache-open-question: ESP caches; no hardware threshold | minor | the open question names the ESP caches and a lever; step 1 has a ≤ 5% hardware threshold on a Pico 2 and an ESP board |
| INT-9 (this ADR's part): new `requires` tags need expected skips for every board | minor | D5 and steps 1 and 3 update `t/hw/expected-skips.txt` for every board definition and variant (narrowed in round 3: no board lacks a feature in M12, so the first entries are the micro:bit's) |
| r3: class M's thread stack contradicts ADR 0022 (D6's "ESTIMATE 20 KiB" and "16 KiB if it leaves room", D7's ≈ 69 KB fixed and ≈ 62/66 KB of GC heap) | major | one budget with ADR 0022 D5. D6 states the rule (lane peak + extra term + `stack_margin`), with `BOARD_STACK_EXTRA` = 7,211 B (42,544 − 35,333, `esp-logic` `boards.rs` 354-358, 952) and the Pico's 2 KiB margin (`rp2-logic` `boards.rs` 299) checked: 19,742 + 7,211 + 2,048 = 29,001 B, so 29 KiB; 20 KiB is out (rv32 25,503 B, M33 run path 23,267 B), 16 KiB leaves 7,125 B. D7's fixed RAM in bytes: 10,000 + 29,696 + 4,096 + 1,024 + 32,768 = 77,584 B, GC heap 53,488 B, **3,856 B under the 56 KiB floor**; the floor holds only with a peak ≤ 16,341 B; ADR 0022 step 3 measures and its Decision 8 is the fallback. The table's class M row, Decisions 2 and step 4 say so; the 16 KiB and ≈ 62/66 KB figures dropped |
| r3: the word-for-word test on the class M lane does not fit its RAM | major | D3: the run-time build needs today's 60,560 B boot heap in use, against 53,488 B (62,704 B at most); the an386 lane runs the test in a separate `boot-check` build with a scratch arena beyond the 128 KiB (ADR 0022 D8); step 4 says so |
| r3 (unresolved from round 2): the allocating install vs the Espressif QEMU lanes | minor | checked: `tools/run-hw` 2101-2105 skips test 10 on `esp32c3-qemu` (`overflow_guard()` is `None`, `esp-logic` `boards.rs` 1214), so the overflow test never flashes the `test-commands` firmware there. D1: run-hw gains a `boot-check` step of its own, wherever it can flash (a runner, or `tools/test-qemu-esp`'s flash hook), sharing one flash with test 10 where both run; D3 and step 1's exit name it |
| r3: the source digest's file set reused `warn_if_stale`'s `crates/`-only list | minor | D3 names the set: `warn_if_stale`'s ten crates, `ports/common` (the blob format, `board`), `ports/common/runtime`, and the board-definition crates (`rp2-logic`, `esp-logic`, `nrf-logic`), in one list both sides read, checked on tier 0 against `cargo metadata` |
| r3: who builds the section, `xtask boot-image` or the firmware build's `microraku` | minor | D1: the host `microraku`'s `--compile-prelude --blob` (`ports/rp2/build.rs` 35-48), which the firmware build already runs, gains the features and writes the section; an `xtask` command would only wrap it |
| r3: "the CRC does that" (staleness) | minor | D3: the CRC catches a blob from another build, the source digest a stale builder or prebuilt blob |
| r3: D6's stack rule already broken by the Pico's tethered split | minor | D6: the rule restated, a board below it gets an earlier "Nesting too deep"; the Pico tethered (20 KiB against `stack-peak-v6m` 22,052 B, `rp2-logic` `boards.rs` 286-290) named as below it, unmeasured on silicon, left to its first tier-2 run |
| r3: step 3's "a board with all three off" and step 4's class M expected skips name no board in M12 | minor | step 3: a host build with all three off, run by `tools/run-host` on tier 0; D5, D6, steps 3 and 4: the expected-skips entries come with the micro:bit's board definition (ADR 0022 step 3) |
| r3: +13,976 B credited to the store check alone | minor | D7: it was ADR 0015 step 3's whole `vm_bytes_max` increase (the store check, the seal and bitmaps, the dirty trace, the immortal exemptions), an upper bound on the credit; the tethered firmware's share unmeasured |
| r3: D7's class M row joined page sizes and headroom limits with "so" | minor | 113 or 114 pages (462,848 or 466,944 B), so a firmware of at most 454,656 or 458,752 B; D7's levers gain 16 KiB slots, as ADR 0022 D4 |
| r3: `inc_shade_dirty` placed in `seal.rs` | nit | D2: `seal` and `seal_top` in `gc/src/heap.rs`, `trace_dirty` in `seal.rs`, `inc_shade_dirty` in `incr.rs` |
| r3: severity "important" in the round-2 table | nit | "major", as in the other tables |

### Second review, round 2

The round-1 fixes were checked again against the code (`op.rs`,
`compiler/native.rs`, the firmware build scripts, `gc/src/seal.rs`,
`tools/test-qemu-esp`, esp-logic's `boards.rs`, `layout.rs`) and the
Pico 2's tethered ELF's symbol sizes.

| Finding | Severity | Change |
| --- | --- | --- |
| adr0021-mmio-not-natives (unresolved): `NCOERCE` is the store coercion into every native container, not an MMIO opcode | major | only `MMIOREAD` and `MMIOWRITE` (and the `?mmio` refusal) belong to `mmio`; `NCOERCE` and its 792 B of native-store code stay on every board; `mmio` re-estimated from 6,290 B to 5,498 B (≈ 5.5 KB), D5's total ~20-21 KB (D5, step 3) |
| the embedded CRC does not catch a stale host tool or a prebuilt blob | major | the builder writes a source digest into the section's header, and the firmware's build fails when its own tree's digest differs (D3); step 1's exit checks it |
| M12/M13 circularity, wrong step reference (also INT, milestones) | minor | **M12 does not build the class M lane.** Class M's budgets, `t/spec` on the lane, the word-for-word test there and the stack and idle sizing move to ADR 0022's M13a step 3 (not step 1); M12's step 4 exits on tier 0, with the host running `t/spec` under class M's limits (D6, D7, step 4) |
| class M flash sum still mis-added; the slot conclusion | minor | 446.6 + 51.1 + 2..3 − 23 − 21 = 455.7-456.7 KB, about 5-6 KB over 110 pages; ≈ 460-465 KB with the new code. Under ADR 0022 D4's 8 KiB headroom rule no slot size of 24 KiB or more meets the estimate: 24 KiB slots only if the unmeasured credits make up 1-6 KB (5-10 KB with the crash-log page), otherwise D4's levers, the maintainer's choice (D7) |
| "the firmware's 110 pages" in D1 and D7 | minor | the pages follow from ADR 0022 D4's slot size (D1, D7's table) |
| the allocating install vs the ESP QEMU and wasm lanes | minor | a test-only `boot-check` feature of `board-runtime`, on with `test-commands`, linked by the QEMU test firmware, the `test-commands` firmware run-hw flashes (also on Espressif QEMU) and a test build of `ports/wasm` (D1, D3); corrected in round 3: run-hw flashes it in a step of its own, since its overflow test skips on `esp32c3-qemu` |
| amendments: ADR 0010 and ADR 0019 missing; M10's release and `flash` tools (also INT) | nit | the header and step 5 list ADR 0010 and ADR 0019 D2, D5, D10; D1 and step 1 name `xtask release` and `microraku flash`, the S3's `0x30_2000` included |
| the "section in the ESP app image" arithmetic | nit | 40 + 23 − 51 = 12 KB, less 2-3 KB and 4.8-9.5 KB of RV32 code: ≈ 0-5 KB (Rejected) |
| ADR 0015 D7's store check after M12 (listed under ADR 0020) | minor | decided here, as ADR 0020's header says: it and the dirty bitmap go with the seal in step 1; ADR 0020 D4 brings its own bitmap; their removal is an unmeasured flash credit (D2, D7) |
| class M stack rule leaves out the board code's share (listed under ADR 0022) | minor | the stack holds the lane's peak, the board code's share above it (as esp-logic's `BOARD_STACK_EXTRA`) and `stack_margin` (D6) |
