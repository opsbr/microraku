# tools/test-run-qemu: needs more Rust heap than a booted VM leaves free on
# the board (`.raku` of a large array builds its text in a Rust String;
# ~47 KB here). Packed into the suite it would panic the firmware and end
# the run; tools/run-qemu must reject it on the host (rust_heap_limit) and
# still run the other programs. If `.raku` ever streams into the GC heap,
# replace this with another construct that needs a large Rust temporary.
my @a = 1..8000;
say @a.raku.chars;
