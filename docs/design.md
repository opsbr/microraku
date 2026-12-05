# MicroRaku design doc (draft)

Dec 1, 2026 · @Ryosuke Iwanaga

## Goals and scope

MicroRaku is a Raku-subset implementation whose VM runs on microcontrollers such as the Raspberry Pi Pico 2 (RP2350). Like PicoRuby and MicroPython, programs run on the board itself and can be driven interactively from a REPL.

- **Positioning**: not a "Raku implementation" that passes all of roast, but a Raku-family subset with a defined profile (like mruby vs. Ruby). The README says so up front.
- **Differentiators**: Raku's `react` / `whenever` wired directly to interrupts and timers, and native types plus `repr` for describing peripheral register maps (MMIO).
- **Prior art**: Raku++'s `--target=arduino` / `--target=microbit` transpile to C++, so no Raku runtime lives on the board. MicroRaku runs a VM on the board, with a REPL and code reloading without reflashing firmware.

**Non-goals**

- Passing all of roast, NFG strings, slangs and macros, compatibility with the Rakudo module ecosystem
- A JIT
- RP2040 (264 KB SRAM) support at first: the RP2350 came first, and the RP2040 joins it in M6, after M5 Packages (ADR 0014: `ports/rp2` serves both chips)

## Architecture

The compiler and the VM are separate, and both are Rust crates shared by the host and the board. The bytecode format (`bytecode` crate) is the contract between them.

&#91;embedded content: Architecture · host and board\]

At first, bytecode compiled on the host is sent to the board over USB. Later, the same compiler crate runs on the board, so the REPL works standalone (M4, ADR 0012).

