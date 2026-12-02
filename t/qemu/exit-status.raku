# Exit status propagation: `exit` ends the program with the given status,
# which the firmware compares with the host's (here 3, not 0).
# qemu-exit: 3
say 'before exit';
END { say 'END block' }
exit 3;
say 'never printed';
