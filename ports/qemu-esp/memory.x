/* Memory map for QEMU `-M virt -bios none` (upstream QEMU, riscv32): the
 * RISC-V stand-ins for the ESP32-C6 and -C3 cores (ADR 0018 D12).
 *
 * `virt` has one DRAM at 0x8000_0000 (the lanes give it 16 MiB, `-m 16M`)
 * and executes from it in machine mode; there is no flash a program could
 * execute in place. As `ports/qemu` does on the AN505's SSRAM, "flash" is
 * plain RAM here, treated as read-only, and split like the boards' flash
 * plan (port_common::layout::ESP_4MB, the Pico 2's shape). With `-bios
 * none` QEMU's reset vector jumps to the start of DRAM, so the firmware
 * comes first:
 *
 *   FLASH    2 MiB at 0x8000_0000  the firmware (this ELF): VM, builtins, HAL
 *   PROGRAM  3 MiB at 0x8020_0000  the program partition of the suite
 *                                  firmware: bytecode images executed in
 *                                  place; tools/run-qemu loads the suite ELF
 *                                  (suite/) here.
 *   RAM      1 MiB at 0x8050_0000  statics, heaps, the guard and the stack.
 *                                  build.rs places the stack: the suite
 *                                  firmware gets the M33 suite firmware's
 *                                  512 KiB (so its icounts compare with the
 *                                  M33's), the tether firmware the C6's or
 *                                  the C3's split (esp-logic).
 *   QFLASH   4 MiB at 0x8080_0000  the tether firmware's NOR flash, emulated
 *                                  in software (ports/qemu/src/tether/flash.rs)
 *                                  over DRAM, which the tether lanes back
 *                                  with a host file
 *                                  (`-object memory-backend-file`): slots,
 *                                  headers and the prelude blob, which
 *                                  tools/test-qemu-tether loads with the
 *                                  prelude ELF (prelude/).
 *
 * Everything but QFLASH is RAM to the tether lanes' harness: it zeroes the
 * rest of the backing file before every power-on (a new QEMU), as a chip's
 * SRAM loses its contents, while QFLASH keeps them
 * (tools/lib/qemu-tether.bash). QEMU puts the device tree at the top of
 * the 16 MiB, above all of these.
 *
 * This file is the single source of truth for the ELFs: the suite and
 * prelude packages build ports/qemu's data-only crates, whose build
 * scripts read `../memory.x` of the package's own workspace.
 */
MEMORY
{
  FLASH   : ORIGIN = 0x80000000, LENGTH = 2M
  PROGRAM : ORIGIN = 0x80200000, LENGTH = 3M
  RAM     : ORIGIN = 0x80500000, LENGTH = 1M
  QFLASH  : ORIGIN = 0x80800000, LENGTH = 4M
}

/* The stack the firmware's code runs on (one stack: interrupts use it too,
 * as on the ESP chips). */
PROVIDE(__microraku_thread_stack_bottom = _stack_end);
PROVIDE(__microraku_thread_stack_top = _stack_start);

/* Bounds of the program partition, for the firmware (ports/qemu/src/suite.rs). */
__program_start = ORIGIN(PROGRAM);
__program_end = ORIGIN(PROGRAM) + LENGTH(PROGRAM);
/* Bounds of the tether firmware's emulated flash (ports/qemu/src/tether/flash.rs). */
__qflash_start = ORIGIN(QFLASH);
__qflash_end = ORIGIN(QFLASH) + LENGTH(QFLASH);
