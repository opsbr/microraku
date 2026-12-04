//! Crash handling and safe boot on the ESP boards (ADR 0018 D10): the RTC
//! watchdog, the crash record, the panic and exception handlers, the boot
//! decision (the port-neutral `port_common::safeboot` policy, as on the
//! Picos), the BOOT-button gesture and refusals to start.
//!
//! - **Watchdog**: `esp_hal::init` disables all four watchdogs; [`start_watchdog`]
//!   re-arms the RTC watchdog (`LP_WDT` on the C6, `RTC_CNTL` on the C3)
//!   right after: stage 0, system reset, [`WATCHDOG_US`] (the RP2 port's
//!   period). [`feed`] reloads it from the main task only: before every
//!   interpreter slice and at least every second while the board sleeps
//!   (`crate::timers::sleep`). The super watchdog stays off.
//! - **Crash record**: two words in RTC FAST memory
//!   (`#[ram(unstable(rtc_fast, persistent))]`), the shared record and its
//!   check word (`esp_logic::crash`): it survives the resets a crash
//!   causes; after a power-on its check fails and it reads as none.
//! - **Crashes**: the panic handler records [`Cause::Panic`], the exception
//!   handler [`Cause::Fault`], or [`Cause::Overflow`] when the stack guard's
//!   trigger fired or the fault lies in the guard (`crate::guard`); the SP
//!   monitor records an overflow too. Each then writes its one line to
//!   UART0 and at most one short packet (63 bytes) to the USB-Serial-JTAG
//!   (no `core::fmt`; the record is what the next boot reports), waits at
//!   most 15 ms for both to leave the chip, and resets it.
//! - **Boot**: [`boot`] maps the chip's reset reason onto
//!   `port_common::safeboot::ResetKind` (`esp_logic::chip::Chip::reset_kind`,
//!   D10's table) and decides: after three crash resets in a row the
//!   installed program does not autorun once, and the banner says so.
//! - **The gesture** ([`gesture`]): the BOOT button is a strapping pin
//!   (held at reset it enters ROM download mode), so autorun is skipped by
//!   a press during the second after boot, never a hold at reset.
//! - **Refusing to start** ([`refuse`]: no third debug trigger, a foreign
//!   partition table, an MMU page size the map cannot use) is not a hang:
//!   the board repeats its sentence on the console every few seconds and
//!   keeps feeding the watchdog, so espflash and `--hard-reset` still
//!   reach it.

use core::cell::RefCell;
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::{BoardInfo, Transport};
use critical_section::Mutex;
use esp_hal::peripherals::RTC_TIMER;
use esp_hal::rtc_cntl::{Rtc, Rwdt, RwdtStage, RwdtStageAction};
use esp_hal::time::Duration;
use esp_logic::chip::UART_FIFO_LEN;
use port_common::safeboot::{self, Cause, Decision, LastReset, CRASH_LIMIT, STABLE_US};

use crate::clock;
use crate::console::Console;
use crate::CHIP;

/// Watchdog period, microseconds: generous next to the longest thing the
/// main task does without feeding it (a slice, a collection, a flash
/// erase).
pub const WATCHDOG_US: u64 = 8_000_000;

/// The crash record and its check word (`esp_logic::crash`).
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut CRASH: [u32; 2] = [0; 2];

/// The RTC watchdog, once started.
static RWDT: Mutex<RefCell<Option<Rwdt>>> = Mutex::new(RefCell::new(None));

/// Set when [`gesture`] saw the BOOT button.
static BUTTON_SKIP: AtomicBool = AtomicBool::new(false);

fn read_record() -> u32 {
    // SAFETY: plain words in RTC FAST memory; only the main task and the
    // crash paths (which never return) touch them.
    esp_logic::crash::decode(unsafe { addr_of!(CRASH).read_volatile() })
}

fn write_record(r: u32) {
    // SAFETY: as in `read_record`.
    unsafe { addr_of_mut!(CRASH).write_volatile(esp_logic::crash::encode(r)) }
}

/// Starts the RTC watchdog: on timeout, a system reset.
pub fn start_watchdog(rtc_timer: RTC_TIMER<'static>) {
    let rtc = Rtc::new(rtc_timer);
    let mut rwdt = rtc.rwdt;
    // `enable` writes stage 0 = system reset, the other stages off.
    rwdt.enable();
    rwdt.set_stage_action(RwdtStage::Stage0, RwdtStageAction::ResetSystem);
    rwdt.set_timeout(RwdtStage::Stage0, Duration::from_micros(WATCHDOG_US));
    rwdt.feed();
    critical_section::with(|cs| *RWDT.borrow_ref_mut(cs) = Some(rwdt));
}

