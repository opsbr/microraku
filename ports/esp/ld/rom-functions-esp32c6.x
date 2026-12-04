/* The ESP32-C6's mask-ROM functions the firmware may call (ADR 0018 D8):
 * esp-rom-sys 0.1.5's ld/esp32c6/rom-functions.x without
 * `esp32c6.rom.libgcc.ld` and `esp32c6.rom.rvfp.ld`, which assign the
 * float and 64-bit integer helpers (`__adddf3`, ...) to ROM addresses, so
 * that compiler-builtins provides them. build.rs writes this file as
 * `rom-functions.x` into its OUT_DIR: esp-rom-sys's `-lesp_rom_sys` is a
 * linker script that says `INCLUDE "rom-functions.x"`, and the linker finds
 * ours first because cargo passes the root package's `-L` before
 * esp-rom-sys's (observed, not documented; the post-link check in
 * tools/check-esp-elf fails if it ever stops holding). The `rom/` paths
 * below resolve in esp-rom-sys's OUT_DIR. */
INCLUDE "rom/esp32c6.rom.api.ld"
INCLUDE "rom/esp32c6.rom.coexist.ld"
INCLUDE "rom/esp32c6.rom.heap.ld"
INCLUDE "rom/esp32c6.rom.ld"
INCLUDE "rom/esp32c6.rom.net80211.ld"
INCLUDE "rom/esp32c6.rom.phy.ld"
INCLUDE "rom/esp32c6.rom.pp.ld"
INCLUDE "rom/esp32c6.rom.spiflash.ld"
INCLUDE "rom/esp32c6.rom.version.ld"

INCLUDE "rom/additional.ld"
