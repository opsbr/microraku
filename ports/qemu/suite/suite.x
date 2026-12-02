/* Linker script of the suite ELF: the suite bytes at the start of the
 * PROGRAM region (see ../memory.x, the single source of truth for the map),
 * nothing anywhere else. Every other input section is placed after it in
 * PROGRAM too, so a stray one can never land at address 0 (the non-secure
 * alias of the firmware's flash) and overwrite the firmware when loaded. */
INCLUDE memory.x

ENTRY(MICRORAKU_SUITE)

SECTIONS
{
  .microraku_suite ORIGIN(PROGRAM) :
  {
    KEEP(*(.microraku_suite))
  } > PROGRAM

  .text : { *(.text .text.*) } > PROGRAM
  .rodata : { *(.rodata .rodata.*) } > PROGRAM
  .data : { *(.data .data.*) *(.bss .bss.*) } > PROGRAM

  /DISCARD/ : { *(.ARM.exidx .ARM.exidx.* .ARM.extab.*) }
}

ASSERT(ADDR(.microraku_suite) == ORIGIN(PROGRAM),
       "the suite must start at the program partition");
