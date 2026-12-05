# ADR 0020: Checked rooting and a moving collector

Status: Accepted (2026-12-04) after review ("Review" at the end). Plans
milestone M11 "Checked rooting" (D1, D2, D5) and the moving half of
milestone M14 "Moving collector" (D3, D4), both after M10
(`docs/milestones.md`). When implemented it amends:

- ADR 0003: the rooting contract, a young generation, compaction, the
  store rule;
- ADR 0015:
  - D1, which rejected copying and generational collection because
    "moving breaks raw heap offsets held by Rust" and nobody had
    measured how many young objects die young. D1 here removes the first
    reason; D4's gate answers the second.
  - D7's remembered set, which becomes the general one.
  - D8: the incremental prototype is retired.
- ADR 0002's consequences: an object's `.WHICH` and default `.Str` stop
  showing its heap offset.
- AGENTS.md's rooting rule.
- The signature of every native (`vm_core::Native`), and `Ctl`.
- PROFILE.md's GC row (`GC::compact`).

It changes neither the value tags nor the bytecode format nor the
tether protocol.

## Context

### The contract today

ADR 0003: **Rust code that holds a heap value across any allocation
must push it on the root stack.** Nothing checks this at compile time.
GC-stress mode (a collection before every allocation, `just
spec-stress`, a separate recipe and not part of `just gate`) finds a
missing root at test time, on the paths the tests reach.

How much code depends on the rule (vm-core and builtins: 25,132 lines,
32,308 with `gc`; 2026-12-04):

- natives: about 317 functions with the native signature, 359 entries
  in the native tables, and 4 continuation functions (`ContFn`);
- 1,830 mentions of `Value`;
- 176 calls of `Vm::root` and 127 of `heap.save()`;
- 18 `Vec<Value>`, 11 calls of `list_items`, 6 of `to_vec`, 8 of
  `rest()`, and 16 callers that pass accumulators to `seq_from`.

### Code that is correct only because nothing moves

The collector never moves an object (only `Heap::grow` relocates, and it
returns the new reference), so "rooted" means "kept alive". It does not
mean "kept current", and the code relies on that:

- **Natives** (`crates/builtins/src/list.rs`):
  - `reverse_of` copies a list's words into a Rust `Vec`, then allocates
    while holding them;
  - `join_rooted` roots `sep`, then keeps using its local copy.
- **Core constructors** root their arguments and keep using the local
  copies after allocating: `new_pair`, `new_range`, `new_box`
  (`object.rs` 737-771), `new_list_from` (`object.rs` 498) and
  `new_hash` (`hash.rs` 38-46).
- **The interpreter** keeps the current frame as a raw `Ref` in
  `Exec.fr` (40 uses) across instructions that allocate. Its helpers
  hold the same kind of copy: `make_closure` reads `fr` after
  allocating (`interp.rs` 1191), and `enter_frame` and `do_request`
  read `callee`, `src` and `state` after `alloc_obj` (1273-1284,
  1450-1476). `new_coro` (`coro.rs` 208-216) does the same.
- **Native arguments:** `Args` carries `ArgSrc::Regs { frame: Ref }`
  and `ArgSrc::Flat { list, named }` (`native.rs` 119-131), and
  `Args::pos` reads through them after natives allocate.
- **Control flow:** `Ctl::Throw`, `Ctl::Call` (a `CallReq`),
  `Ctl::Reify` and `Ctl::Yield` carry raw values (`native.rs` 31-47).

Any moving collector breaks all of these, silently. So whether the
collector may ever move is decided by the rooting discipline, and that
discipline gets more expensive to change with every native written.

### What non-moving costs

- **Short-lived boxes take the slow path.** Every `Num` result is a
  boxed f64 (ADR 0002). It goes through the general allocator and
  stays until the next full collection.
  - On a Pico 2 a `Num` add costs 12.1-28.4 µs per loop iteration,
    against 3.4 µs for the loop alone.
  - That benchmark flips between ~13 and ~28 µs from build to build with
    no code change (flash-cache layout, `budgets.toml` `num_add_us`), so
    it cannot judge a change on its own.
  - ADR 0015 measured 300-570 instructions per allocation. How much of a
    Num add that is, is not measured (step 0).
