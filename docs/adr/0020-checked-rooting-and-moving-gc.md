# ADR 0020: Checked rooting and a moving collector

Status: Accepted as a design (2026-12-04) after two reviews ("Review"
at the end). **The work starts only with the maintainer's go-ahead:**
the standing go-ahead runs through M10 (`docs/milestones.md`), and the
go-ahead for M11 must confirm the choices listed under "Decisions for
the maintainer" below. No step of the plan, step 0 included, starts
before it. Plans milestone M11 "Checked rooting" (D1, D2, D5, and the
reference update of D3 step 3) and the moving half of milestone M14
"Moving collector" (D3, D4), both after M10. When implemented it
amends:

- ADR 0003: the rooting contract, a young generation, compaction, the
  store rule;
- ADR 0015:
  - D1, which rejected copying and generational collection because
    "moving breaks raw heap offsets held by Rust" and nobody had
    measured how many young objects die young. D1 here removes the first
    reason; D4's gate answers the second.
  - D7's store check and dirty bitmap. They live in the seal's array
    and test its threshold (`seal`, `seal_top`, `gc/src/heap.rs`), so
    they go with the seal when ADR 0021 D1 removes it in M12: from then
    on no board, host or playground build has a RAM boot prefix (ADR
    0021 has no fallback, its D3). Until then M11's partial mover reads
    them (D2). D4's old-to-young barrier (M14) is new code behind
    `young`, with its own bitmap; it does not reuse D7's.
  - D8: the incremental prototype is retired.
- ADR 0002's consequences: an object's `.WHICH` and default `.Str` stop
  showing its heap offset.
- AGENTS.md's rooting rule.
- The signature of every native (`vm_core::NativeFn`), of every
  continuation (`ContFn`), `CallReq` and `Ctl`.
- PROFILE.md's GC row (`GC::compact`).
- `just check`: a clippy run of one lint (D1, "Enforcement").
- ADR 0010 and ADR 0014 D7, as ADR 0021 D5 amends them: `HELLO`'s
  feature bit set gains `compact` and `young` bits, and the board
  definitions' feature set (`port_common::board`, ADR 0021) gains the
  same two (D6, D7).

It changes neither the value tags nor the bytecode format nor the
tether protocol's version: the two `HELLO` bits go into the bit set ADR
0021 D5 adds (M12), not into a new field.

### Decisions for the maintainer

The go-ahead for M11 confirms these, or changes them first:

1. **Order.** M11 before ADR 0021's M12, ADR 0022's M13 and this ADR's
   M14; and where ADR 0023's proposed M15 (Renesas) goes among them.
2. **What "no other milestone in flight" means** (step 1): proposed,
   no other code change to the core crates or the ports while M11 runs;
   hardware-only verification (M9b per board as boards arrive) goes on,
   and a fix it needs lands on M11's API.
3. **User-visible output:** `.WHICH` and `Mu.Str` print a small stable
   id (`Foo<1>`) instead of a heap offset (D5, amending ADR 0002's
   consequences), in every profile.
4. **Deleting ADR 0015 D8's incremental prototype** (D1, "The
   incremental prototype").
5. **Every native and continuation signature changes** (D1), in one
   milestone that freezes other code work (2).
6. **Costs every profile pays:** the id table on the GC heap (D5), and
   clippy's `disallowed_methods` in `just check` (D1).
7. **Which boards turn on `compact` and `young`** (D6), and so pay the
   forwarding table's reserved RAM (heap/64, D3) and the barrier's
   flash; PSRAM GC heaps (the S3's `gc-psram`) stay without both
   (D3). `young` goes only to chips whose gate passes (D4): a chip
   with no tier-2 board yet (today the Pico, the C6 and the C3) waits
   for one, and the S3, which has no instruction-counting lane, is
   judged on PaperS3 timings that may be too noisy to decide, in which
   case it stays without `young`.
8. **A new library function**, `GC::compact()` (D3), in PROFILE.md's
   In row, so on every board: it compacts where `compact` is built and
   is a full collection elsewhere.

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
  in the native tables, and 7 continuation functions (`ContFn`,
  registered in `corelib.rs` 29-35);
- **vm-core's operations,** the larger surface: about 291 functions in
  vm-core take a `Value` parameter (55 in builtins), among them
  `concat`, `repeat`, `negate`, `numify`, `smartmatch` and `str_value`.
  The interpreter reads their operands from registers (`r!`) and they
  hold them across their own allocations;
- 1,830 mentions of `Value`;
- 176 calls of `Vm::root` and 127 of `heap.save()`;
- 22 `let x = y.heap_ref();` bindings (raw `gc::Ref`s) in vm-core and
  builtins, and 5 eager `heap.free` calls;
- 18 `Vec<Value>`, 11 calls of `list_items`, 6 of `to_vec`, 8 of
  `rest()`, and 16 callers that pass accumulators to `seq_from`.

No effort figure exists for this migration; step 0 makes one by
migrating one native module and one vm-core module.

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
  (`object.rs` 751-778), `new_list_from` (`object.rs` 512) and
  `new_hash` (`hash.rs` 38-46).
- **The interpreter** keeps the current frame as a raw `Ref` in
  `Exec.fr` (40 uses) across instructions that allocate. Its helpers
  hold the same kind of copy: `make_closure` reads `fr` after
  allocating (`interp.rs` 1191), and `enter_frame` and `do_request`
  read `callee`, `src` and `state` after `alloc_obj` (1273-1284,
  1450-1476). `new_coro` (`coro.rs` 208-216) does the same.
  - Its `set!` writes an allocating op's result through `ex.fr` in the
    same instruction, right after the allocation (`interp.rs` 283-287;
    `NEG`, `SMATCH`, `NUMCMP`).
  - `deliver` (`interp.rs` 1497) holds the continuation frame as a
    `Ref` across the continuation, which may allocate, then reads its
    caller word and **frees** it.
  - `suspend_native` (1831) holds `ctl`, `callee` and an `ArgSrc`
    across `arg_lists`, `new_list_from` and `alloc_obj`;
    `finish_chain` (1914) holds its value.
- **vm-core's operations:** `Vm::concat` and `Vm::repeat` (`ops.rs`
  1432, 1466) root an operand and then copy from the local after
  `new_str_zeroed`; `mu_methods` (`corelib.rs` 577) collects a
  `Vec<Value>` and passes it to `new_list_from`.
