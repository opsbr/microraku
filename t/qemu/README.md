# Tier-1 programs

Raku programs that `tools/run-qemu` (`just test-qemu`) runs on the microraku
VM on a Cortex-M33 under QEMU `mps2-an505`, the stand-in for the Pico 2.

For each program (these files, then the spec files that `spec-list.txt`
selects: today every `t/spec/*.raku`) the runner:

1. compiles it on the host (`microraku --compile`) into a bytecode image,
   next to the prelude image bundle (`microraku --compile-prelude`);
2. runs it on the host from source and from the images, which must agree,
   with the Rust-heap limit of the board (`runners.toml [qemu]
   rust_heap_limit`): a program that needs more fails here instead of
   panicking the firmware, and is not run on QEMU;
3. checks that it passes on the host: it exits 0 (or the status a
   `# qemu-exit: N` line among its leading comments names) and prints no
   top-level `not ok` without `# TODO`. Identical output on host and board
   proves nothing when both are wrong;
4. packs the images and the host's stdout and exit status into the program
   partition (`ports/qemu/suite`), which QEMU loads next to the firmware;
5. on the M33, runs it in a fresh VM from the images in place and reports
   `ok N - t/qemu/NAME.raku` only if stdout and exit status are identical
   to the host's.

Programs here are also echoed into the TAP stream (`# | ` lines for stdout,
`# ! ` for stderr) and report `# icount NAME N`: their exact instruction
count on the M33, a ratchet in `budgets.toml [qemu]`. Keep them
deterministic (no `rand`, no wall-clock time), inside `PROFILE.md`, and
small: tier 1 should stay around ten seconds. A program may exit non-zero
(`exit-status.raku`, `uncaught.raku`) when its header says so with
`# qemu-exit: N`.

`selftest/` holds programs the runner must *reject*; `tools/test-run-qemu`
(run by `just test-qemu` after the suite) feeds them to `tools/run-qemu`.

Run one program: `tools/run-qemu t/qemu/hello.raku`. List the default set:
`tools/run-qemu --list`.
