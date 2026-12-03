//! The RP2040 (Raspberry Pi Pico): M6 step 5 (ADR 0014 D1, D4). Not
//! written yet; `build.rs` refuses `board-pico` before this module is
//! compiled. What goes here:
//!
//! - the two stacks: thread mode on the process stack (PSP) at the bottom
//!   of SRAM, entered through a `global_asm!` trampoline before `main`;
//!   handlers on the main stack (MSP) in SRAM5; PMSAv6 MPU no-access
//!   guards below both; the stack paint that classifies a lockup on the
//!   next (watchdog) boot;
//! - `stack_floor()`: `__microraku_thread_stack_bottom`;
//! - the boot ROM's float routines behind port-local `__aeabi_d*` shims
//!   (finite operands only, compiler-builtins otherwise), the ROM version
//!   check (v1, B0 silicon, has no doubles);
//! - safe boot's reset masks and the watchdog with RP2040-E1
//!   (`rp2_logic::chip::Chip::Rp2040`), clock and time;
//! - `serial_number()`: the flash's unique ID;
//! - pins: no pad isolation latch.

compile_error!("the RP2040 chip support (board-pico) is M6 step 5 of ADR 0014");
