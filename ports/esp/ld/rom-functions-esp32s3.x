/* The ESP32-S3's mask-ROM functions the firmware may call (ADR 0018 D8):
 * esp-rom-sys 0.1.5's ld/esp32s3/rom-functions.x without
 * `esp32s3.rom.libgcc.ld`, which assigns the float and 64-bit integer
 * helpers (`__adddf3 = 0x40002184`, ...) to ROM addresses, so that
 * compiler-builtins provides them (the LX7's FPU is single precision only;
 * Num is f64). `additional.ld` keeps the ROM's `memcpy` and friends, as on
 * the C3 and C6, so the S3 build needs no `compiler-builtins-mem`. See
 * rom-functions-esp32c6.x for how build.rs installs it and why the
 * post-link check exists. */
INCLUDE "rom/esp32s3.rom.api.ld"
INCLUDE "rom/esp32s3.rom.ld"
INCLUDE "rom/esp32s3.rom.version.ld"

INCLUDE "rom/esp32s3.rom.bt_funcs.ld"

INCLUDE "rom/additional.ld"