- **Fragmentation cannot be undone.** A device that runs for weeks and
  builds strings of varying sizes can fail an allocation that its free
  bytes could cover. Nothing measures this yet (step 0). On small heaps
  it matters more.

### Size

Footprint is MicroRaku's largest gap against MicroPython, mruby/c and
Moddable XS (the comparison of 2026-12-04; ADR 0021 covers it). This
ADR must therefore keep its fixed RAM costs proportional and optional,
and must keep objects in flash immovable (ADR 0021 D1).

## Decisions in one table

| | Decision | Milestone |
| --- | --- | --- |
| D1 | Checked rooting: a move token, branded locals and roots, no heap values in `Args` or `Ctl`, a lint for raw words | M11 |
| D2 | A move-stress mode: a partial mover with quarantined, poisoned copies | M11 |
| D5 | Stable object identity, on the GC heap, in every profile | M11 |
| D3 | Sliding compaction of the old space, only when fragmentation or a program asks | M14 |
| D4 | A young generation for small objects, behind a go/no-go gate | M14 |
| D6 | Size: a `moving` feature, estimates from prototypes | M11, M14 |
| D7 | Tests and budgets | M11, M14 |

D1, D2 and D5 are worth doing even if D3 and D4 never ship: they turn
missing roots into compile errors under today's collector too.

## D1. Checked rooting

### Options

1. **Keep the rule and GC-stress.** No cost now. Errors are found only
   on tested paths, and moving stays impossible.
2. **Scan the machine stack conservatively** (MicroPython, Bartlett's
   mostly-copying collector). No API change. Rejected:
   - `wasm32-unknown-unknown` (the playground, ADR 0017) has no stack
     to scan;
   - every object a stack word might point to has to be pinned, which
     defeats compaction;
   - a value word looks like any other `u32`.
