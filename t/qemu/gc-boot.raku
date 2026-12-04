# The boot-only mark (ADR 0015 D9): one VM.request-garbage-collection
# before anything else, so the collection marks the boot set (the VM's
# classes, the builtins and the prelude) and almost nothing of the
# program. The firmware reports `# icount gc-boot-gc-max-mark` (budgets.toml
# [qemu]): the fixed part of every collection's mark, which ADR 0015 D7
# (boot objects out of the mark) targets.
VM.request-garbage-collection;
say 'collected';