- **Read-only, position-independent bytecode**: bytecode, constants and the prelude execute in place from flash (XIP). Anything mutable (inline caches, dispatch caches, globals) lives in RAM side tables keyed by code offset.
- **Flash layout**: a raw program partition holds XIP-able bytecode images (the prelude and the user's installed program), written contiguously and aligned. littlefs holds files and modules; they are loaded into RAM, or copied into the program partition on install, before they run. REPL input always lives in RAM.
- **Power-loss-safe install**: a new image is written to a spare slot, verified, and only then made current by flipping a header. A failed or interrupted install leaves the old program running.
- **Load-time verification**: every image, whether from flash, USB or (later) Wi-Fi, passes a verifier before it runs: format version, checksum, and register, jump-target and constant indices in range. The interpreter's unsafe code may then assume a valid image.
- **Tethered REPL**: until the compiler fits on the board, the host compiles each input line and sends the bytecode. The goal is MicroPython-like REPL ergonomics. From M4 the compiler also runs on the board and the plain serial console is a standalone REPL (ADR 0012, `docs/board.md`): same transcript as the host REPL (`t/repl`), 320 KiB GC heap, 128 KiB Rust heap and a ~48 KiB stack on the M33 boards, `max_depth` 32, out of memory or stack while compiling an error rather than a reset; the tethered tool remains the way to run files, install programs and compile inputs larger than the board's RAM allows.
- **First target**: Pico 2 (RP2350, 520 KB SRAM, 4 MB flash).

## Language profile

The supported scope is pinned as the "Pico profile" in `PROFILE.md`, and only tests inside the profile are expected to pass. Changing the boundary needs an ADR.

| Status | Feature | Approach |
| --- | --- | --- |
| In | sub, blocks, closures, pointy blocks | As in Raku |
| In | class, attributes, methods, roles | Roles flattened at compile time |
| In | multi dispatch | Resolved at compile time where types are known |
| In | Native types (int8–uint32, num32/num64) | The main tool for MCU code; wraparound semantics |
| In | Array, Hash, Map, Pair, Range, given/when, junctions, hyper operators | Simplified smartmatch; a Map is an immutable Hash (ADR 0016) |
| In | try/CATCH, string interpolation | — |
| In | Failure (soft failures such as `"abc".Int`), X:: exceptions | Failures throw when sunk, as in Raku; only the exception classes the profile needs |
| In | gather/take, start/await, react/whenever | All built on one coroutine mechanism |
| In | Modules: `use`/`need`/`import`, `unit module`, `our`, `is export` with tags | The host compiler finds modules (`use lib`, `-I`, the project's `lib/`, `microraku.lock` packages) and links the program and its modules into one image (ADR 0013) |
| Simplified | Int | 31-bit small int; bignum is a build option. Without bignum, overflow throws an exception and never wraps silently |
| Simplified | Num | double on every board; there is no float32 build (`vm-core`'s `num32` feature only refuses mismatching images). On the RP2040 the boot ROM does double add/sub/mul/div and flushes subnormals to zero (ADR 0014; f32 would make a Num op only 1-4% faster, an ESTIMATE, and save no GC heap) |
| Simplified | Str | UTF-8, codepoint-level (no NFG); `.chars` counts codepoints |
| Simplified | Regexes, grammars | Compiled to matcher bytecode by the compiler crate, the same on the host and on the board (ADR 0012: no board-only dialect; regexes estimated at +10-20 KB of board flash, grammars not estimated yet); the VM carries only a small matcher. Not implemented yet: a regex literal is a compile error on both |
| Simplified | BEGIN, constant | Evaluated at compile time through the compiler's `Evaluator` trait (see VM and runtime); values the image cannot hold yet are computed once more at run time; Rakudo's sigil coercions (ADR 0016) |
| Simplified | Unicode properties | ASCII and Latin-1 only |
| Simplified | Module loading | Mainlines run when the program starts; `use lib` takes literals and maps names to files; on the board's REPL `use` finds only linked modules (ADR 0013) |
| Later | Rat, FatRat | Optional module |
| Later | EVAL on the board | The compiler runs on the board from M4 (ADR 0012); EVAL itself is later |
| Later | `require`, `sub EXPORT`, modules stored on the board | ADR 0013 |
| Out | Slangs, macros, full MOP introspection | — |

## VM and runtime

The VM is register-based (in the style of Lua and mruby). Bytecode is read-only and runs from flash; RAM holds only the heap, stacks and side tables.

**Value representation**

- Every value is a 32-bit tagged word: a 31-bit small int, a heap reference, an image reference, or an immediate (Nil, True/False). Tags live in the low bits; the exact scheme goes in an ADR.
- Heap references are 32-bit offsets from the heap base, not machine pointers. The 64-bit host and the 32-bit board therefore use the identical representation, and heap dumps are position-independent, which helps debugging and snapshot comparison.
- Image references (an image id plus an offset) point into a loaded bytecode image, in flash or RAM. String literals, constants and code are used in place without copying them to the heap, and the GC skips image references. Constant tables (the Lists, Maps and Pairs that `constant` initialisers compute at compile time, format 1.3) are image values too: a reference with the C bit (container) and, when itemized, the I bit; the VM reads them through the same list, hash and pair accessors as heap containers and refuses every write to them (ADR 0016 D3).
- Type objects (`Int` vs. `Int:D`) are a reference to the class descriptor with an "undefined" bit.

**Containers**

- No per-element Scalar as in Rakudo. Values sit directly in slots.
- A Scalar container is created only for `is rw`, `\$x` and closures that capture by reference, decided at compile time.
- Element aliasing (`for @a { $_ *= 2 }`, `<->` blocks, `is rw` parameters bound to elements) must write back. For these the VM creates a lightweight slot reference (an array or hash plus an index or key) on demand; assigning through it writes the element.
- Itemization (`$@a`) is a flag bit on the value.

**Dispatch**

- Calls whose types are known are resolved at compile time.
- Otherwise, a candidate table (sorted by narrowness on the host) plus a per-call-site inline cache, held in a RAM side table.
- REPL redefinitions: adding a multi candidate or redefining a class bumps a per-name generation counter. Caches and compile-time resolutions guarded by that counter fall back to the runtime path.

**GC**

- Mark-and-sweep over fixed 16-byte blocks with a bitmap (MicroPython style). No reference counting: Raku's DESTROY has no timing guarantee anyway.
- Rooting: Rust code that holds a value across any allocation registers it on a scoped root stack (like mruby's GC arena), popped on scope exit. Interpreter registers and frames are roots automatically.
- The root stack has a fixed capacity: 256 roots on a board, 4,096 on the host (ADR 0014). Code whose rooting depth grows with the data uses `Vm::root`, which throws "Out of GC roots" on a full stack instead of panicking; a reserve of 16 roots stays for building that exception.
- CI runs a debug mode that collects on every allocation, to flush out missing roots.
- Heap exhaustion: run a full collection, then throw an out-of-memory exception allocated from a small reserved block. The REPL survives it.
- Marking is stop-the-world, and cheap where it can be (ADR 0015 D2): marking is depth first with resumable (next word, end word) mark-stack entries, so the 64-entry stack holds a path and overflows (falling back to a rescan of the overflowed range) only on deep chains; the sweep steps through the allocation table a word (16 blocks) at a time and skips free space and the middle of large objects; the `gc` crate builds at opt-level 3. On a Pico 2 a collection with 100 KB live takes ~4.6 ms (mark ~4.3, sweep ~0.3).
- Sweeping is lazy (ADR 0015 D4): a collection ends when marking does, and the sweep runs in chunks of 256 blocks, from allocations that find nothing in the free lists and the part already swept, and at idle (below); an explicit collection (`GC::collect`) still sweeps before it returns. A new object above the sweep pointer is allocated black, a chunk ends at an object boundary, free-list entries are checked against the allocation table before use. Allocation of up to 4 blocks takes the lowest free run when it fits or pops a per-size free list that freed frames feed, larger requests take the first fit a table word at a time; the longest search and the most sweeping inside one allocation are measured (`alloc-max`, `alloc-sweep-max`).
- Boot objects are out of the mark (ADR 0015 D7): at the end of boot (after the prelude, on the host, the boards and tier 1) the VM marks from its roots and seals what it reached instead of sweeping: those objects (about 50 KB, 1,800 objects, frames excepted) become immortal, keep a sticky mark bit and are never traced or swept again, so every later collection marks only the program's data; the garbage boot left is freed by the program's first collection. Sealed objects can still be written: every pointer store into a heap object goes through the heap's `set_word` (or `set_reg` for a frame, which is never sealed), whose check records a sealed object that receives a reference to a newer one in a remembered set (dirty bits, traced as roots). Two bitmaps of ~470 B each in the Rust heap; GC-stress runs verify the exact remembered set after every collection.
- Idle-time work (ADR 0015 D5): when every task waits, the port calls `Vm::idle` before sleeping. It finishes a pending sweep a chunk at a time and stops as soon as an event or timer makes a task runnable; with `GC::idle(True)` it also collects when the heap is near full (net allocation since the last collection at least 3/4 of what the last sweep left free) and the next timer (the scheduler's or a `Supply.interval`'s HAL timer) is at least max(10 ms, twice the expected pause) away (Espruino's rule). Idle collection is off by default (the step-2 board A/B, ADR 0015 status notes). The runtime's own event path allocates only the event's Instant (and an `.edges` event's Edge). The maximum pause is measured on the board and tracked as a budget, phase by phase (ADR 0015 D9): marking from the roots, the overflow rescan and the sweep are timed separately (`--stats`, the tier-1 `# stats` lines, `--info`'s `gc-max-mark-us` and `gc-max-sweep-us`), and the heap counts net allocation (bytes claimed minus bytes freed eagerly) and the longest allocation search.
- Programs control and observe the collector with `VM.request-garbage-collection` (Rakudo's method: a full collection, returns Nil) and the built-in `GC` module, a MicroRaku extension (ADR 0015 D5): `GC::collect()`, `GC::info()` (a Hash of the heap's and the collector's figures), `GC::threshold($bytes)` (collect after so many net bytes; `Inf`, the default, is off), `GC::idle($on)` and `GC::trace($n)`/`GC::trace-log()`, a log of the next `$n` collections (start, end, kind) kept in the Rust heap (at most 1,024 entries, allocated fallibly), from which `xtask mmu` computes the minimum mutator utilisation.
- The host build can cap the heap and records peak usage and allocation counts. `microraku --print-allocs FILE` lists where a program allocates (the `allocates` column of the opcode table: `always`; with `=all` also `maybe` and `frame`), without running it.

**Coroutines and concurrency**

- Frames live on the heap. One coroutine mechanism underlies `gather/take`, `start/await` and `whenever`.
- Rust never calls Raku code directly. A builtin that needs user code (a user `.gist` for `say`, a user multi behind `==`, a coercion method, a closure) returns a call request to the interpreter: call this, then resume me with the result. Suspension therefore never crosses a Rust frame, by construction, and deep user recursion grows heap frames rather than the Rust stack.
- Builtins that loop over closures (`map`, `grep`, `sort` with a comparator, `first` and so on) are still simplest to write in the Raku prelude.
- The scheduler is cooperative. The RP2350's second core is unused at first.
- No hard real-time guarantee: cooperative scheduling plus stop-the-world GC means `whenever` blocks jitter. Real time is soft, with measured bounds (ADR 0015 and 0016, M7's final firmware on a Pico 2, 2026-12-04, six runs): a collection with 100 KB live pauses ~2.7 ms (40 KB live: ~1.6 ms), a `whenever .edges` body runs ~1.2 ms after its edge when idle (median) and at most ~6.9 ms after it under that collection load (PWM `.rising`: at most ~6.7 ms), and the minimum mutator utilisation over 10 ms windows is 63-64%; edge timestamps stay exact (the ISR stamps them). Incremental marking was prototyped and measured and is not shipped (ADR 0015 D8: no named application needs less, and an allocation-bound program's utilisation got worse, not better). Timing-critical work belongs in PIO programs or in Rust drivers inside the port.

**react / whenever and interrupts**

- ISRs only push events into a fixed-size ring buffer. They neither allocate nor run Raku code.
- The main scheduler drains events and runs the matching `whenever` blocks.
- When the buffer is full, new events are dropped and a per-source overflow counter goes up; Raku code can read it (for example `$button.dropped`).
- The queue synchronises through `critical-section` (and `portable-atomic` where needed), never compare-and-swap from `core::sync`, so it also works on cores without atomic CAS such as the ESP32-C3.

```raku
use Board;

my $led    = Pin.new(25, :out);
my $button = Pin.new(15, :in, :pull-up);

react {
    whenever Supply.interval(0.5) { $led.toggle }
    whenever $button.falling       { say "pressed at {now}" }
}
```

**HAL and MMIO**

- The VM-facing HAL is a synchronous trait: non-blocking calls (set a pin, read a pin, start a timer) plus `poll_event()`, which drains the event queue. Neither the VM nor `hal-fake` uses async; only the rp2 firmware (`ports/rp2`) bridges to Embassy tasks.
- Peripheral register maps can be written with `repr('MMIO')`.

```raku
class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;
    has uint32 $.gpio-in;
}
```

**Interpreter placement**

- On the RP2350 the dispatch loop should run from SRAM, not through the flash cache, or cache misses dominate.
- `vm-core` exposes the loop as a generic `#[inline]` function. Each port instantiates it inside its own RAM-placed function, so the core crates stay free of target-specific attributes: a `.data.ram_func.*` section on the ARM ports, esp-hal's `#[ram]` (`.rwtext`) on the ESP32s, whose internal SRAM is not executable at its data-bus address (`board_runtime::Platform::run_slice`, ADR 0018 D3). The loop's jump tables (LLVM's `.rodata.<function>`) must be in RAM too, or every dispatch reads through the flash cache: Thumb keeps them inline (`TBB`/`TBH`), and on RISC-V `ports/esp`'s `rwdata_hook.x` moves them; `tools/check-esp-elf` fails on a RAM function that dispatches through a table in flash.

**Compile-time evaluation**

- The `compiler` crate defines an `Evaluator` trait and never depends on `vm-core`. `port-host` and the board's standalone REPL inject their VM as the evaluator for `BEGIN` and `constant`. Tethered compiles (`microraku --board`, `--install`, the tethered REPL) get a compile-time VM of their own on the computer (`tether::ceval`, ADR 0016 D8): this host's build with the prelude images the board has, `hal-fake` with every device refused, and the board's name and chip from `HELLO`. It is *detached* (`Evaluator::detached`): its globals are the prelude's (`Evaluator::env`), so code naming a tethered REPL's earlier line runs on the board; a `BEGIN` in statement position and code whose evaluation image defines globals run in place on the board; a load or link failure is `EvalError::Unavailable` (the constant runs on the board), never a compile error. The host does not evaluate when the board's prelude CRC differs from its own or the board's Nums are 32-bit. A RAM run whose tables make the image larger than the board's `max_ram_image` (a `HELLO` field) is compiled again without the evaluator, with a warning.
- The evaluator's value goes into the image being compiled: scalars as constants, containers (Lists, Seqs, Maps, Pairs, nested, with Strs, Nums and Ints) written straight into it by `Vm::write_const` as `LIST`, `MAP` and `PAIR` data objects (format 1.3, ADR 0016 D2, D7), which the program then reads in place, never on the GC heap. The writer measures an upper bound of the bytes first (the board REPL's budget), then writes parents before children. A constant holding an Array or a Hash is stored as content and copied once into a global when the image starts (`&__const-copy`, D5). Pending finite lazy lists are reified first (`&__const-prep`, D6).
- Compile-time code sees the prelude, an earlier REPL line's globals, and the unit's textually earlier constants and top-level subs (ADR 0016 D6): scalars are constants of the evaluation image, containers are mirrored into it (copied, and mapped back by the writer, so identity holds and each initialiser runs once), and the subs are compiled into it as lexical subs. A name it cannot see (a unit variable, a later declaration, an Array or Hash constant, a module's sub) makes the code run in place at run time; `microraku --disasm` prints why. Devices are refused while it runs (`Vm::compile_time`), and `Board::chip()` answers for the target.
- A constant whose value the image cannot hold is evaluated at run time, once per run: at the top level in program order, inside a block or routine behind a once-guard on a hidden global. Its sigil coerces the value as in Rakudo through the prelude's `&__const-positional` and `&__const-associative` (ADR 0016 D4). A REPL line's constants are also globals that later lines see (D9).

**Builtins (prelude)**

- As many builtins as possible (`.sum`, `.join`, and every builtin that calls a closure) live in a prelude written in Raku.
- The host build loads the prelude at startup, so editing it needs no Rust rebuild. For the board, the build step compiles it on the host and bakes it into the program partition.
- A builtin moves to Rust only when measurement shows a need, and it still reaches user code only through call requests.
- Boot data that never changes stays in flash on a board (ADR 0014): natives are registered as `static` tables (`vm_core::Native`), the builtins' global names are a generated table in the firmware (`builtins::NAMES`), and the prelude blob carries the prelude's names. The VM keeps only later definitions in RAM, and a table never changes what a name means: an entry counts only once the VM defined that name at that slot.

## Implementation language and repository layout

The implementation language is Rust (`no_std + alloc`). The same crates run on the host and the board, compiler errors give agents fast and specific feedback, and Embassy, probe-rs and defmt are all Rust.

**Cargo workspace crates** (top rows are the stable foundation; lower rows change more often)

| Crate | Role | Depends on |
| --- | --- | --- |
| `bytecode` | Instruction set, image format, constant tables | — |
| `parser` | Pratt parser for the Raku subset, producing an AST | — |
| `compiler` | AST to bytecode; defines the `Evaluator` trait for BEGIN and constant | `parser`, `bytecode` |
| `gc` | Heap, allocator, mark-and-sweep, root stack | — |
| `vm-core` | Value representation, interpreter loop, dispatch, coroutines | `bytecode`, `gc` |
| `builtins` | Builtin types and methods written in Rust | `vm-core` |
| `prelude` | Builtins written in Raku (`.raku` files) | Loaded at runtime |
| `hal` | Synchronous HAL trait (Pin, Timer, UART, event queue) and the Console trait for test output | — |
| `hal-fake` | Host HAL with a virtual clock and event scripts | `hal` |
| `port-host` | Host CLI and REPL; injects the VM as the `Evaluator` | All of the above |
| `microraku-rp2` (`ports/rp2`) | The rp2 boards' firmware on Embassy, one board per build (Pico 2; Pico built since M6 step 5, not yet run on a Pico 1; ADR 0014); `rp2-logic` holds its host-tested decisions, both chips' tables and the board definitions | All of the above except `hal-fake` |
| `microraku-wasm` (`ports/wasm`) | The browser playground (ADR 0017): the board runtime with `hal-fake` as its HAL in a `wasm32-unknown-unknown` module with a hand-written C ABI, driven by a Web Worker; its page is `web/` (plain JS modules, no build step), built into a static site by `just playground` (`docs/playground.md`) | The core crates, `hal-fake`, `port-common`, `board-runtime` |
| `microraku-esp` (`ports/esp`) | The ESP firmware on esp-hal 1.2.3 and esp-rtos (ADR 0018): ESP32-C6 and ESP32-C3 on the repo's stable Rust, the ESP32-S3 on Espressif's esp toolchain (step 6; its boards on an 8 MiB flash plan, optionally the GC heap in PSRAM); one board per build; `esp-logic` holds its host-tested decisions, the three chips' tables and the board definitions. Built, linked and sized; the QEMU boards boot on Espressif's QEMU; the S3 firmware passes `just test-hw` on a PaperS3 (M9 step 10, not a gating board), the C6 and C3 firmware has run on no chip yet (M9b) | The core crates except `hal-fake`, `port-common`, `board-runtime` |
| `microraku-qemu-esp` (`ports/qemu-esp`) | Tier 1's RISC-V lanes: stand-ins for the C6's and C3's cores on upstream QEMU `virt` (ADR 0018 D12) | The core crates, `port-common`, `board-runtime`, `esp-logic` |
| `vm-capi` | C ABI for ports written in C (ESP-IDF, pico-sdk, Zephyr); the port passes in the HAL as a C function table | `vm-core`, `builtins` |

**Build profiles**

- `dev`: `opt-level=1` for our crates, `opt-level=3` for dependencies
- `test-fast`: `opt-level=2`, `codegen-units=16`, incremental on, no LTO. Used for the roast subset.
- `release` / `size`: LTO, `opt-level="z"`, `panic=abort`. Used for size measurement and firmware.

**Build speed rules**

- No heavy proc-macros (serde and the like) in the core crates (`bytecode`, `parser`, `gc`, `vm-core`). Avoid heavy use of `core::fmt` and derived `Debug`, which also helps code size.
- Share build artifacts between parallel agents with sccache and link with mold. Both are optional accelerators, used only when found.
- Measure the incremental test-cycle time and manage it as a budget (see ratchets).

**Development environment**

- A Nix flake devShell (the reference environment, not a requirement) with the Rust toolchain (including the `thumbv8m.main-none-eabihf`, `thumbv6m-none-eabi`, `riscv32imac-unknown-none-elf`, `riscv32imc-unknown-none-elf` and `wasm32-unknown-unknown` targets), probe-rs, qemu, espflash 4.7.0 (ESP boards and app images, ADR 0018 D4), just, sccache and mold; binaryen (`wasm-opt`) and node for the browser playground (node as a test runtime only: no npm, no packages; ADR 0017). A second shell, `nix develop .#esp`, adds Espressif's esp toolchain 1.97.0.0 and Espressif's QEMU by path (`MICRORAKU_ESP_TOOLCHAIN`, `MICRORAKU_ESP_QEMU`), never on `PATH` (ADR 0018 D1).
- udev rules for the Debug Probe, the Picos' consoles and the ESP boards' USB-Serial-JTAG (`303a:1001`) live in the NixOS configuration (`docs/board.md`).

## Toolchain swappability

Every tool outside the core crates sits behind a narrow interface. Swapping a compiler fork, flasher, emulator, executor or agent harness touches one port crate or one config line, never the VM.

| Layer | Default | Alternatives | Swap point |
| --- | --- | --- | --- |
| Rust toolchain | Stable upstream, pinned MSRV | Espressif's Xtensa fork, nightly (ports only) | A named toolchain the justfile selects per build (`tools/esp-cargo`, ADR 0018 D1) |
| Async runtime / SDK | Embassy | RTIC, bare `cortex-m-rt`, esp-hal, ESP-IDF / pico-sdk / Zephyr via C | `port-*` crates, or a C port over `vm-capi` |
| Flashing and debug | probe-rs | picotool (UF2), espflash, OpenOCD | Runner script |
| Emulator | QEMU `mps2-an505` | Espressif QEMU, Renode, picoem, Wokwi | Runner script |
| Test output transport | Semihosting (QEMU), UART / USB CDC (hardware) | RTT | `Console` trait |
| Debug logging | defmt (optional) | Plain text | Cargo feature |
| Build accelerators | sccache, mold | None | Detected at run time |
| Dev environment | Nix flake | rustup + system packages | Tools found on PATH |
| Agent harness | Claude Code | opencode and others | `AGENTS.md` + `just gate` |
| Reference implementations | mutsu, Rakudo | Any subset that is installed | Differential-test config |

**Rules**

- **Core crates stay toolchain-neutral.** `bytecode`, `parser`, `compiler`, `gc`, `vm-core`, `builtins` and `hal` build on stable upstream Rust: no nightly features, no target-specific `cfg` or attributes, no dependency on Embassy, defmt or any chip HAL. Synchronisation uses `critical-section` / `portable-atomic`, never compare-and-swap from `core::sync`. CI builds the core crates for `x86_64`, `thumbv8m.main-none-eabihf`, `thumbv6m-none-eabi` (the RP2040: no atomic read-modify-write at all, strict alignment; ADR 0014), `riscv32imac-unknown-none-elf`, `riscv32imc-unknown-none-elf` (no atomic CAS, like the ESP32-C3) and `wasm32-unknown-unknown` (the browser playground, ADR 0017) to keep that honest; `just check` also checks the shared board code (`port-common`, `board-runtime`, the latter with and without the standalone REPL) for `thumbv6m-none-eabi`, the rp2 firmware for both boards in both size profiles, the playground's port (`ports/wasm`) for `wasm32-unknown-unknown`, the ESP firmware (`ports/esp`) for every RISC-V board, and, with Espressif's esp toolchain present, the core crates and the shared board code for `xtensa-esp32s3-none-elf` (ADR 0018 D1).
- **Ports may bring their own toolchain.** A port that needs a different toolchain (for example Xtensa for ESP32-S3) lives outside the root workspace and depends on the core crates by path; the toolchain is a named one the justfile selects per build, never one on `PATH` and never a `rust-toolchain.toml` (rustup would force it on every build in the directory, and `ports/esp` builds the C6 and C3 with the stable compiler; ADR 0018 D1). The ESP32-S3's is Espressif's esp 1.97.0.0: `nix develop .#esp` names it in `MICRORAKU_ESP_TOOLCHAIN` (rustup's `esp` toolchain otherwise), `tools/esp-cargo` runs it with `RUSTC`/`RUSTDOC` set after checking its commit, and `just check` checks the core crates for Xtensa with it from `ports/esp` or prints one skip line. The root pin never moves past the esp channel's upstream base (1.95 ≤ 1.97), so a stable-clean core crate builds for every board.
- **A C ABI for C-based ports.** `vm-capi` exposes a small C interface (create a VM, load an image, run, push an event, poll) and takes the HAL from the port as a C function table (pins, timers, console). A port can then be written in C on ESP-IDF, pico-sdk or Zephyr without touching the Rust ports.
- **Images are ours, not the flasher's.** Firmware and bytecode images are separate artifacts in our own format (`bytecode` crate), so any tool that can write a partition or a UF2 file can install a program.
- **Runner interface.** `tools/run-<tier>` takes an artifact and prints TAP to stdout. The runner is chosen by `MICRORAKU_RUNNER` or `runners.toml`; `just` recipes call runners, never a specific tool.
- **Test results never depend on defmt.** The test console emits plain-text TAP over whatever transport the runner reads. defmt stays an optional feature for debug logs.
- **No hard-coded tool paths.** Scripts call tools by name from PATH, never `/nix/store` paths. The flake is the reference environment, but every script must also run outside it.
- **Harness-neutral agent setup.** `AGENTS.md` is the single source of agent instructions; `CLAUDE.md` only points to it. Gate logic lives in `just gate`, and harness hooks (Claude Code's Stop hook or an opencode plugin) are thin wrappers that call it.

## Development and test environment

Testing has three tiers. More than 90% of agent iterations run on tier 0 (host); QEMU and real hardware act as gates that confirm the code really runs on an MCU.

| Tier | Runs on | Typical time | What it guarantees | When |
| --- | --- | --- | --- | --- |
| 0: Host | `port-host` + `hal-fake` (x86\_64); the ports' logic crates (`rp2-logic`, `esp-logic`); the tier-2 runner's board selection and the tether client's line rules against fake devices | Milliseconds to seconds | Semantics, roast subset, GC, react behaviour, board tables and decisions | After every edit (just gate) |
| 1: QEMU | VM core only on `qemu-system-arm -M mps2-an505` (Cortex-M33), heap sized like the RP2350; then the same as ARMv6-M code (the RP2040's, unaligned accesses trapped), the tether board with the Pico's RAM split and settings (ADR 0014 D8); then as rv32imac and rv32imc code (the ESP32-C6's and -C3's, atomics trapped on the latter) on upstream `qemu-system-riscv32 -M virt`, the tether board with the C6's and the C3's splits and settings (`ports/qemu-esp`, ADR 0018 D12). In the esp shell (ADR 0018 step 7): the real C3 and S3 firmware of the QEMU boards on Espressif QEMU's `esp32c3`/`esp32s3` machines through `tools/run-hw` (`tools/test-qemu-esp`; the S3 also as its `gc-psram` build); the VM core as Xtensa code on the `sim` machine is not built (it needs our own Xtensa assembly) | Seconds to minutes | Thumb and RV32 builds, code size, stack depth, instruction counts, every lane | Before each commit |
| 2: Hardware | Pico 2 (RP2350) and Pico (RP2040) boards, one pool per board definition, flashed with picotool (BOOTSEL) or `probe-rs` through a Raspberry Pi Debug Probe (`tools/run-hw`, ADR 0014 D8); ESP32-C6, -S3 and -C3 boards named by their MAC and flashed with espflash over their USB-Serial-JTAG (ADR 0018 D12; so far a PaperS3 (S3) since M9 step 10, no C6 or C3 yet: M9b) | Minutes | Interrupts, timing, USB CDC/USJ, XIP speed, the RP2040's boot ROM doubles and lockup recovery, the ESP boards' cache, guard and line resets | Through a queue; before merge and nightly |

**Roast with fudging**

- Whole-file whitelisting won't work: most roast files use `EVAL`, features outside the profile, or `Test.rakumod` itself.
- Use roast's fudge mechanism instead. Mark tests outside the profile with `#?microraku skip` / `todo` (as Rakudo does with `#?rakudo`), fudge before running, and count passes per test, not per file. `roast-whitelist.txt` lists the files that run after fudging.
- Getting `Test.rakumod` (`plan`, `ok`, `is`, `is-deeply`, `throws-like`, `subtest`) running inside the profile is a prerequisite of M1.

**Differential testing**

- Run the same `.raku` on every reference implementation that is installed (mutsu, Rakudo) and on the MicroRaku host build, and compare the output. Agents generate large numbers of in-profile programs to compare.
- Normalise before comparing: sort hash output (Raku's hash order is randomised) and match `.gist`, `.raku` and Num formatting to Rakudo exactly.
- Neither reference is required. With only one installed, it is the oracle. When references disagree, Rakudo decides if it is present; otherwise the case is parked in `known-divergences.txt` for a human.
- Intended differences (no NFG and so on) also go in `known-divergences.txt`.

**Tier 0 details**

- MCU-like limits: an allocator with a configurable heap cap (for example 400 KB) that records peak usage and allocation counts.
- Fake HAL with a virtual clock: event scripts such as "pin 15 falls at t=500ms" make `react` / `whenever` tests deterministic.

**Tier 1 details**

- Peripherals stay on the fake HAL. The point is that the VM core runs on an M33 and fits the budgets, and, on the thumbv6m lane (ADR 0014 D8), that the same code built for ARMv6-M (the RP2040's Cortex-M0+) runs with unaligned accesses trapped, the tether board with the Pico's RAM split running every t/qemu, t/spec and examples program it must.
- The RISC-V lanes (ADR 0018 D12) are stand-ins for the ESP32-C6 and -C3 cores, as the AN505 is for the RP2350's: `ports/qemu-esp` compiles `ports/qemu`'s machine-neutral modules (suite runner, simulated board, HAL, tether platform, flash, safe boot) against its own start-up, traps, clock (`mtime`), alarm (`mtimecmp`), semihosting and 16550 UART on `virt`, as rv32imac (`-cpu rv32`) and rv32imc (`-cpu rv32,a=false,zawrs=false`, so an atomic traps), with `-icount shift=8,sleep=off`; the tether board runs with the C6's or the C3's board definition and carve (`esp-logic`), its stack guard a locked PMP region standing in for the chips' debug trigger. They never run `ports/esp` code: the firmware lanes on Espressif's QEMU and the boards do.
- `-icount` makes instruction counts deterministic, so performance regressions in the benchmark set show up without noise.

**Tier 2 operation**

- probe-rs is the default tier-2 runner (picotool with UF2 works too): `cargo run` flashes, resets and streams defmt logs.
- Flashing over SWD recovers a hung firmware. A uhubctl-capable USB hub can power-cycle boards, so unattended runs recover.
- One lock per board. The boards of one board definition (a Pico 2, a Pico) are a pool: several of one serve parallel agents, and `just test-hw` runs each pool configured, one after the other (ADR 0014 D8; `runners.local.toml` names a machine's boards).
- Wokwi (cloud) is not used for high-frequency agent runs. Consider it only for peripheral-level regression tests in CI.

**Ratchets**

`budgets.toml` holds limits for the metrics below. CI fails when one gets worse, and agents see the numeric diff.

- Passing roast tests after fudging (never decreases)
- Flash usage: VM alone and VM with the compiler (first targets were about 100 KB and 300 KB; measured 2026-12-03: the parser and compiler add ~230 KB, ADR 0012)
- Peak heap across the benchmark set
- Maximum GC pause and the other tier-2 timings, per board (`[hw.<board>]`, `[gc.<board>]`)
- RAM per board: statics, thread stack, GC heap free and Rust heap after boot (`[ram]`, exact)
- QEMU instruction counts per benchmark
- Incremental test-cycle time (target: under 10 seconds)

## Agent workflow

Most development is done by coding agents, so the entry points and pass/fail criteria are fixed. mutsu's setup (`AGENTS.md`, `CLAUDE.md`, `.agents/skills`, `roast-whitelist.txt`, `flaky-tests.txt`) is the model.

**Entry commands (just)**

```
just check        # cargo check (type errors only)
just test-host    # tier 0: unit tests + fudged roast subset + differential tests
just test-qemu    # tier 1: VM core on M33, thumbv6m and RV32 lanes; size and instruction counts
just test-hw      # tier 2: real hardware, each board definition's pool in turn (board locks, runs serially)
just budgets      # measure ratchet metrics and print the diff
just gate         # check + test-host; what every harness hook calls
```

- Output is machine-readable (TAP or JSON) and short. On failure, print only the failing test names and diffs.
- Agents clear type errors with `just check` first, then run only the tests related to the change.

**Files in the repository**

- `AGENTS.md`: entry commands, crate dependency rules, keeping `no_std` intact, no features outside the profile without an ADR.
- `docs/adr/`: design decisions. Changes to the profile boundary, the bytecode format, the value tag scheme, or new dependency crates always get an ADR.
- `PROFILE.md`: the formal language profile (the table in this doc is the first version), plus the roast file list for each milestone.
- `roast-whitelist.txt`, `flaky-tests.txt`, `known-divergences.txt`, `budgets.toml`.

**Parallel runs**

- One git worktree per agent. Build artifacts are shared through sccache.
- Tiers 0 and 1 may run in parallel. Tier 2 takes a per-board lock (`flock`) and runs serially.
- The harness's stop hook calls just gate, which runs `just check` and `just test-host` and blocks the stop on failure, with two escapes: failures listed in `flaky-tests.txt` never block, and after 3 consecutive blocked stops the agent stops anyway and writes a failure summary to `agent-blocked.md` for a human.

## Milestones

Milestones have exit criteria, not dates. The first big one is M2: a blink program written in Raku running on the board.

&#91;embedded content: Milestones · stages and their exit criteria (the working list is `docs/milestones.md`)\]

Work through M1 needs no hardware, so getting boards and a Debug Probe can happen in parallel with M1. M6 brings the RP2040 into one `ports/rp2` with the RP2350 (ADR 0014); M7 makes the runtime real-time (GC pauses and constant tables, ADRs 0015 and 0016), M8 adds the browser playground (ADR 0017), M9 the second port (ESP32-C6, S3 and C3, ADR 0018) and M10 distribution (ADR 0019). After them, M11 checks rooting at compile time (ADR 0020), M12 cuts size with the boot heap in flash and firmware features per board (ADR 0021), M13 brings the BBC micro:bit v2 as the first size class M board (ADR 0022), and M14 adds a moving collector (ADR 0020), one at a time and each only with the maintainer's go-ahead; M9b (on silicon) may stay open meanwhile. A Renesas RA port (ADR 0023, M15) is proposed, its place undecided; see open questions.

## Open questions

- [ ] Parser: our own `no_std` Pratt parser from day one (default), or start from mutsu's front end to move faster. If the latter, ask the mutsu author about splitting the parser into its own crate.
- [x] When to put the compiler on the board, and its flash budget: M4, ADR 0012 (the whole compiler, ~230 KB; the Pico 2 firmware then uses about half of its 1 MiB region).
- [ ] Whether bignum is on by default or a build option.
- [ ] How much of the `.chars`-style divergence from dropping NFG to accept, and how to document it.
- [ ] The value tag scheme (low-bit layout) and the sizes of the flash program partition and littlefs.
- [x] Bytecode format versioning, so a host compiler and a board VM of different versions fail cleanly: major/minor format rule (ADR 0007), the `HELLO` handshake with format, VM build id and prelude (ADR 0010), image metadata globals (ADR 0013), and from M6 the `?abi` (build id and prelude CRC) and `?mmio` globals, the chip and REPL kind appended to `HELLO`, messages that say which side is older, and no chip field in the header (ADR 0014; the format stays 1.2, the protocol 1).
- [ ] Tethered REPL protocol over USB CDC (framing, retransmission on errors).
- [x] License: Artistic-2.0, the same as mutsu, roast and the Raku ecosystem (`LICENSE`; vendored code keeps its own, see the README).
- [x] Modules and packages: M5 (ADR 0013, done): `use` of project and package modules linked into one image, and `microraku pkg` over the zef ecosystem index, limited to `MicroRaku::` distributions.
- [ ] RP2040 (M6, ADR 0014 accepted, in progress: `ports/rp2` with chip features and board definitions serves the Pico 2 and builds for the Pico (RP2040 chip support, step 5: split stacks with MPU guards, boot2, boot-ROM doubles; step 7: `tools/run-hw` runs each board definition's pool and the budgets are per board; not run on a Pico 1 yet)): `ports/rp2` for both chips, the standalone REPL with `max_depth` 20 and the real stack check as backstop, or a board that says it is tethered-only, a Pico 1 in tier 2. What needs a Pico 1 is UNVERIFIED in the ADR.
- [x] GC pauses (M7, ADR 0015): stop-the-world fixes, lazy sweep, `GC` control from Raku and idle collection, boot objects out of the mark (Pico 2 pause 20.6 -> 2.7 ms at 100 KB live); incremental marking measured through its go/no-go gate: no-go (ADR 0015, "Step 4").
- [x] Constant tables (M7, ADR 0016): bytecode format 1.3 with list, map and pair constants read in place from flash (an installed 4096-entry table adds no GC heap), `constant` evaluated at compile time into the image, on the computer for tethered compiles.
- [ ] Browser playground (M8, ADR 0017 accepted; steps 1-6 done on 2026-12-04, the by-hand browser check open): `ports/wasm`, the board runtime in a Worker with a virtual board panel (`web/`), built (`just playground`) and served locally (`just playground-serve`), tested under node by `just test-wasm`; the wasm is over D8's size ceilings (a decision for the maintainer); see `docs/playground.md`.
- [ ] Second target (M9, ADR 0018 accepted): `ports/esp` on esp-hal 1.2.3 and Rust 1.95 for the ESP32-C6, then the ESP32-S3 (Xtensa, Espressif's `esp` toolchain, optional PSRAM heap), then the ESP32-C3; M9a "built and emulated" needs no hardware, M9b "on silicon" needs the three boards.
- [ ] Distribution (M10, ADR 0019 accepted): per-board builds (amending ADR 0014 D6: no per-chip firmware plus board blob), a release directory with a manifest and checksums, `microraku doctor`/`flash`/`console`/`watch`, and the USB drive where the board can do it.
- [ ] Footprint and the collector after M10 (ADRs 0020-0022 accepted as designs on 2026-12-04, not started; each milestone starts only with the maintainer's go-ahead, which confirms the choices each ADR lists under "Decisions for the maintainer"): checked rooting (M11), the boot heap in flash, firmware features and size classes L/M/S (M12), an nRF port for the micro:bit v2 (M13), compaction and a young generation behind a gate (M14). Whether the proposed Renesas RA port (ADR 0023, M15) is approved, and where it goes relative to M11-M14, is also the maintainer's decision.

## References

- [mutsu (GitHub)](https://github.com/tokuhirom/mutsu): a Raku implementation in Rust; parser, compiler and VM pipeline; roast whitelist and agent-facing files
- [Raku on Arduino](https://andrewshitov.com/2026/11/05/raku-on-arduino/): Raku++'s `--target=arduino` (transpiles to C++)
- [Raku++ install and board targets](https://raku.online/install/): Arduino and micro:bit output, simulators
- [Early Raku++ adopters](https://andrewshitov.com/?p=7417)
- [Raku (Wikipedia)](<https://en.wikipedia.org/wiki/Raku_(programming_language)>): the three current implementations (Rakudo, Raku++, mutsu)
