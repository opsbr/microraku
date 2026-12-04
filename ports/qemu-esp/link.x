/* Linker script of both firmwares (`src/arch.rs` is the start-up code it
 * names): code and constants in FLASH, `.data` (with the RAM-placed
 * interpreter loop, `.data.ram_func.*`) copied to RAM at reset, then
 * `.bss` (zeroed) and `.uninit` (the static heaps, the safe-boot word; left
 * as it is). build.rs adds a second script per firmware that places the
 * guard and the stack (`_stack_start`, `_stack_end`, `__microraku_guard`).
 *
 * The symbols keep cortex-m-rt's names where ports/qemu's shared modules
 * read them: `__sdata`/`__edata` (ports/qemu/src/vm.rs, tools/run-qemu's
 * RAM-code report), `_stack_start`/`_stack_end` (stackmeter.rs).
 */
INCLUDE memory.x

ENTRY(_start)

SECTIONS
{
  .text ORIGIN(FLASH) :
  {
    KEEP(*(.text.microraku_start))
    *(.text.microraku_trap)
    *(.text .text.*)
  } > FLASH

  .rodata : ALIGN(4)
  {
    *(.srodata .srodata.*)
    *(.rodata .rodata.*)
    . = ALIGN(4);
  } > FLASH

  .data : ALIGN(16)
  {
    __sdata = .;
    *(.sdata .sdata.*)
    *(.data .data.*)
    . = ALIGN(4);
    __edata = .;
  } > RAM AT > FLASH
  __sidata = LOADADDR(.data);

  .bss (NOLOAD) : ALIGN(4)
  {
    __sbss = .;
    *(.sbss .sbss.*)
    *(.bss .bss.*)
    . = ALIGN(4);
    __ebss = .;
  } > RAM

  .uninit (NOLOAD) : ALIGN(16)
  {
    *(.uninit .uninit.*)
    . = ALIGN(16);
    __euninit = .;
  } > RAM

  /* gp-relative addressing: within reach of the small data. */
  PROVIDE(__global_pointer$ = __sdata + 0x800);

  /DISCARD/ : { *(.eh_frame .eh_frame_hdr) }
}

ASSERT(__sidata % 4 == 0, "link.x: .data's load address is not word-aligned");
ASSERT(_start_trap % 4 == 0, "link.x: the trap entry is not 4-byte aligned (mtvec)");
