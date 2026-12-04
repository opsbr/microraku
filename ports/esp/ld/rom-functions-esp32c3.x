/* The ESP32-C3's mask-ROM functions the firmware may call (ADR 0018 D8):
 * esp-rom-sys 0.1.5's ld/esp32c3/rom-functions.x without
 * `esp32c3.rom.libgcc.ld`, which assigns the float and 64-bit integer
 * helpers (`__adddf3`, ...) to ROM addresses, so that compiler-builtins
 * provides them. See rom-functions-esp32c6.x for how build.rs installs it
 * and why the post-link check exists. */
INCLUDE "rom/esp32c3.rom.api.ld"
INCLUDE "rom/esp32c3.rom.eco3.ld"
INCLUDE "rom/esp32c3.rom.ld"
INCLUDE "rom/esp32c3.rom.version.ld"

INCLUDE "rom/esp32c3.rom.bt_funcs.ld"
INCLUDE "rom/esp32c3.rom.eco3_bt_funcs.ld"

INCLUDE "rom/additional.ld"