3. **A handle for every local** (V8's `HandleScope`). Every read pushes
   onto a 256-root stack (ADR 0014) and pays the push. Rejected for
   speed and for the boards' root capacity.
4. **A branded move token** (the GhostCell pattern, written by hand on
   stable Rust, no new dependency). Chosen. The review compiled the
   design in standalone programs with rustc 1.95.0 (Review, c0).

### Types

- **`Gc`, the move token.** One per heap. It is not `Clone` or `Copy`.
  Anything that may allocate, collect or move takes `&mut Gc`; reads and
  plain stores take `&Gc`. In debug builds it carries the heap's id and
  a collection epoch.
- **`Local<'g>`, a value word on the Rust stack,** branded with a
  shared borrow of the token. Holding a `Local` (alone, in a `Vec`, or
  captured by a closure) across a `&mut Gc` call is a compile error.
  Debug builds carry the heap id, so a `Local` from another VM (the
  tether runs two) is caught.
- **`Value`** stays the *stored* form: heap words, frame registers, VM
  roots and side tables. Its field becomes private to `gc` and `vm-core`.
  Raw to `Local` takes `&Gc`; `Local` to raw is free.
- **`Fresh`,** what allocation returns, `#[must_use]`. The caller binds
  it in a separate statement (`let f = vm.new_array(gc, n)?; let out =
  gc.bind(f);`), because a `&mut Gc` borrow cannot be downgraded in one
  expression. Debug builds stamp it with the epoch, and `bind` asserts
  that no collection ran in between.
- **`Root<'s>`,** a root-stack slot branded by the scope's `Mark`: `let
  m = vm.save(); let r = vm.push(&m, x);`. A use after `vm.restore(m)`
  is a compile error (E0505). Roots are read through the VM: `vm.get(gc,
  r)`. The root stack lives in the heap inside `Vm`, so the token cannot
  read it.
- **Accessors name `'g`.** Every accessor that returns a `Local` names
  the token's lifetime (`fn list_get<'g>(&self, gc: &'g Gc, ..) ->
  Local<'g>`). Without that, elision ties the result to `&self` and the
  next store fails to borrow. The crates deny
  `mismatched_lifetime_syntaxes`.
- **No `Global` handles for now.** `vm-capi` exposes no values, and the
  embedders use a run's result at once (`runtime.rs` 1012, `repl.rs`
  153); `last_result` is already a VM root. Handles come with the first
  embedder that keeps a value.

### The native boundary

Natives take a context instead of a separate token:

```rust
pub struct Cx<'h> { pub gc: Gc, pub hal: &'h mut dyn Hal }
type NativeFn = fn(vm: &mut Vm, cx: &mut Cx, a: &Args) -> VmResult<Value>;
```

Today's `vm`, `&mut dyn Hal` (two words) and `&Args` use the four
argument registers of the AAPCS exactly. A fifth argument, even a
pointer to a zero-sized token, would go on the stack for every native
call. With `Cx` it is three registers. Step 1 measures the boundary on
tier 1.

### Before and after, for `reverse`

```rust
// Today: correct only because nothing moves.
fn reverse_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut items = vm.list_items(l); // raw words in a Rust Vec
    items.reverse();
    seq_from(vm, &items) // allocates while `items` is held
}

// D1: the source is a Root; the result is bound after the allocation.
fn reverse_of(vm: &mut Vm, cx: &mut Cx, l: Root) -> VmResult<Value> {
    let n = vm.list_len(&cx.gc, vm.get(&cx.gc, l));
    let f = vm.new_array(&mut cx.gc, n)?; // no Local is live here
    let out = cx.gc.bind(f);
    let src = vm.get(&cx.gc, l); // read again after the allocation
    for i in 0..n {
        let x = vm.list_get(&cx.gc, src, n - 1 - i);
        vm.array_set(&cx.gc, out, i, x); // a store, no allocation
    }
    Ok(out.raw())
}
```

### Rules for what stays raw

A `Local` cannot cross an allocation. Raw words can still be held in
Rust, through `Fresh`, a `Local` turned back into a raw word, or a raw
argument (the review compiled each, c0 H2). So:

- **Constructors take `Root`s,** or root their inputs themselves and
  read them back from the root after allocating, never from the
  parameter. The five constructors above are fixed first.
- **`Args` holds no heap reference.** `ArgSrc::Regs` reads the caller's
  registers through `vm.frame`; `Flat`'s list and named hash live in
  `req_roots`.
- **`Ctl` carries no heap value.**
  - `Throw` and `Yield` leave their value in a new VM root,
    `Vm::pending`.
  - `Call`'s callee and arguments go in `req_roots`, as its arguments
    already can.
  - `Reify` names a root slot.
- **The audited raw holders** are only these:
  - the interpreter's `Exec.fr`, reloaded from `vm.frame` through one
    helper after every instruction that took `&mut Gc`;
  - the helpers named in the Context (`make_closure`, `enter_frame`,
    `do_request`, `new_coro`), which read `vm.frame` and their roots
    again after each allocation.
- **Enforcement.** Outside the audited modules, a `let` of type `Value`
  in a native is refused by clippy's `disallowed_types`. A ratchet,
  `[rooting] raw_holders_max`, counts the `allow`s and the uses of
  `Local::from_raw_unchecked`, so the list cannot grow unnoticed.
- **The root walk updates slots.** `for_each_root!` reads copies of the
  root words (`let wk = $vm.wk`) and `Heap::collect` takes an iterator
  of words. A moving collector needs a visitor over mutable slots
  (`&mut u32`), added in step 1 with the trivial mover.
- **Values held in Rust structs** follow the same rule: `Memo {
  copies }` in `builtins/src/constant.rs` becomes a root. (Its `seen`
  keys are image words, which never move. The constant writer in
  `constw.rs` never allocates in the GC heap.)
- **Memory safety does not depend on D1.** Every `gc` accessor is
  memory-safe for any `Ref` (`gc` crate docs). A stale reference yields
  a wrong object, never undefined behaviour. D1 makes wrong objects rare
  and visible; D2 catches what the audited list lets through.

### The incremental prototype

ADR 0015 D8's prototype (`gc`'s and `vm-core`'s `incremental` feature,
`incr.rs`, `incgc.rs`) is still built and tested by `just check` and
`just unit`. Migrating it would cost as much as migrating a native
module, for code that D8 decided not to ship. Step 1 deletes it; it
remains in git history. Reviving incremental marking later would need a
design that knows about moving and generations.

## D2. Move-stress mode

- **A separate recipe,** `just spec-move`, like `just spec-stress`
  today. It is not in the gate because it runs a collection, and moves
  objects, at every allocation. Its run time is measured in step 1. The
  gate runs it on the fastest files that keep its time under a fixed
  budget (`[cycle]`).
