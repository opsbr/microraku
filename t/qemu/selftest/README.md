# tools/run-qemu self-test programs

Programs that `tools/test-run-qemu` feeds to `tools/run-qemu` to check that
the runner *rejects* them (or, for `deadlock.raku`, that host and board
agree on a deadlock): they are not part of the tier-1 suite
(`t/qemu/*.raku` only matches the directory above). Each file's header says
what the runner must report. A `# qemu-flags: late-alarm` header line,
honoured only here, makes the board fire every alarm 5 ms late
(`late-alarm.raku`).
