# MicroRaku

**MicroRaku is not a full Raku implementation.** It is a Raku-family subset
with a defined profile (the "Pico profile", see [PROFILE.md](PROFILE.md)), in
the way mruby relates to Ruby. It does not aim to pass all of roast.

MicroRaku's VM runs on microcontrollers, first the Raspberry Pi Pico 2
(RP2350). Like MicroPython and PicoRuby, programs run on the board itself, with
a REPL and code reloading that need no firmware reflash.

```raku
use Board;

my $led    = Pin.new(25, :out);
my $button = Pin.new(15, :in, :pull-up);

react {
    whenever Supply.interval(0.5) { $led.toggle }
    whenever $button.falling       { say "pressed at {now}" }
}
```

## Status

Early development. See [docs/milestones.md](docs/milestones.md).

## Getting started

```sh
direnv allow          # or: nix develop
just gate             # type check + host tests
just repl             # host REPL
cargo run -p port-host -- --events examples/button.events examples/button.raku
```

The example above runs on the host against a fake board (`hal-fake`): a
virtual clock, and pin edges from an event script. `examples/button.raku`
is it with a 3-second end; add `--trace-pins` to see the LED's timeline.

The Nix flake is the reference environment; rustup plus the tools in
`flake.nix` on PATH also work.

## The playground

A Pico 2 in a browser tab: the board's own runtime and REPL built for
WebAssembly, with an editor and a drawing of the board whose LED blinks
(ADR 0017, [docs/playground.md](docs/playground.md)).

```sh
just playground         # builds the static site in target/playground/
just playground-serve   # http://127.0.0.1:8000/
```

It makes no request beyond its own files. It is built and served
locally only: publishing it is the maintainer's decision.

## Layout

- `crates/`: the core crates (`bytecode`, `parser`, `compiler`, `gc`, `vm-core`,
  `builtins`, `prelude`, `hal`), host-side crates (`hal-fake`, `port-host`,
  `xtask`), and `vm-capi` for C-based ports.
- `ports/`: target firmware (`qemu` for tier-1 tests, `rp2` for the Pico 2 and, from M6, the Pico; `common` for the board runtime they share; `wasm` for the browser playground).
- `web/`: the playground's page (plain JavaScript modules, no build step).
- `docs/design.md`: the design doc. `docs/adr/`: decisions.
- `AGENTS.md`: instructions for coding agents (and humans).

## License

MicroRaku is licensed under the **Artistic License 2.0**, the same as
[mutsu](https://github.com/tokuhirom/mutsu), roast and the Raku ecosystem;
see [LICENSE](LICENSE).

Vendored third-party code keeps its own license:

| Path | What it is | License |
| --- | --- | --- |
| `crates/vm-core/src/musl/` | `exp`/`log`/`pow` from musl (Arm optimized-routines) and `rem_pio2` from FreeBSD msun / Sun fdlibm via the Rust `libm` crate | MIT (Arm, `libm`); Sun's fdlibm notice, kept in each file's header |
| `third_party/roast/` | The official Raku spec test suite, fetched by `cargo run -p xtask -- roast-fetch` (development only, not in this repository) | Artistic-2.0 |
