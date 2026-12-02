# tools/test-run-qemu: a Test-module program whose second test fails, the
# same way on the host and on QEMU. tools/run-qemu must fail the run anyway.
use Test;
plan 3;
ok 1, 'passes';
ok 0, 'fails everywhere';
todo 'a TODO failure does not count';
ok 0, 'expected to fail';
