# tools/test-run-qemu: exits 2 without a `qemu-exit` directive, identically
# on the host and on QEMU. tools/run-qemu must fail the run anyway.
say 'exiting with 2';
exit 2;