- **A partial mover until D3 exists.** Each collection relocates as many
  movable objects as the free space allows, starting from a different
  place each time. Programs whose live data exceeds the free space
  (react-blink keeps 182 KB live in 322 KB) still get some objects
  moved.
- **Quarantine.** A vacated block stays allocated and poisoned with a
  reserved immediate (ADR 0002 keeps immediates above 3 reserved) until
  the next collection, so a stale read meets the poison and not a newer
  object. `gc::Heap::word` asserts it never returns the poison in debug
  builds.
- With D3 the real compactor runs in this mode.

## D5. Stable identity

- **Where offsets show today:** `.WHICH` (`mu_which`, `corelib.rs` 562)
  and `Mu.Str` (`Foo<1234>`, `fmt.rs` 714). Once objects move, an offset
  is no longer an identity. `t/spec/classes.raku` line 18 compares
  `"{$p}"` with `$p.WHICH.split('|')[1]`, and `Mu.Str` strings end up
  as Hash keys (hashes are keyed by Str).
- **The id table** is a sorted array of (reference, id) pairs in a GC
  heap object, grown fallibly. It does not live in the Rust heap,
  because the Rust-heap contract leaves programs 32 KiB there. An object
  gets an id from a counter the first time one is asked for.
- **Upkeep:**
  - the collector updates moved entries;
  - entries of dead objects are dropped when marking ends, before any
    block is reused;
  - eager `free` and `grow`'s relocation keep the table current;
  - a minor collection re-sorts the few young entries; compaction keeps
    the order.
- **In every profile, from M11,** so `.WHICH` reads the same with and
  without `moving`, and step 1's move-stress finds no offsets.
- **What changes for programs:** these strings show small numbers
  (`Foo<1>`) instead of offsets. Rakudo prints an opaque object id too.
  No transcript, difftest or known divergence prints an offset.

## D3. Old-space compaction (M14)

- **When:**
  - an allocation fails after a full collection although the free bytes
    would cover it (fragmentation);
  - `GC::compact()`, a new function in the `GC` module (ADR 0015 D5);
  - every collection in move-stress mode.

  Never from idle time without a measured reason (open question).
- **What moves:** objects in the RAM arena above the immortal boot
  prefix (ADR 0015 D7) and the young generation. The prefix never moves,
  and neither do image references or objects in flash (ADR 0021 D1).
  RAM copies of flash objects are ordinary old objects; ADR 0021's alias
  table is a root the collector updates.