/// Reloads the watchdog and keeps the stack guard's trigger enabled
/// (`crate::guard::reassert`); once the board has been up for
/// `port_common::safeboot::STABLE_US`, also clears the crash count. The
/// main task only.
pub fn feed() {
    critical_section::with(|cs| {
        if let Some(w) = RWDT.borrow_ref_mut(cs).as_mut() {
            w.feed();
        }
    });
    crate::guard::reassert();
    static STABLE: AtomicBool = AtomicBool::new(false);
    if !STABLE.load(Ordering::Relaxed) && clock::raw_us() >= STABLE_US {
        STABLE.store(true, Ordering::Relaxed);
        write_record(safeboot::stable());
    }
}

/// Decides this boot (autorun or safe boot) and records it.
pub fn boot() -> Decision {
    let code = esp_hal::system::reset_reason().map_or(0, |r| r as u8);
    let d = safeboot::decide(read_record(), CHIP.reset_kind(code));
    write_record(d.record);
    d
}

/// The safe-boot gesture (ADR 0018 D10): a BOOT press (GPIO9, low while
/// pressed) during the second after boot skips autorun once.
#[cfg(boot_button)]
pub fn gesture(d: Decision, boot: esp_hal::peripherals::GPIO9<'static>) -> Decision {
    use esp_hal::gpio::{Input, InputConfig, Pull};
    if !d.autorun {
        return d;
    }
    let button = Input::new(boot, InputConfig::default().with_pull(Pull::Up));
    let delay = esp_hal::delay::Delay::new();
    for _ in 0..100 {
        if button.is_low() {
            BUTTON_SKIP.store(true, Ordering::Relaxed);
            return Decision {
                autorun: false,
                ..d
            };
        }
        feed();
        delay.delay_millis(10);
    }
    d
}

/// The board's name for the banner and `HELLO`: says when this boot
/// follows a crash or skips autorun.
pub fn board_name(d: &Decision) -> &'static str {
    const _: () = assert!(CRASH_LIMIT == 3, "update the safe-boot banner");
    if !d.autorun && BUTTON_SKIP.load(Ordering::Relaxed) {
        return concat!(board_name!(), " (autorun skipped: BOOT was pressed)");
    }
    match (d.autorun, d.last) {
        (false, _) => concat!(
            board_name!(),
            " (safe boot: autorun skipped after 3 crash resets; \
             `microraku --board PORT --uninstall` removes the program)"
        ),
        (true, LastReset::Panic) => concat!(board_name!(), " (restarted after a panic)"),
        (true, LastReset::Fault) => concat!(board_name!(), " (restarted after a fault)"),
        (true, LastReset::Overflow) => {
            concat!(board_name!(), " (restarted after a stack overflow)")
        }
        (true, LastReset::Watchdog) => {
            concat!(board_name!(), " (restarted after a hang: watchdog)")
        }
        (true, LastReset::BrownOut) => concat!(board_name!(), " (restarted after a brown-out)"),
        (true, LastReset::Clean) => board_name!(),
    }
}

/// The board info for [`board_name`].
pub fn board_info(d: &Decision) -> BoardInfo {
    BoardInfo {
        name: board_name(d),
        firmware: env!("CARGO_PKG_VERSION"),
        identity: &crate::board::IDENTITY,
        bootsel: crate::BOARD.run.bootsel,
    }
}

/// Resets the chip on request (console `reset`, the host's `RESET`): not a
/// crash, so the crash count is cleared.
pub fn requested_reset() -> ! {
    write_record(safeboot::record(Cause::Requested, 0));
    esp_hal::system::software_reset()
}

/// A crash: records `cause` (keeping the crash count), says `what` on
/// UART0 and the USB-Serial-JTAG without waiting long, and resets.
pub fn crash(cause: Cause, what: &str) -> ! {
    let (_, crashes) = safeboot::parse(read_record());
    write_record(safeboot::record(cause, crashes));
    say(&[b"\r\nmicroraku: ", what.as_bytes(), b"; resetting\r\n"]);
    esp_hal::system::software_reset()
}