- **Continuations:** `ContFn` is `fn(&mut Vm, &mut dyn Hal, Value,
  Value)` (`native.rs` 54): a raw state and result, and it allocates.
  `CallReq.cont` carries the state as `Option<(u16, Value)>`.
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
| D1 | Checked rooting: a move token, branded locals, scoped roots, no heap values in `Args`, `Ctl` or `CallReq`, a lint on the ways to make raw words | M11 |
| D2 | A move-stress mode: a partial mover with quarantined, poisoned copies, and the full reference update | M11 |
| D5 | Stable object identity, on the GC heap, in every profile | M11 |
| D3 | Sliding compaction of the old space, only when fragmentation or a program asks; a forwarding table reserved per board | M14 (its reference update: M11) |
| D4 | A young generation for small objects, behind a go/no-go gate per lane | M14 |
| D6 | Size: two features, `compact` and `young`, estimates from prototypes | M11, M14 |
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
- **`Root<'s>`,** a root-stack slot branded by a scope, and scopes are
  closures: `vm.scope(|vm, s| { let r = s.push(vm, x); .. })`. The
  brand `'s` is generative (a fresh, invariant lifetime per call, the
  GhostCell token's pattern), so a `Root` cannot leave its scope, and
  the scope restores the stack when the closure returns, on every exit
  path. A nested scope is opened from its parent, `s.scope(vm, |vm, s2|
  ..)`, which borrows `s` mutably: pushing onto an outer scope while an
  inner one lives does not compile, so the stack's LIFO order is a
  compile-time fact, not the debug assertion `RootMark` has today
  (`gc/src/roots.rs`). Outer roots stay readable inside (a `Root` is a
  brand, not a borrow of its scope). Today's idiom of restoring one
  `Copy` mark on every loop iteration becomes a nested scope per
  iteration. Roots are read through the VM: `vm.get(gc, r)`. The root
  stack lives in the heap inside `Vm`, so the token cannot read it.
  UNVERIFIED: the first review compiled a `Mark`-branded design (c0
  M6, t12), which the second review showed does not order nested marks
  (adr0020-9); step 0 compiles this one, the nesting and the `?` paths
  included, before step 1 starts.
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
type NativeFn = for<'c> fn(vm: &mut Vm, cx: &'c mut Cx, a: &Args)
    -> VmResult<Local<'c>>;
type ContFn = for<'c> fn(vm: &mut Vm, cx: &'c mut Cx, state: Root, result: Root)
    -> VmResult<Local<'c>>;
```

Today's `vm`, `&mut dyn Hal` (two words) and `&Args` use the four
argument registers of the AAPCS exactly. A fifth argument, even a
pointer to a zero-sized token, would go on the stack for every native
call. With `Cx` it is three registers. Step 0 measures the boundary on
tier 1.

- **The result is a `Local` branded by the context,** not a raw
  `Value`, so a native cannot compute its result, allocate, and then
  return the stale word: holding the result across a `&mut cx.gc` call
  does not compile. UNVERIFIED (step 0 compiles it): a higher-ranked
  fn pointer whose result borrows `cx`.
- **An early return of a read value meets NLL's "problem case #3".**
  A `Local<'c>` read through `&cx.gc` that is returned on one path
  keeps `cx.gc` borrowed for `'c` on every path, so a later `&mut
  cx.gc` allocation on another path does not compile (Polonius would
  accept it; stable 1.95.0 does not). `Vm::concat` has this shape
  (`Ok(sa)` or `Ok(sb)` on some branches, `new_str_zeroed` on another),
  and many natives return an argument early. The workaround: decide
  from reads that do not flow into the result (lengths, flags), and
  read the returned value inside the returning branch, from its root
  or register (`if bb == 0 { return Ok(vm.get(&cx.gc, ra)); }`).
  Step 0 compiles both shapes, the refused one as a `compile_fail`
  test and the workaround as a passing program.
- **Continuations** (`ContFn`) get the same context. Their state and
  the call's result arrive as roots: `CallReq.cont`'s state word goes
  in `req_roots`, as `Call`'s callee and arguments do (below), and the
  interpreter pushes the result before it calls the continuation.

### Before and after, for `reverse`

```rust
// Today: correct only because nothing moves.
fn reverse_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut items = vm.list_items(l); // raw words in a Rust Vec
    items.reverse();
    seq_from(vm, &items) // allocates while `items` is held
}

// D1: the source is a Root; the result is bound after the allocation.
fn reverse_of<'c>(vm: &mut Vm, cx: &'c mut Cx, l: Root) -> VmResult<Local<'c>> {
    let n = vm.list_len(&cx.gc, vm.get(&cx.gc, l));
    let f = vm.new_array(&mut cx.gc, n)?; // no Local is live here
    let out = cx.gc.bind(f);
    let src = vm.get(&cx.gc, l); // read again after the allocation
    for i in 0..n {
        let x = vm.list_get(&cx.gc, src, n - 1 - i);
        vm.array_set(&cx.gc, out, i, x); // a store, no allocation
    }
    Ok(out) // a Local: no raw word leaves the native
}
```

### Rules for what stays raw

A `Local` cannot cross an allocation. Raw words can still be held in
Rust, through `Fresh`, a `Local` turned back into a raw word, or a raw
argument (the review compiled each, c0 H2). So:

- **Constructors take `Root`s,** or root their inputs themselves and
  read them back from the root after allocating, never from the
  parameter. The five constructors above are fixed first.