- **How (the Compressor's scheme on the allocation table):**
  1. Mark as today.
  2. Build a forwarding table with one `u32` per allocation-table word
     (16 blocks), from 256-entry lookups like the sweep's (ADR 0015 D2).
     An object whose tail crosses a table word gives the next word a
     carry-in. The table takes heap/64 bytes (5 KiB for 320 KiB, 256 B
     for 16 KiB), placed in the first of these that fits:
     - the empty young generation;
     - the largest free run;
     - a fallible Rust-heap allocation;
     - one entry per four words in the idle 512 B mark stack.
  3. Update every reference:
     - the VM roots, through D1's slot visitor, and the root stack;
     - the live heap objects' traced words;
     - the dirty immortal objects, which marking never traces and so
       must be named here;
     - the inline caches;
     - the id table (D5) and ADR 0021's alias table.

     Then rebuild the remembered set.
  4. Slide the objects down in address order. The free lists and fit
     hints restart from the compacted heap, and the lazy sweep has
     nothing left.
- **Pause and its budget.** Compaction is its own `GcKind::Compact` in
  ADR 0015's interval log. It counts in the MMU, and its pause has its
  own budget (`compact_pause_us`): `max_pause_us` stays the budget for
  ordinary marking. ESTIMATE for 100 KB live on a Pico 2: mark 2.7 ms +
  update ~2 ms + slide ~0.5 ms ≈ 5-6 ms, against 2.7 ms for an ordinary
  pause today. It is rare by its triggers.

## D4. A young generation (M14, behind a gate)

- **Region:** a fixed `nursery_bytes` at the top of the GC heap, with a
  bump pointer. An object is young iff its reference is at or above the
  nursery's base. The size is set per board (0 turns it off) and
  measured in step 3.
- **The allocation table covers the nursery.** A bump allocation also
  writes HEAD and TAIL bits, so size lookups, `is_head`, `free`, `grow`,
  `try_word`, `objects()`, `verify` and full marking work on young
  objects unchanged. The fast path is a compare, an add and a table
  write, not the "compare and add" first estimated.
- **What goes there:** objects up to 4 blocks (64 B), which includes
  every boxed `Num` and 64-bit `Int`. These go to the old space instead:
  - `FRAME` and coroutine objects;
  - allocations made while the heap is locked;
  - larger objects.
- **Minor collection.** It runs when the bump pointer reaches the end.
  - **Room first.** A minor starts only when the old space has room for
    every young object in runs of up to 4 blocks. Otherwise a full
    collection runs first (young objects are marked in place, like old
    ones), with compaction if fragmentation is the cause, and then the
    minor. Promotion therefore never fails halfway through.
  - **Roots:** the VM roots, the root stack, the remembered set, the
    active chain's frames (below), and the chains detached since the
    last minor.
  - **Copying:** survivors are promoted at their first survival into
    old-space runs, through the ordinary allocator (black above the
    sweep pointer, ADR 0003 R1). The scan queue is a link threaded
    through the vacated young copies (forwarding word, then link; every
    object has at least 16 B), since promoted objects land in scattered
    holes, not in Cheney's contiguous to-space.
- **Write barrier:** ADR 0015 D7's check in `set_word` generalises.
  Storing a young reference into an old object that is not yet dirty
  sets that object's dirty bit (1 bit per old block, heap/128 bytes).
  `grow`'s copy into a new old object dirties the new object.
- **Frames stay barrier-free; chains are tracked instead.** `set_reg`
  has no check.
  - **The active chain:** a minor scans its frames from the top down to
    a low-water mark, the lowest frame that has been active since the
    last minor. Its pause therefore does not grow with recursion depth.
  - **Detached chains:** a chain can leave the active path in several
    ways: a park in the scheduler, a generator resume (the resumer's
    frame goes into the coroutine's `RESUMER` word, `interp.rs` 2080), a
    `take`, or a `yield_now`. Every write of `vm.frame` that detaches a
    chain goes through one helper, `Vm::switch_chain`. That helper puts
    the chain's coroutine on a "detached since the last minor" list,
    whose chains the minor scans whole.
- **The gate (step 3), all of these on tier 1 and a Pico 2:**
  - tier-1 instruction counts of the Num programs (`spec-num`,
    `arith-strings`) fall by at least 30%;
  - the whole tier-1 suite's count grows by no more than 2% for the
    barrier;
  - the maximum pause, `minor_pause_us` at a deep recursion, the 10 ms
    MMU and edge latency are no worse on a Pico 2;
  - `num_add_us` is read as a median over three builds;
  - flash stays within the prototype's measured figure (D6).

  On a no-go D4 stays behind a feature, as ADR 0015 D8 did.

## D6. Size

- **Feature:** D3 and D4 sit behind a `moving` feature of `gc` and
  `vm-core`. D1, D2's hooks and D5 are always in.
- **Flash, ESTIMATE, to be replaced by prototype builds as in ADR 0015
  D8:**
  - D1: `Cx` keeps natives at three argument registers; the frame
    reloads and roots cost a few hundred bytes to ~2 KB. Step 1
    measures.
  - D5: ~0.5-1 KB.
  - D3: 3-5 KB.
  - D4: the barrier is inlined at every store. ADR 0015 D7's store
    check came with a +13,976 B step, and the incremental prototype's
    barrier cost +24.9 KB on the M33 and +27.8 KB on ARMv6-M. D4 is
    estimated at +8-20 KB until its prototype is built.
- **RAM code:** the RAM-placed interpreter loop grows with the inlined
  barrier (`pico*_ram_code_bytes`); the ports' `ram-func-allow.txt`
  lists the new calls.
- **RAM:**
  - the nursery is carved from the existing GC heap, not added;
  - the dirty bitmap is heap/128;
  - the forwarding table borrows space (D3);
  - the id table is on the GC heap.
- **Small boards:** `nursery_bytes = 0` with compaction on.

## D7. Tests and budgets

- **`compile_fail` doc tests** in `gc` and `vm-core` for what D1 refuses:
  - a `Local`, a `Vec<Local>` or a closure holding one across an
    allocation;
  - a `Root` used after its `restore`;
  - a `Local` from an accessor without `'g`;
  - a `Fresh` bound after a second allocation (a debug assertion, not a
    compile error).

  They follow the review's programs t01-t12.
- **Move-stress:** `just spec-move` (D2), with its gate subset.
- **A fragmentation program** in `t/qemu` (tier 1) and `t/hw`, tagged
  `requires moving`. It builds and drops strings of varying sizes and
  reports `GC::info`'s `largest-free` against free bytes when an
  allocation first fails. It is not a `t/spec` file, since every
  `t/spec` file must pass on every profile.
- **Budgets:**
  - `[rooting] raw_holders_max`;
  - `[gc.pico2] minor_pause_us` (at a deep recursion) and
    `compact_pause_us`;
  - the tier-1 Num icounts of D4's gate;
  - minor and compacting collections as their own kinds in the interval
    log, so `xtask mmu` counts them.

## Implementation plan

0. **Measure (before M11).**
   - Run the fragmentation program on tier 1 and a Pico 2.
   - Measure allocation's share of a Num add in tier-1 instructions.
   - Prototype the `Cx` boundary in one native module and count its
     instructions.
1. **M11: D1, D2, D5.** Retire the incremental prototype. Migrate crate
   by crate (`gc`, `vm-core`, `builtins`, then the ports and `tether`):
   the constructors, `Args`, `Ctl`, the slot visitor, the root walk.
   - Exit:
     - the gate passes, and `spec-move` passes with the partial mover;
     - `raw_holders_max` holds only the audited list;
     - tier-1 instruction counts within ±1%;
     - flash measured against D6.
   - M11 touches every native, so it runs with no other milestone in
     flight.
2. **M14: D3** behind `moving`.
   - Exit: `spec-move` passes with the real compactor; the fragmentation
     program passes; `compact_pause_us` measured on a Pico 2.
3. **M14: D4's prototype and its gate** (D4). On a no-go, D4 stays
   behind a feature.
4. **Docs:** amend ADR 0003, ADR 0015 D1/D7/D8, AGENTS.md's rooting
   rule, design.md's GC section and PROFILE.md's GC row.

## Rejected

- **Conservative stack scanning:** see D1 option 2.
- **A handle for every local:** see D1 option 3.
- **A semispace collector for the whole heap:** it halves usable RAM.
- **Cheney's scheme with a reserved to-space for the young
  generation:** it doubles the nursery's RAM. D4 threads its queue
  through the vacated copies instead.
- **Pinning frames instead of reloading `Exec.fr`:** pinned frames
  scattered through the heap would block compaction.
- **Keeping the incremental prototype:** see D1, "The incremental
  prototype".
- **`Global` handles now:** no embedder keeps a value.
- **Reference counting (mruby/c):** a cost on every store, and cycles
  need a backup collector anyway.
- **Size-segregated pools alone:** they delay fragmentation but do not
  undo it.

## Consequences

- **One large mechanical migration (M11).**
  - Every native's signature changes to `(vm, cx, args)`.
  - Constructors take roots; `Args` and `Ctl` carry no heap values.
  - Most code that reads the heap gains a token argument.
- **Missing roots in values kept as `Local` become compile errors.** The
  remaining raw words sit on an audited list with a lint, a ratchet and
  move-stress behind them.
- **Objects print differently.** `.WHICH` and `Mu.Str` show stable ids
  instead of offsets, in every profile.
- **The incremental prototype is deleted.**
- **Groundwork for later work.** Compaction and the young generation
  make a hibernation snapshot of the heap small and keep ADR 0021's
  flash objects untouched.

## Open questions

- Nursery size per board, and whether promotion should wait for a second
  survival (step 3).
- Whether `GC::compact` should also run at idle under ADR 0015's rule.
- The gate subset of `spec-move` and its time budget (step 1).

## Review

Two critics reviewed the proposed version on 2026-12-04: critic 0 on
the soundness of the Rust types and the collector algorithms, with
twelve standalone programs compiled by rustc 1.95.0; critic 1 on
project fit, cost and testing, against the repo. The reviser re-read
the cited code (`native.rs` 31-47 and 115-135, `interp.rs` 2072-2086,
the justfile's `incremental` recipes, critic 0's t01 and t02 programs
and their compiler output) and found each finding below as stated.

### Accepted

| Finding | Severity | Change |
| --- | --- | --- |
| c0 H1: the `reverse_of` example fails with E0502; a zero-sized token cannot read the root stack | high | the example binds in two statements and reads roots through the VM |
| c0 H2: `Fresh`, raw round trips and raw constructor arguments bypass the check; the core constructors have the `join_rooted` bug | high | `Fresh` epoch assert, private `Value` field, constructors take `Root`s, a `disallowed_types` lint and a ratchet; the claim reworded |
| c0 H3, c1 H1: `Args`, `Ctl` and the interpreter's helpers hold raw references, not only `Exec.fr` | high | `Args` and `Ctl` carry no heap values; the helpers re-read; the audited list named |
| c0 H4: generator resumes, `take` and `yield_now` detach chains outside the scheduler | high | `Vm::switch_chain` and a list of detached chains |
| c0 H5: young objects need allocation-table bits; promotion could fail halfway | high | table bits at bump allocation; room is checked before a minor starts |
| c1 H2: the flash estimate ignores what the store check and the incremental barrier cost | high | D6 re-estimated (+8-20 KB for D4) and replaced by prototype builds; a RAM-code line |
| c1 H3: `num_add_us` flips with flash layout | high | D4's gate uses tier-1 instruction counts; the Pico 2 figure is a median over builds |
| c0 M1: `grow` copies words past the barrier | medium | the new object is dirtied |
| c0 M2, c1 M2: D5 must precede any mover; `classes.raku` line 18 | medium | D5 moved into M11, in every profile |
| c0 M3: forwarding-table fallback, dirty immortal objects, carry-in | medium | D3's steps 2 and 3 |
| c0 M4: minor pauses scale with recursion depth | medium | a low-water mark; `minor_pause_us` at a deep recursion |
| c0 M5: the scan queue is not Cheney's | medium | a link through the vacated copies |
| c0 M6: `Root` is unchecked across `restore` | medium | `Root<'s>` branded by its `Mark` (critic 0's t12) |
| c1 M1: GC-stress is not in the gate; the trivial mover needs free space equal to live data | medium | `just spec-move` with a gate subset; a partial mover |
| c1 M3: a fifth native argument goes on the stack | medium | `Cx` carries the token and the HAL |
| c1 M4: an id table in the Rust heap fights the Rust-heap contract | medium | the id table lives on the GC heap |
| c1 M5: compaction pauses are not placed against the budgets | medium | `GcKind::Compact`, its own budget, counted in the MMU |
| c1 M6: ADR 0015 D1 and AGENTS.md are amended but not listed | medium | the header and step 4 |
| c1 M7: the incremental prototype is still built and tested | medium | deleted in step 1 |
| c0 L1: `Local` is not branded per VM | low | debug builds carry the heap id |
| c0 L2: elision ties results to `&self` | low | accessors name `'g`; the lint denied |
| c0 L3: poison needs quarantine; assert in `gc` | low | D2 |
| c0 L4, c1 L1: line, native and `list_items` counts; the Num low end | low | the Context's figures corrected and the missed patterns listed |
| c1 L2: `constw.rs` needs no change; `Memo` and the root walk do | low | D1's rules |
| c1 L4: `Vm::pending` is new | low | named as a new VM root |
| c1 L5: the fragmentation test cannot be a `t/spec` file | low | `t/qemu` and `t/hw`, tagged `requires moving`, read through `GC::info` |

### Accepted in part

| Finding | Change |
| --- | --- |
| c1 L3: `vm-capi` has no API, so `Global` is unneeded | `Global` is removed from the decisions and listed as Rejected for now; it returns with the first embedder that keeps a value |

### Added by the reviser

- **Milestones.** D1, D2 and D5 become M11, scheduled before ADR 0021's
  size work (M12), because both rewrite the `gc` accessors and M11
  touches every native. D3 and D4 become M14, after ADR 0022's port
  (M13).
