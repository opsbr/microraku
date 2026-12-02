# tools/run-qemu self-test programs

Programs that `tools/test-run-qemu` feeds to `tools/run-qemu` to check that
the runner *rejects* them: they are not part of the tier-1 suite
(`t/qemu/*.raku` only matches the directory above). Each file's header says
what the runner must report.