- **vm-core's operations take handles, not words.** An operation that
  allocates (`concat`, `repeat`, `negate`, `smartmatch`, `str_value`,
  ...) takes its operands as register indices or `Root`s and reads them
  again after each allocation; one that never allocates may keep taking
  `Value`s (the token's `&Gc` says which is which).
- **`Args` holds no heap reference.** `ArgSrc::Regs` reads the caller's
  registers through `vm.frame`; `Flat`'s list and named hash live in
  `req_roots`.
- **`Ctl` and `CallReq` carry no heap value.**
  - `Throw` and `Yield` leave their value in a new VM root,
    `Vm::pending`.
  - `Call`'s callee, its arguments and its continuation's state go in
    `req_roots`, as its arguments already can.
  - `Reify` leaves the list to reify in its own VM root,
    `Vm::pending_reify`, set where the `Reify` is made and read once by
    the interpreter's suspend path. It does not name a root-stack slot:
    a function that restores its mark on the error path (`Vm::concat`
    does, and `str_value` reaches `need_elems` through `format`) would
    pop that slot, and the next push would reuse it (`gc/src/roots.rs`).
    `need_elems` and `need_all` (`object.rs` 848, 857) take `&mut self`
    for this; their 23 call sites follow (26 with vm-core's tests).
- **`gc::Ref` is a raw word too.** The rules above cover a held `Ref`
  as they cover a held `Value`: `free`, `grow` and the setters take a
  reference read after the last allocation, from `vm.frame`, a root or
  a `Local`. A stale `free` would free whatever now occupies the old
  block.
- **The audited raw holders** are only these, each re-reading after
  every allocation:
  - the interpreter's `Exec.fr`. It is reloaded from `vm.frame` through
    one helper **between an allocating call and the write of its
    result**, not after the instruction: `set!` on an arm whose op took
    `&mut Gc` writes through the reloaded frame. Arms that do not
    allocate keep `ex.fr`. The extra load per allocating instruction is
    measured in step 0;
  - the helpers named in the Context: `make_closure`, `enter_frame`,
    `do_request`, `new_coro`, and `deliver`, `suspend_native` and
    `finish_chain`. `deliver` reads the finished frame again from
    `vm.frame` after the continuation, before reading `F_CALLER` and
    freeing it.

  Step 1's migration list is this list plus the constructors, vm-core's
  operations and `mu_methods`.
- **Enforcement: on the ways to make a raw word, not on the type.**
  Clippy's `disallowed_types` cannot do it: it matches type paths
  written in the source, so it would fire on every `-> VmResult<Value>`
  and `Value::int(..)`, and never on an inferred `let v =
  a.pos(vm, 0);`. Instead:
  - `Value`'s field is private to `gc` and `vm-core`, and natives
    return a `Local` (above), so builtins have no reason to hold a raw
    word;
  - per-crate `clippy.toml` files list the escapes in
    `disallowed_methods`. In `builtins`: `Local::raw`,
    `Fresh::raw_unchecked`, `Local::from_raw_unchecked`,
    `Value::from_raw`, `Value::heap_ref` and `Heap::word`. In `vm-core`
    the first four only, since its object model reads heap words by
    design. Each audited use carries
    `#[allow(clippy::disallowed_methods)]` with a reason;
  - `just check` gains `cargo clippy -p gc -p vm-core -p builtins --
    -A clippy::all -D clippy::disallowed_methods`: that lint only, so
    clippy's other opinions do not enter the gate. Clippy already comes
    with the pinned toolchain (`rust-toolchain.toml`); no new
    dependency;
  - a ratchet, `[rooting] raw_holders_max`, counts the `allow`s (an
    xtask grep), so the list cannot grow unnoticed.

  The lint cannot see what an audited module does with a word it may
  read, nor vm-core's own accessors, which read heap words by design.
  D2's move-stress is the check for those.
- **The root walk updates slots.** `for_each_root!` reads copies of the
  root words (`let wk = $vm.wk`) and `Heap::collect` takes an iterator
  of words. A moving collector needs a visitor over mutable slots
  (`&mut u32`), added in step 1 with the partial mover (D2).
- **Values held in Rust structs** follow the same rule: `Memo {
  copies }` in `builtins/src/constant.rs` becomes a root. (Its `seen`
  keys are image words, which never move. The constant writer in
  `constw.rs` never allocates in the GC heap.)
- **Rust memory safety does not depend on D1; the heap's integrity
  does.** Every `gc` accessor is memory-safe for any `Ref` (`gc` crate
  docs), so a stale reference is never Rust undefined behaviour. But a
  stale read yields a wrong object, and a stale store, `free` or `grow`
  **corrupts the live object** that now occupies the old block. D1
  makes stale references rare and visible; D2 catches what the audited
  list lets through, and in debug builds `free`, `grow` and the setters
  assert that their target is not a quarantined block (D2).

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
- **The partial mover needs the whole reference update,** so it comes
  in M11, not M14: D3 step 3's list (the VM roots through the slot
  visitor, the root stack, the traced heap words, the inline caches'
  `class` and `target`, the dirty immortal objects of today's RAM boot
  prefix (until ADR 0021 removes it in M12, D3's rule 3), the id
  table, ADR 0021's alias table once it exists, and
  `gc`'s emergency reserve, `vm.rs` 700), with a forwarding entry per
  quarantined block. M14 adds only the sliding, the forwarding table
  and the triggers.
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
  - **Two parts:** the sorted main part, and an unsorted tail where
    ids given to young objects (D4) are appended. A lookup binary-searches
    the main part and scans the tail.
- **Upkeep:**
  - the collector updates moved entries;
  - entries of dead objects are dropped when marking ends, before any
    block is reused. Only references the collector owns can be dead:
    entries of objects it never marks, flash objects (`r >= ROM_BASE`,
    ADR 0021 D1) and, before M12 only, today's RAM boot prefix (ADR
    0015 D7's sealed objects), are kept, so a builtin type object's
    `.WHICH` never changes;
  - eager `free` and `grow`'s relocation keep the table current;
  - a minor collection drops the tail's dead entries, rewrites the
    survivors to their promoted references, sorts the tail and
    **merges** it into the main part (promoted objects land in
    scattered old holes, so their entries fall among old ones);
    compaction keeps the order.
- **Ids and out-of-memory.** Giving an id may grow the table, so it can
  fail. `.WHICH` and `Mu.Str` already allocate their result string, so
  they raise out-of-memory as today.
  - `Mu.Str` gives the id in place: `fmt_into` and `fmt_instance`
    (`fmt.rs` 151, 681; the `Mu.Str` path at 708-716) take `&mut self`
    and already return `FmtErr::Ctl`, so a failed growth leaves as the
    out-of-memory `Ctl`. No pre-pass. `mu_which` (`corelib.rs` 553)
    gives the id before it allocates its string.
  - Messages and error reports need no change. They go through
    `plain_str` (`&self`, `fmt.rs` 107; `exc.rs` 112-119, the hosts'
    and the board runtime's printed results), which prints only the
    class name of an instance, never an offset or an id, so reporting
    never grows the table. (Its doc comment says `Name<id>`; step 1
    corrects it.)
- **In every profile, from M11,** so `.WHICH` reads the same with and
  without `compact` and `young`, and step 1's move-stress finds no offsets.
- **What changes for programs:** these strings show small numbers
  (`Foo<1>`) instead of offsets. Rakudo prints an opaque object id too.
  No transcript, difftest or known divergence prints an offset.

## D3. Old-space compaction (M14)

- **When:**
  - an allocation fails after a full collection although the free bytes
    would cover it (fragmentation);
  - `GC::compact()`, a new function in the `GC` module (ADR 0015 D5).
    It exists in every profile (PROFILE.md's In row): where `compact`
    is built it runs a full collection, compacts and returns `True`;
    elsewhere (the PSRAM heaps, boards without `compact`) it runs a
    full collection, like `GC::collect`, and returns `False`. A program
    can call it on any board; only its effect on `largest-free`
    differs;
  - every collection in move-stress mode.

  Never from idle time without a measured reason (open question).
- **What moves:** every object in the RAM arena, the young generation
  included. M14 comes after M12, so no build has a RAM boot prefix any
  more (rule 3). Never moved: image references and objects in flash
  (offsets at or above ADR 0021's `ROM_BASE`). RAM copies of flash
  objects (ADR 0021's `make_writable`) are old objects, never young:
  D4's placement sends them to the old space. ADR 0021's alias table
  is a root the collector updates. (M11's partial mover, D2, runs before M12 and
  does not move today's RAM boot prefix.)
- **The rule ADR 0021 satisfies** (stated here so that both ADRs check
  the same thing):
  1. a reference into flash is `>= ROM_BASE`, above every arena, and is
     never young, moved, freed or pruned (D4, D5);
  2. a flash object holds no reference to a movable object except
     through its alias copy, which the alias table roots; so flash
     objects need no remembered set and are not traced;
  3. boot objects built in RAM exist only before M12: today's ADR 0015
     D7 prefix, immovable, whose stores D7's dirty bitmap tracks. Only
     M11's partial mover meets them, and only they are "dirty immortal
     objects". ADR 0021 removes the prefix, the seal and D7's check and
     bitmap in M12 (header), and has no fallback that builds boot
     objects in RAM (its D3), so from M12 on this case does not exist.
- **How (the Compressor's scheme on the allocation table):**
  1. Mark as today.
  2. Build a forwarding table with one `u32` per allocation-table word
     (16 blocks), from 256-entry lookups like the sweep's (ADR 0015 D2).
     An object whose tail crosses a table word gives the next word a
     carry-in. The table takes heap/64 bytes.
     - **It is reserved, not found.** Compaction runs when the free
       space is fragmented, which is exactly when a heap/64 run may be
       missing; the nursery is not empty then (D4's flow runs the full
       collection first), and the 512 B mark stack covers only 128 KiB
       of heap at one entry per four words (`MARK_STACK_LEN` = 64,
       `gc/src/heap.rs` 45). So a board with `compact` on reserves the
       table when the heap is created, counted in `[ram]` and taken
       from its GC heap.
     - **Where:** at the top of the GC heap's RAM, above the arena.
       The arena (`n_blocks`, every heap offset) ends where the
       reserve starts, so no reference can name the reserve, and D4's
       nursery is the arena's top `nursery_bytes`, directly below it
       (`nursery_end` is the arena's end). Sizes:
       ≈ 2.2 KiB on the Pico (143,936 B), 3.3 KiB on the C3 (218,912 B)
       and the S3's internal heap (216,656 B), 5 KiB on the Pico 2
       (320 KiB), 5.3 KiB on the C6 (349,392 B), 256 B for 16 KiB. The
       boards' `*_gc_free_after_boot_min` budgets fall by as much.
     - **If compaction cannot run** (a board without `compact`) or the
       allocation still fails after it, it is out-of-memory, as today.
     - **PSRAM heaps stay non-moving.** The S3's `gc-psram` build has
       an 8,388,608 B GC heap: a 128 KiB table, a 64 KiB dirty bitmap
       (D4) and a slide of megabytes over PSRAM, whose boot seal already
       takes 10.1 ms against 2.9 ms in internal RAM (ADR 0018, step 10).
       Its Rust heap is 213,152 B. `compact` and `young` are off for
       PSRAM heaps; turning them on needs windowed compaction and its
       own pause measurement (open question).
  3. Update every reference (the pass M11 already built for the
     partial mover, D2):
     - the VM roots, through D1's slot visitor, and the root stack;
     - the live heap objects' traced words;
     - in M11 only (before ADR 0021's M12), the dirty immortal objects
       of the RAM boot prefix, which marking never traces and so must
       be named here (rule 3); M12 removes this item with the seal;
     - the inline caches;
     - the id table (D5) and ADR 0021's alias table;
     - `gc`'s emergency reserve.

     Then rebuild D4's remembered set.
  4. Slide the objects down in address order. The free lists and fit
     hints restart from the compacted heap, and the lazy sweep has
     nothing left.
- **Pause and its budget.** Compaction is its own `GcKind::Compact` in
  ADR 0015's interval log. It counts in the MMU, and its pause has its
  own budget (`compact_pause_us`): `max_pause_us` stays the budget for
  ordinary marking. ESTIMATE for 100 KB live on a Pico 2: mark 2.7 ms +
  update ~2 ms + slide ~0.5 ms ≈ 5-6 ms, against 2.7 ms for an ordinary
  pause today. It is rare by its triggers. `compact_pause_us` is
  budgeted per board with `compact` on that tier 2 runs: the Pico 2 and
  the PaperS3's internal heap (`[gc.esp32s3-papers3]`), and the C6 and
  C3 when their boards arrive.

## D4. A young generation (M14, behind a gate)

- **Region:** a fixed `nursery_bytes` at the top of the GC heap's RAM
  arena (below D3's reserved forwarding table, which lies above the
  arena), with a bump pointer. An object is young iff `nursery_base <= r
  < nursery_end`, one unsigned compare (`r.wrapping_sub(nursery_base) <
  nursery_bytes`). "At or above the base" alone would make every flash
  reference young, since ADR 0021 puts flash at `ROM_BASE`, above every
  arena (D3, "The rule ADR 0021 satisfies"). The size is set per board
  and measured in step 3.
- **The allocation table covers the nursery.** A bump allocation also
  writes HEAD and TAIL bits, so size lookups, `is_head`, `free`, `grow`,
  `try_word`, `objects()`, `verify` and full marking work on young
  objects unchanged. The fast path is a compare, an add and a table
  write, not the "compare and add" first estimated.
- **What goes there:** objects up to 4 blocks (64 B), which includes
  every boxed `Num` and 64-bit `Int`. These go to the old space instead:
  - `FRAME` and coroutine objects;
  - allocations made while the heap is locked;
  - ADR 0021's `make_writable` copies of flash objects (a `LIST`, a
    `BUF`, a `HASH` header): a boot object that is written once is
    likely written again, and an old copy keeps the alias table out of
    a minor's roots (its copies' stores of young references go through
    the barrier like any old object's);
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
- **Write barrier:** a new old-to-young remembered set, checked in
  `set_word`'s `store_word`, where ADR 0015 D7's check was until M12
  (header). Storing a young reference into an old object that is not
  yet dirty sets that object's bit in a new bitmap (1 bit per old
  block, heap/128 bytes). `grow`'s copy into a new old object dirties
  the new object. Flash objects need no bit (rule 2 of D3). No RAM
  boot objects exist by M14 (rule 3), so this bitmap is the only
  remembered set a minor reads.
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
- **The gate (step 3), per chip.** A chip's boards get `young` only if
  its gate passes. Every gate has the same three parts: the Num
  benefit (at least −30%), the barrier's cost (at most +2%), and flash
  within the prototype's measured figure (D6); and every gate needs a
  tier-2 board of the chip, for what tier 1 cannot show.
  - **The counted tier-1 lanes:** the M33 (the Pico 2's stand-in), the
    v6m lane (the Pico's code), and the rv32imac and rv32imc lanes (the
    C6's and the C3's stand-ins, ADR 0018 D12). The Espressif QEMU lanes
    count no instructions: `tools/test-qemu-esp` drives both of them
    through `tools/run-hw`, which prints no `# icount` lines, and
    `budgets.toml` has no icount key for them (`runners.toml`'s
    `[qemu.esp32c3]` does run with `icount = "3"`, `[qemu.esp32s3]`
    without). They run the suite with `young` on (step 1's ESP checks)
    but judge nothing.
  - **A chip with a counted lane** (the Pico 2, the Pico, the C6, the
    C3) passes when all of these hold:
    - tier-1 instruction counts of the Num programs (`spec-num`,
      `arith-strings`) fall by at least 30%;
    - the whole tier-1 suite's count grows by no more than 2% for the
      barrier. On ARMv6-M this is likely to fail: ADR 0015's prototype
      measured its object-store test alone (its run "without the
      frame-store test", the relevant one for a frame-free barrier) at
      +5.41% on five t/qemu programs, against +0.76% on the M33;
    - flash stays within the prototype's measured figure (D6);
    - on a tier-2 board of that chip (a Pico 2 for the M33): the
      maximum pause, `minor_pause_us` at a deep recursion, the 10 ms
      MMU and edge latency are no worse, and `num_add_us` is recorded
      as a median over three builds.
  - **A chip with no tier-2 board fails its last item:** its boards
    build without `young` until a board of the chip runs tier 2, and
    the gate is run again then. Its tier-1 figures alone do not decide,
    since pauses, MMU and edge latency are what tier 1 cannot show.
    Today that is the Pico (no Pico 1 has run tier 2: `[gc.pico]` and
    `[hw.pico]` are all 0, "not measured"), the C6 and the C3 (no board
    attached, M9b). So on today's boards only the Pico 2 and the S3 can
    get `young` in M14.
  - **The S3,** which no counted lane stands in for, is judged on the
    PaperS3 alone. "Three builds" means three firmwares whose code
    layout differs and nothing else (step 3 picks how, for example a
    padding section of 0, 4 and 8 KiB linked ahead of the code), the
    same three ways with and without `young`; each figure below is the
    median of the three builds' readings (each build's reading the
    median of four `just test-hw` runs, as `[hw.esp32s3-papers3]`'s
    figures were taken), with `young` against without:
    - the Num benefit: `num_add_us` (`[hw.esp32s3-papers3]`; measured
      8.72-8.74 in M9's four runs of one build) falls by at least 30%;
    - the barrier's cost, the S3's stand-in for the suite's +2%: none
      of `num_base_assign_us`, `num_base_int_add_us`,
      `const_read_heap_us` and `const_table_runtime_build_us` (all in
      `[hw.esp32s3-papers3]`) grows by more than 2%. The first three
      are interpreter loops with no Num in them (an assignment, a
      small `Int` add, an array read with an `Int` sum), whose time is
      the loop and its stores, so what `young` adds to them is the
      store check and the larger code in the S3's flash cache. Whether
      they allocate anything at all (the loop itself) is not checked
      here; step 3 counts it on the host with `--print-allocs`, since
      a loop that allocates gains from `young` too and then shows a
      net figure. The fourth stores 4,096 list elements and allocates
      as it goes, so it shows the net by design;
    - flash stays within the prototype's measured figure (D6);
    - `[gc.esp32s3-papers3]`'s `max_pause_us` and `mmu_10ms_pct_min`
      (and their `_40k` twins), the new `minor_pause_us` at a deep
      recursion, and `[hw.esp32s3-papers3]`'s `edge_gc_latency_*` and
      `edge_idle_latency_*` are no worse.

    **What this can resolve.** At 240 MHz `num_base_assign_us` ≈ 3.25
    µs is ≈ 780 cycles per iteration, so 2% is ≈ 16 cycles;
    `const_table_runtime_build_us` measured 93.3 ms, 93,300 / 4,096 ≈
    22.8 µs ≈ 5,470 cycles per element, so 2% is ≈ 109 cycles. A store
    check of a few cycles per store therefore passes on the estimate:
    on the S3 this criterion catches a gross cost (a barrier path that
    leaves the cached code, a layout the barrier spoils), not the few
    cycles the counted lanes resolve. And it may not resolve even
    that: within one build `num_base_assign_us` spread 3.23-3.27
    (1.2%), but the spread between builds is not measured on the S3,
    and on the Pico 2 a layout change alone moved `num_add_us` between
    ≈ 13 and ≈ 28 µs (`[hw.pico2]`). So step 3 first makes the three
    builds without `young` and records each figure's spread, (max −
    min) / min. **If any of the four barrier figures spreads by more
    than 2%, the criterion cannot decide, and the S3 builds without
    `young`** (the fallback); an instruction-counting S3 lane would
    reopen it (open question).

  On a no-go for every chip D4 stays behind its feature, as ADR 0015 D8
  did; on a no-go for some chips their boards build without it.

## D6. Size

- **Features:** two cargo features of `gc` and `vm-core`, chosen per
  board definition:
  - `compact` (D3): the forwarding table, the slide, and
    `GC::compact`'s compaction (the function itself is in every
    profile: a full collection that returns `False` without the
    feature);
  - `young` (D4, which needs `compact`'s reference update but not its
    slide): the nursery and the barrier. Without `young` no barrier
    code is built, so a compaction-only board pays neither its flash
    nor its per-store cost.

  D1, D5 and D2's hooks are always in. The partial mover is built for
  move-stress only; the reference update comes with it and with either
  feature.
- **Builds that are not boards.** The root workspace's host crates
  that use the VM (`port-host`, `tether`, `vm-capi`) build `gc` and `vm-core`
  with both features once they exist (`compact` from step 2, `young`
  from step 3, whatever the boards' gate decides), so tier 0, `just
  spec-move` with the real compactor (step 2's exit) and the tether's
  compile-time VM run them; a workspace-wide cargo build unifies a
  crate's features across its dependents anyway. `just unit` also runs
  `gc`'s and `vm-core`'s own tests without them, the path of the
  boards without `compact`. The playground (`ports/wasm`) builds with
  the Pico 2's choice, the board its fake board stands in for
  (`hal_fake::BOARD_CHIP` is `rp2350`).
- **Flash, ESTIMATE, to be replaced by prototype builds as in ADR 0015
  D8:**
  - D1: `Cx` keeps natives at three argument registers; the frame
    reloads and roots cost a few hundred bytes to ~2 KB. Step 1
    measures.
  - D5: ~0.5-1 KB.
  - D3: 3-5 KB.
  - D4: the barrier is inlined at every store. ADR 0015's step 3 (D7:
    the seal, its store check and their verification) came with a
    +13,976 B step (`budgets.toml`); M12 removes that check with the
    seal (header); what that returns is not measured. The
    incremental prototype's
    barrier cost +24.9 KB on the M33 and +27.8 KB on ARMv6-M. D4 is
    estimated at +8-20 KB until its prototype is built.
- **RAM code:** the RAM-placed interpreter loop grows with the inlined
  barrier (`pico*_ram_code_bytes`); the ports' `ram-func-allow.txt`
  lists the new calls.
- **RAM:**
  - the nursery is carved from the existing GC heap, not added;
  - with `young`, the old-to-young bitmap is heap/128;
  - with `compact`, the forwarding table is reserved from the GC heap,
    heap/64 (D3);
  - the id table is on the GC heap.
- **Small boards:** `compact` without `young`. The Pico's v6m lane and
  a Pico 1's tier-2 run decide whether it gets `young` at all (D4's
  gate).
- **PSRAM GC heaps** (`gc-psram`): neither feature (D3).

## D7. Tests and budgets

- **`compile_fail` doc tests** in `gc` and `vm-core` for what D1 refuses:
  - a `Local`, a `Vec<Local>` or a closure holding one across an
    allocation;
  - a native's result `Local` held across an allocation;
  - a `Root` used outside its scope;
  - a push onto an outer scope while an inner one lives;
  - a `Local` from an accessor without `'g`;
  - a `Fresh` bound after a second allocation (a debug assertion, not a
    compile error).

  They follow the review's programs t01-t12.
- **Move-stress:** `just spec-move` (D2), with its gate subset.
- **A fragmentation program** in `t/qemu` (tier 1) and `t/hw`, tagged
  `# requires: feature compact`. It builds and drops strings of varying
  sizes and reports `GC::info`'s `largest-free` against free bytes when
  an allocation first fails. It is not a `t/spec` file, since every
  `t/spec` file must pass on every profile.
  - **The tag is ADR 0021 D5's.** Today's tags are `chip`, `gc-free`,
    `max-depth` and `pads` (ADR 0014 D8). M12 (ADR 0021 D5, step 3)
    gives the tests that need a firmware feature a `requires` tag, and
    `unmet` (`tools/lib/runner.bash`, called by `tools/run-hw`,
    `tools/run-qemu` and `tools/test-qemu-tether`) the device's feature
    list to check it against. M14 reuses both and adds two feature
    names, `compact` and `young`; this ADR writes the tag `# requires:
    feature compact`, in whatever form ADR 0021 fixes.
  - **Where the list comes from.** The same sources as M12's features,
    with two more bits. `tools/run-hw` (tier 2 and, through it,
    `tools/test-qemu-esp`) and `tools/test-qemu-tether` (its QEMU
    tether board answers `--info`) read it from `HELLO`'s feature bit
    set (ADR 0021 D5), which gains `compact` and `young` bits, as the
    board definitions' feature set gains the two features (header).
    The plain tier-1 lanes have no `HELLO` and no board:
    `tools/run-qemu` passes `unmet` only the chip today (`unmet
    "$root/$rel" rp2350 "" ""`). Each lane stands in for one board
    definition (the M33 lane for the Pico 2, v6m for the Pico, rv32imac
    and rv32imc for the C6 and the C3), so `tools/run-qemu` reads that
    definition's features with `xtask board`, builds the lane's
    firmware with them (as `MICRORAKU_QEMU_FEATURES` passes features
    today) and hands the same list to `unmet`; if M12 has already done
    this for its own features, M14 only adds the two names. One list
    decides both what is built and what is skipped.
  - **Its expected skips come in the same step.** `t/hw/expected-skips.txt`
    gets an entry for every board definition that runs the default set
    without `compact`: each ESP and QEMU board and its `-tethered` and
    `-psram` variants included (the PaperS3's tethered run failed a
    runner check for missing skips, ADR 0018 step 10). The same holds
    for any later program tagged `feature young`.
- **Budgets:**
  - `[rooting] raw_holders_max`;
  - `minor_pause_us` (at a deep recursion) and `compact_pause_us` for
    each board tier 2 runs with the feature on: `[gc.pico2]` and
    `[gc.esp32s3-papers3]` first;
  - the boards' `*_gc_free_after_boot_min`, lowered by the reserved
    forwarding table where `compact` is on (D3);
  - the tier-1 Num icounts of D4's gate, per counted lane (the M33,
    v6m, rv32imac and rv32imc lanes); the S3's gate adds no key, its
    figures (with and without `young`, and the spread over the three
    builds) go in `[hw.esp32s3-papers3]`'s comments;
  - minor and compacting collections as their own kinds in the interval
    log, so `xtask mmu` counts them.

## Implementation plan

0. **Measure, M11's first step** (it waits for the same go-ahead as
   the rest of M11; the M10 go-ahead does not cover it).
   - Run the fragmentation program on tier 1 and a Pico 2, on today's
     collector: it reports how far `largest-free` falls behind the free
     bytes (D7; its `feature compact` tag comes with M14).
   - Measure allocation's share of a Num add in tier-1 instructions.
   - Compile the scoped `Root` (D1, Types) and the `Local`-returning
     native signature as standalone programs, as the first review did,
     with `Vm::concat`'s shape: an early return of a read value beside
     an allocating path, refused as written and accepted with D1's
     workaround (D1, "The native boundary").
   - Prototype the `Cx` boundary in one native module and the handle
     operands in one vm-core module (`ops.rs`'s string operations), the
     frame reload of `set!` included. Count their tier-1 instructions.
   - Exit: an effort estimate for the whole migration, extrapolated
     from the two modules, and the measured cost of the reloads and of
     `Cx` against step 1's ±1%.
1. **M11: D1, D2, D5, and D3's reference update.** Retire the
   incremental prototype. Migrate crate by crate (`gc`, `vm-core`,
   `builtins`, then the ports and `tether`): the constructors, vm-core's
   operations, `Args`, `Ctl`, `CallReq`, the continuations, the audited
   holders (D1), the slot visitor, the root walk, and the reference
   update over every root kind (D2).
   - Exit:
     - the gate passes, and `spec-move` passes with the partial mover;
     - natives change in every firmware, so in `nix develop .#esp`:
       `MICRORAKU_REQUIRE_ESP=1 just check` (the S3 boards, Xtensa)
       and `just test-qemu`, whose Espressif QEMU lanes
       (`tools/test-qemu-esp`: `esp32c3`, `esp32s3`, `esp32s3 psram`)
       pass; `just test-wasm`; `just test-hw` on the boards attached
       (a Pico 2, the PaperS3);
     - `raw_holders_max` holds only the audited list, and `just check`
       runs the clippy lint;
     - tier-1 instruction counts within ±1% on the whole suite;
     - flash measured against D6.
   - **If the ±1% is missed,** M11 does not close on it: the cost is
     located per arm and per helper (step 0's figures say where to
     look) and moved off the hot arms. A cost that remains goes to the
     maintainer with its figures, to accept as a recorded re-base in
     `budgets.toml` or to send the design back.
   - M11 touches every native, so it runs with no other milestone in
     flight: no other code change to the core crates or the ports.
     Hardware-only verification (M9b per board) goes on; a fix it needs
     lands on M11's API. The maintainer confirms this reading
     ("Decisions for the maintainer", 2).
2. **M14: D3** behind `compact`.
   - Exit: `spec-move` passes with the real compactor; the fragmentation
     program passes on every board with `compact` and is skipped, as
     listed in `t/hw/expected-skips.txt`, on the others;
     `compact_pause_us` measured on a Pico 2 and the PaperS3; the ESP
     checks of step 1 pass (with the `gc-psram` build non-moving).
3. **M14: D4's prototype and its gate** (D4), per chip: the counted
   lane with a tier-2 board of its chip, and for the S3 the PaperS3,
   whose three builds without `young` are measured first, to know
   whether its 2% criterion can decide. On a no-go, D4 stays behind
   `young`; on a partial go, only the boards of the passing chips turn
   it on. A chip with no tier-2 board yet stays without `young` and is
   judged again when one runs.
4. **Docs:** amend ADR 0002's consequences, ADR 0003, ADR 0014 D8 and
   ADR 0021 D5 (two more feature names and `HELLO` bits), ADR 0015
   D1/D7/D8, AGENTS.md's rooting rule and its
   `just check` line (the clippy lint), design.md's GC section and
   PROFILE.md's GC row.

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

- **One large mechanical migration (M11),** which freezes other code
  work while it runs; step 0 gives its effort estimate.
  - Every native's signature changes to `(vm, cx, args)` and returns a
    `Local`; every continuation's to `(vm, cx, state, result)`.
  - Constructors take roots; vm-core's allocating operations take
    handles; `Args`, `Ctl` and `CallReq` carry no heap values.
  - Most code that reads the heap gains a token argument.
- **Missing roots in values kept as `Local` become compile errors.** The
  remaining raw words (`Value` and `gc::Ref`) sit on an audited list
  with a lint on their sources, a ratchet and move-stress behind them.
- **`just check` runs clippy,** for one lint.
- **Boards with `compact` lose heap/64 of GC heap** to the reserved
  forwarding table; PSRAM heaps stay non-moving.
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
- Compaction for PSRAM GC heaps (the S3's `gc-psram`, 8 MiB): windowed
  compaction with a bounded table, and its pause over PSRAM. Off until
  measured (D3).
- Whether to reserve the forwarding table only once a board's heap has
  fragmented (a lazy reserve), instead of at boot (D3).
- An instruction count for the S3: the Espressif QEMU `esp32s3` lane
  run with `-icount` and `tools/run-hw` printing `# icount`, with
  `[qemu]` keys for it, would give the S3 a counted lane and a finer
  barrier criterion than D4's PaperS3 timings.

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
| c0 H2: `Fresh`, raw round trips and raw constructor arguments bypass the check; the core constructors have the `join_rooted` bug | high | `Fresh` epoch assert, private `Value` field, constructors take `Root`s, a `disallowed_types` lint (replaced by `disallowed_methods` in the second review) and a ratchet; the claim reworded |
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
| c0 M6: `Root` is unchecked across `restore` | medium | `Root<'s>` branded by its `Mark` (critic 0's t12; replaced by closure scopes in the second review) |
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
| c1 L5: the fragmentation test cannot be a `t/spec` file | low | `t/qemu` and `t/hw`, tagged `requires moving` (now `feature compact`, second review), read through `GC::info` |

### Accepted in part

| Finding | Change |
| --- | --- |
| c1 L3: `vm-capi` has no API, so `Global` is unneeded | `Global` is removed from the decisions and listed as Rejected for now; it returns with the first embedder that keeps a value |

### Added by the reviser

- **Milestones.** D1, D2 and D5 become M11, scheduled before ADR 0021's
  size work (M12), because both rewrite the `gc` accessors and M11
  touches every native. D3 and D4 become M14, after ADR 0022's port
  (M13).

### Second review (PR #1, 2026-12-04)

Reviewers checked the PR against the code at 19571f7 and against ADR
0021; the fixer re-checked each finding against the current tree
(`interp.rs` 283-287, 1497-1550, 1831, 1914; `ops.rs` 1432, 1466;
`object.rs` 848, 857; `native.rs` 54, 74; `corelib.rs` 29-35, 577;
`gc/src/heap.rs` 45; `gc/src/roots.rs`; `tools/lib/runner.bash`'s
`unmet`; `budgets.toml`; ADR 0015's prototype figures; ADR 0018's step
10 note; ADR 0021 D1-D3) and found each as stated, except where noted.

| Finding | Severity | What changed |
| --- | --- | --- |
| adr0020-1: `disallowed_types` cannot refuse an inferred `let`, fires on every `-> VmResult<Value>`; clippy runs nowhere | major | D1 "Enforcement": `disallowed_methods` on the ways to make raw words (per-crate `clippy.toml`), natives and continuations return a branded `Local`, one-lint clippy run in `just check`, the ratchet counts the `allow`s; its limits stated |
| adr0020-2: `gc::Ref` holders (`deliver`'s stale `free`, `suspend_native`, `concat`, `repeat`, `mu_methods`) are outside the list and the lint; a stale `free` corrupts a live object | major | Context lists them; D1 covers `Ref` as a raw word, `free`/`grow`/setters take re-read references, `deliver` re-reads from `vm.frame`; the audited list and step 1's migration list grow; the memory-safety paragraph says a stale store or `free` corrupts a live object, with debug assertions against quarantined targets |
| adr0020-3: reloading `Exec.fr` after the instruction is too late, since `set!` writes the result in the same instruction | major | the reload sits between the allocating call and `set!`; its cost is measured in step 0 before the ±1% exit |
| adr0020-4: `Reify` naming a root slot breaks under restore-on-error; `need_elems` is `&self` | major | `Vm::pending_reify`, a dedicated VM root; `need_elems`/`need_all` take `&mut self` |
| adr0020-5: young test, D5 pruning and "dirty immortal objects" conflict with ADR 0021's flash at `ROM_BASE` and its "no dirty bitmap" | major | D3 states the rule ADR 0021 satisfies (flash `>= ROM_BASE` never young/moved/pruned; flash reaches RAM only through alias copies; RAM boot objects only before M12, with D7's bitmap, as corrected in round 2); D4's test is `base <= r < end`; D5 keeps entries the collector does not own; the header no longer says D7's set "becomes the general one". ADR 0021 is not edited here |
| adr0020-6: the forwarding table may find no space exactly when compaction triggers; the mark-stack fallback covers 128 KiB | major | the table is reserved per board at heap creation (figures per board), counted in `[ram]` and the free-after-boot budgets; out-of-memory as today when compaction cannot help; the found-space fallbacks are dropped |
| adr0020-7: one `moving` feature makes compaction-only boards carry the barrier; the gate ignores ARMv6-M | major | two features, `compact` and `young`; D4's gate per counted tier-1 lane (the M33, v6m, rv32imac and rv32imc lanes; as corrected in round 2, the Espressif QEMU lanes count nothing, and in round 3 the gate became per chip, with the S3 judged on PaperS3 timings), turned on per board. The finding's ADR 0015 figures were the wrong column: the relevant one is +5.41% on ARMv6-M (+0.76% M33), still above 2%, now quoted |
| adr0020-8: Accepted, though it decides the maintainer's choices | major (plausible) | Status: accepted as a design, starts only with the maintainer's go-ahead; "Decisions for the maintainer" lists the choices the go-ahead confirms |
| adr0020-9: branding by `Mark` does not order nested marks; consuming `restore` breaks the per-iteration idiom | minor | `Root<'s>` from generative closure scopes, nested scopes borrow the parent mutably, one scope per loop iteration; UNVERIFIED until step 0 compiles it |
| adr0020-10: `ContFn` and `CallReq.cont` left out; 7 continuations, not 4 | minor | `ContFn` takes `Cx` and roots, the state goes in `req_roots`; count corrected; header lists `ContFn` and `CallReq` |
| adr0020-11: the partial mover needs D3 step 3's whole reference update, scheduled for M14 | minor | the reference update (with the emergency reserve and quarantined blocks) moves into M11 (D2, step 1); M14 keeps the slide, the table and the triggers |
| adr0020-12: vm-core's ~291 operations taking `Value` are the larger surface; no effort figure; no action if ±1% is missed | minor | Context counts them; D1 rule for operations; step 0 prototypes one vm-core module and gives the estimate; step 1 says what happens on a miss |
| adr0020-13: promoted ids must be merged, not re-sorted; `.WHICH`/`Mu.Str` become fallible | minor (plausible) | an unsorted young tail merged at each minor; ids and out-of-memory specified (as corrected in round 2: `Mu.Str` gives ids in place in `fmt_instance`, and reports go through `plain_str` unchanged) |
| INT-3: M11's exit can pass with the S3 build broken; no ESP mention | major | step 1's and step 2's exits run `MICRORAKU_REQUIRE_ESP=1 just check` and `just test-qemu` in the esp shell (the Espressif QEMU lanes), `just test-wasm` and `just test-hw` on the attached boards |
| INT-8: compaction sized only for the Pico 2; the S3's 8 MiB `gc-psram` heap needs a 128 KiB table and a 64 KiB bitmap | minor | PSRAM heaps stay non-moving (D3, D6, open question); per-board table figures; `compact_pause_us` for the PaperS3 too |
| INT-9: new requirement tags need expected skips for every ESP board and variant | minor | D7: the `feature` tag is new (`unmet` learns it), and `t/hw/expected-skips.txt` gets its entries, ESP, QEMU, `-tethered` and `-psram` included, in the same step; step 2's exit checks them |
| INT-10: step 0 "before M11" reads as allowed under the M10 go-ahead | minor (plausible) | step 0 is M11's first step and waits for the same go-ahead |
| INT-2 (as it touches step 1): "no other milestone in flight" is undefined while M9b is open | major (plausible) | step 1 defines it as code changes to the core crates and the ports; hardware-only M9b verification goes on; a decision for the maintainer (2). `docs/milestones.md` is not edited here |
| Round 2: ADR 0020 named "ADR 0021's fallback" for RAM boot objects, which ADR 0021 now rejects (its D3) | major | a RAM boot prefix exists only before M12 (today's ADR 0015 D7 seal): the header, D2's update list, D5's kept entries, D3's "What moves", rule 3 and step 3's update list say so; M14's compactor moves the whole RAM arena |
| Round 2: nobody decided the fate of ADR 0015 D7's store check and dirty bitmap after M12 | major | ADR 0020's call (header): they share the seal's array and `seal_top` (`gc/src/heap.rs`), so they go with the seal in M12; M11's partial mover still reads them; D4's barrier is new code with its own bitmap; D6 says the +13,976 B was ADR 0015's whole step 3 (`budgets.toml`) |
| Round 2: D5's "the formatter is `&self`", the pre-pass and `Foo<?>` were wrong | major | re-checked: `fmt_into` and `fmt_instance` (`fmt.rs` 151, 681) take `&mut self` and return `FmtErr::Ctl`, so `Mu.Str` gives ids in place; reports go through `plain_str` (`fmt.rs` 107; `exc.rs` 112-119; `host.rs` 360), which prints only the class name, so no change there |
| Round 2: `GC::compact` undefined without `compact`, though in an In row | major | in every profile: compacts and returns `True` with the feature, a full collection returning `False` without it (D3, D6, decision 8) |
| Round 2: a `Local<'c>` result risks NLL problem case #3 (`Vm::concat`'s early `Ok(sa)` beside `new_str_zeroed`) | major | D1 names the pattern and the workaround (decide from reads that do not flow into the result, read the result inside the returning branch); step 0 compiles both shapes |
| Round 2: the gate's Espressif QEMU lanes count no instructions | major | re-checked (`tools/test-qemu-esp` via `run-hw`, no `# icount`; `[qemu.esp32s3]` without `-icount`; no ESP icount keys in `budgets.toml`): the gate counts on the M33, v6m, rv32imac and rv32imc lanes; the Espressif lanes only run the suite; the S3 needs its own PaperS3 figures or stays without `young` (D4, D7, step 3) |
| Round 2: stale cites; "31 callers" | minor | `object.rs` 751-778 and 512; `need_elems`/`need_all` have 23 call sites, 26 with vm-core's tests (fmt 1, list 4, ops 5, coro 1, interp 10, constant 2 = 23, + tests 3) |
| Round 2: where the reserved forwarding table sits | minor | above the arena at the top of the GC heap's RAM; the nursery is the arena's top, directly below it (D3, D4) |
| Round 2: the `feature` tag has no source on the plain tier-1 lanes | minor | `run-qemu` reads the stood-in board definition's `compact`/`young` with `xtask board`, builds the lane with them and passes the same list to `unmet`; `run-hw` and `test-qemu-tether` read `HELLO`. `unmet`'s callers corrected (`test-qemu-tether`, not `test-qemu-esp`) |
| Round 3: the S3's gate measured only the Num benefit, not the barrier's cost, which the counted lanes cap at +2% | major | D4: the S3's barrier criterion is four existing `[hw.esp32s3-papers3]` keys (`num_base_assign_us`, `num_base_int_add_us`, `const_read_heap_us`, `const_table_runtime_build_us`), each a median over three layout-varied builds, +2% at most, beside `num_add_us` −30%, flash, and named pause, MMU and edge keys. Its resolution is shown (2% ≈ 16 cycles of a 780-cycle loop iteration and ≈ 109 of a 5,470-cycle element build at 240 MHz, so it catches gross costs only), and since the S3's build-to-build spread is unmeasured, step 3 measures it first: a spread over 2% on any of the four means no `young` on the S3. An S3 icount lane is an open question; decision 7 says so; `docs/milestones.md`'s M14 row follows |
| Round 3: "no worse on that chip's tier-2 boards" is vacuous for chips with no tier-2 board (the Pico never ran on silicon; no C6 or C3 board attached) | minor | D4: a chip with no tier-2 board fails that item and builds without `young` until one runs tier 2, then the gate runs again; tier-1 figures alone do not decide. Today only the Pico 2 and the S3 can get `young` in M14 (D4, D6, step 3, decision 7, the M14 row) |
| Round 3: the M14 row's per-lane list had no flash term | minor | D4's gate lists flash for every chip; the M14 row too |
| Round 3: the `feature` tag "is new" though ADR 0021 D5 (M12) already adds a `requires` tag for features and a `HELLO` feature bit set; the header did not list the `HELLO` change | minor | D7 reuses ADR 0021's tag, `unmet` argument and `HELLO` bit set, adding `compact` and `young` bits; the header lists ADR 0010/0014 D7 as amended through ADR 0021 D5 and says the protocol's version does not change; step 4 amends ADR 0021 D5 |
| Round 3: D3 called `make_writable` copies "ordinary old objects", but D4's placement would make small ones young | minor | D4 sends `make_writable` copies to the old space (an old copy keeps the alias table out of a minor's roots); D3 says so |
| Round 3: which features the host and the playground build with | minor | D6: the host crates that use the VM build both features once they exist (tier 0, `spec-move`, the tether's compile-time VM); `just unit` also tests `gc` and `vm-core` without them; the playground takes the Pico 2's choice |
| Round 3: the second-review rows adr0020-7 and adr0020-13 contradicted the round-2 text | minor | both rows corrected in place, as adr0020-5 was |
| Round 3 (nit): the Espressif lanes' missing icount was blamed on `[qemu.esp32s3]`'s missing `-icount`, though `[qemu.esp32c3]` has `icount = "3"` | nit | D4: both lanes go through `tools/run-hw`, which prints no `# icount`, and `budgets.toml` has no ESP icount keys; the runner settings are stated for each lane |