/// Writes `parts` to UART0 (waiting at most about 2 ms per byte for FIFO
/// room) and at most one short packet (63 bytes, `esp_logic::usj`) to the
/// USB-Serial-JTAG, through the registers: the drivers may be the ones
/// that failed. Then waits, at most `esp_logic::usj::CRASH_DRAIN_US`, until
/// UART0 has shifted out its last bit and the USJ's packet has left, since
/// the reset that follows clears UART0 (and may drop the packet).
fn say(parts: &[&[u8]]) {
    use esp_logic::usj::{
        in_ep1_idle, uart_tx_idle, CRASH_DRAIN_US, IN_EP1_ST, PACKET_MAX, UART_INT_CLR,
        UART_INT_RAW, UART_STATUS, UART_TX_DONE,
    };
    let uart = CHIP.uart0() as *mut u32;
    let usj = CHIP.usb_serial_jtag() as *mut u32;
    let mut usj_room = PACKET_MAX;
    // SAFETY: UART_INT_CLR_REG of UART0: clears the raw TX_DONE, which the
    // wait below reads (no handler uses it).
    unsafe { uart.add(UART_INT_CLR / 4).write_volatile(UART_TX_DONE) };
    for &part in parts {
        for &b in part {
            let mut spins = 100_000u32;
            // SAFETY: UART_STATUS_REG (offset 0x1C) and UART_FIFO_REG
            // (offset 0) of UART0, which the ROM set up; writing the FIFO
            // queues one byte.
            unsafe {
                while esp_logic::usj::uart_tx_count(uart.add(UART_STATUS / 4).read_volatile())
                    >= UART_FIFO_LEN
                    && spins > 0
                {
                    spins -= 1;
                }
                uart.write_volatile(u32::from(b));
            }
            // SAFETY: EP1 (offset 0) and EP1_CONF (offset 4, bit 1: the TX
            // FIFO has room) of the USB-Serial-JTAG.
            unsafe {
                if usj_room > 0 && usj.add(1).read_volatile() & 2 != 0 {
                    usj.write_volatile(u32::from(b));
                    usj_room -= 1;
                }
            }
        }
    }
    // SAFETY: EP1_CONF bit 0 (WR_DONE) sends what the FIFO holds.
    unsafe { usj.add(1).write_volatile(1) };
    // The bound is in time, with a spin count behind it in case the
    // timer is what failed.
    let end = clock::raw_us().saturating_add(CRASH_DRAIN_US);
    let mut spins = 2_000_000u32;
    while spins > 0 && clock::raw_us() < end {
        // SAFETY: reads of UART_STATUS_REG, UART_INT_RAW_REG and
        // USB_SERIAL_JTAG_IN_EP1_ST_REG.
        let done = unsafe {
            uart_tx_idle(
                uart.add(UART_STATUS / 4).read_volatile(),
                uart.add(UART_INT_RAW / 4).read_volatile(),
            ) && in_ep1_idle(usj.add(IN_EP1_ST / 4).read_volatile())
        };
        if done {
            break;
        }
        spins -= 1;
    }
}

/// The firmware cannot run (`why`): starts no VM, says why on the console
/// every few seconds, reads and drops its input, and keeps feeding the
/// watchdog, so the board stays reachable.
pub fn refuse(mut link: Console, why: &str) -> ! {
    loop {
        for part in [
            concat!(
                "microraku ",
                env!("CARGO_PKG_VERSION"),
                " on ",
                board_name!(),
                ": "
            )
            .as_bytes(),
            why.as_bytes(),
            b"\r\n",
        ] {
            link.write(part);
        }
        let mut drop = [0u8; 64];
        while link.read(&mut drop) > 0 {}
        let until = clock::hal_us().saturating_add(3_000_000);
        while clock::hal_us() < until {
            crate::timers::sleep(Some(until), |cs| link.input_pending(cs));
            while link.read(&mut drop) > 0 {}
        }
    }
}

/// The exception handler (esp-hal's trap entry calls it for every
/// exception; its own, which formats the trap frame, is off): a store
/// into the stack guard (trigger 2's breakpoint, or a fault address or SP
/// inside the guard) is a stack overflow, anything else a fault.
#[unsafe(no_mangle)]
extern "C" fn ExceptionHandler(_trap_frame: *const u8) -> ! {
    let mtval: u32;
    // SAFETY: reads a CSR.
    unsafe { core::arch::asm!("csrr {0}, mtval", out(reg) mtval, options(nomem, nostack)) };
    let sp = crate::heap::stack_pointer();
    let hit = crate::guard::trigger_hit();
    if esp_logic::guard::is_overflow(crate::heap::guard(), hit, mtval, sp) {
        crash(Cause::Overflow, "stack overflow")
    } else {
        crash(Cause::Fault, "fault")
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let sp = crate::heap::stack_pointer();
    if crate::heap::guard().contains(sp) {
        crash(Cause::Overflow, "stack overflow")
    }
    // The message when it needs no formatting, and where.
    let msg = info.message().as_str().unwrap_or("panic");
    let (file, line) = info.location().map_or(("?", 0), |l| (l.file(), l.line()));
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    let mut n = line;
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let (_, crashes) = safeboot::parse(read_record());
    write_record(safeboot::record(Cause::Panic, crashes));
    say(&[
        b"\r\nmicroraku: panic: ",
        msg.as_bytes(),
        b" at ",
        file.as_bytes(),
        b":",
        &digits[i..],
        b"; resetting\r\n",
    ]);
    esp_hal::system::software_reset()
}
