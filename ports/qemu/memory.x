/* Memory map for QEMU `-M mps2-an505` (Arm AN505: SSE-200, Cortex-M33).
 *
 * The CPU resets in the Secure state with VTOR_S = 0x1000_0000, and the
 * memory protection controllers in front of the SSRAMs reset with every block
 * Secure. So code and data use the Secure aliases (address bit 28 set):
 *
 *   0x1000_0000  ZBT SSRAM1, 4 MiB   (Non-secure alias 0x0000_0000)  "flash"
 *   0x3800_0000  ZBT SSRAM2+3, 4 MiB (Non-secure alias 0x2800_0000)  "data"
 *
 * QEMU loads the ELF segments straight into SSRAM1, so "flash" is plain RAM
 * here; it is treated as read-only to match the Pico 2's XIP flash, and it
 * is split like the Pico 2's (ports/rp2350/src/layout.rs):
 *
 *   FLASH    1 MiB at 0x1000_0000  the firmware (this ELF): VM, builtins, HAL
 *   PROGRAM  3 MiB at 0x1010_0000  the program partition: bytecode images,
 *                                  executed in place. tools/run-qemu loads
 *                                  the suite ELF (ports/qemu/suite) here.
 *
 * RAM is cut down to 512 KiB, the size of the RP2350's main SRAM, so heap,
 * stack and static budgets measured on tier 1 carry over to the board. The
 * firmware carves the GC heap and the Rust heap out of it (`src/heap.rs`);
 * the stack gets what is left.
 *
 * This file is the single source of truth for both ELFs: the suite crate's
 * linker script (suite/suite.x) INCLUDEs it for the PROGRAM region.
 */
MEMORY
{
  FLASH   : ORIGIN = 0x10000000, LENGTH = 1M
  PROGRAM : ORIGIN = 0x10100000, LENGTH = 3M
  RAM     : ORIGIN = 0x38000000, LENGTH = 512K
}

/* Bounds of the program partition, for the firmware (`src/suite.rs`). */
__program_start = ORIGIN(PROGRAM);
__program_end = ORIGIN(PROGRAM) + LENGTH(PROGRAM);
