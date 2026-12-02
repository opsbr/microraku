# An uncaught exception ends the program with exit status 1 on both sides.
# Its message goes to standard error (echoed into the TAP stream as `# !`
# lines), not to the compared standard output.
# qemu-exit: 1
say 'about to die';
sub deep($n) { $n ?? deep($n - 1) !! die "gave up at depth 0" }
deep(10);
say 'unreachable';
