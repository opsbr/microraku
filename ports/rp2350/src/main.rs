//! microraku tier-2 firmware: Raspberry Pi Pico 2 (RP2350A) on Embassy.
//!
//! Today a skeleton that later hosts the VM:
//! - blinks the on-board LED (GPIO25) as a heartbeat,
//! - exposes a USB CDC-ACM serial console that echoes lines and answers `tap`
//!   with the smoke-test TAP stream (read by `tools/run-hw`),
//! - lays out flash for the program partition and littlefs (`layout`),
//! - reserves the RAM-placed function the VM dispatch loop will live in (`vm`).
//!
//! defmt logging over RTT is an optional cargo feature (`--features defmt`);
//! test output never depends on it. See docs/adr/0006-ports-and-runners.md.
#![no_std]
#![no_main]

extern crate alloc;

mod console;
mod heap;
/// Flash partition plan and RAM map; shared with `build.rs`. Most of it is
/// consumed by the program installer and littlefs, which do not exist yet.
#[allow(dead_code)]
mod layout;
mod vm;

use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::USB;
use embassy_rp::usb::{self, Driver};
use embassy_rp::{bind_interrupts, otp};
use embassy_time::Timer;
use embassy_usb::class::cdc_acm::{CdcAcmClass, State};
use embassy_usb::UsbDevice;
use port_common::smoke::{self, Case};
use static_cell::{ConstStaticCell, StaticCell};

#[cfg(feature = "defmt")]
use defmt_rtt as _;
use panic_probe as _;

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => usb::InterruptHandler<USB>;
});

/// USB vendor/product ID: the pid.codes test pair (VID 0x1209, PID 0x0001),
/// valid for private development only. Allocate a real PID before boards are
/// distributed. `tools/run-hw` finds the board by the strings below, not by ID.
const USB_VID: u16 = 0x1209;
const USB_PID: u16 = 0x0001;
const USB_MANUFACTURER: &str = "microraku";
const USB_PRODUCT: &str = "microraku-pico2";

/// LED half-period of the heartbeat blink.
const BLINK_MS: u64 = 500;

/// The largest single block the smoke test allocates: most of the heap.
const LARGE_BLOCK: usize = heap::HEAP_SIZE - 16 * 1024;

/// Smoke cases reported by the console's `tap` command.
const CASES: &[Case] = &[
    Case::new("boot", smoke::boot),
    Case::new("alloc", smoke::alloc_vec),
    Case::new("alloc-churn", smoke::alloc_churn),
    Case::new("alloc-large", || smoke::alloc_block(LARGE_BLOCK)),
    Case::new("alloc-leak-free", || smoke::leak_free(heap::used)),
    Case::new("ram-func", vm::ram_func_ok),
    Case::new("chip-id", || otp::get_chipid().is_ok()),
];

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    init_stack_limit();
    heap::init();
    let p = embassy_rp::init(Default::default());
    #[cfg(feature = "defmt")]
    defmt::info!("microraku-rp2350 booted");

    if let Ok(task) = blink(Output::new(p.PIN_25, Level::Low)) {
        spawner.spawn(task);
    }

    let mut config = embassy_usb::Config::new(USB_VID, USB_PID);
    config.manufacturer = Some(USB_MANUFACTURER);
    config.product = Some(USB_PRODUCT);
    config.serial_number = Some(serial_number());
    config.max_power = 100;
    config.max_packet_size_0 = 64;

    static CONFIG_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static BOS_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static CONTROL_BUF: ConstStaticCell<[u8; 64]> = ConstStaticCell::new([0; 64]);
    static CDC_STATE: StaticCell<State> = StaticCell::new();

    let mut builder = embassy_usb::Builder::new(
        Driver::new(p.USB, Irqs),
        config,
        CONFIG_DESC.take(),
        BOS_DESC.take(),
        &mut [], // no Microsoft OS descriptors
        CONTROL_BUF.take(),
    );
    let mut class = CdcAcmClass::new(
        &mut builder,
        CDC_STATE.init(State::new()),
        console::MAX_PACKET,
    );
    if let Ok(task) = usb_device(builder.build()) {
        spawner.spawn(task);
    }

    loop {
        class.wait_connection().await;
        // An error means the host disconnected; wait for the next one.
        let _ = console::session(&mut class, CASES).await;
    }
}

extern "C" {
    /// Lowest address of the stack region (top of `.uninit`), from cortex-m-rt.
    static _stack_end: u32;
}

/// Arms the Armv8-M stack limit (`MSPLIM`) at the bottom of the stack (the top
/// of the heap), so an overflow faults instead of corrupting the heap.
///
/// Not `embassy_rp::install_core0_stack_guard`: it writes `_stack_end` as is,
/// and `MSPLIM` ignores bits [2:0], so a 4-byte-aligned `_stack_end` would let
/// the stack overwrite the heap's last word before faulting.
/// [`port_common::stack::msplim_for`] rounds the limit up instead.
fn init_stack_limit() {
    // A linker symbol: only its address is meaningful.
    let limit = port_common::stack::msplim_for(core::ptr::addr_of!(_stack_end) as u32);
    // SAFETY: this runs first in `main`, with the stack pointer far above the
    // bottom of the stack region, so setting the limit cannot fault now.
    unsafe { cortex_m::register::msplim::write(limit) };
}

/// Runs the USB device state machine (enumeration, control requests).
#[embassy_executor::task]
async fn usb_device(mut device: UsbDevice<'static, Driver<'static, USB>>) -> ! {
    device.run().await
}

/// Heartbeat: shows the executor is alive even with no USB host.
#[embassy_executor::task]
async fn blink(mut led: Output<'static>) -> ! {
    loop {
        led.toggle();
        Timer::after_millis(BLINK_MS).await;
    }
}

/// The USB serial number: the RP2350's 64-bit chip ID in hex, so
/// `/dev/serial/by-id/` names each board stably and `runners.toml` can pin
/// one. Falls back to all zeros if OTP cannot be read.
fn serial_number() -> &'static str {
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let id = otp::get_chipid().unwrap_or(0);
    let buf = SERIAL.init([0; 16]);
    for (i, b) in buf.iter_mut().enumerate() {
        // Take the nibble for this digit, most significant first.
        let nibble = ((id >> (60 - 4 * i)) & 0xF) as u8;
        *b = match nibble {
            0..=9 => b'0' + nibble,
            _ => b'A' + nibble - 10,
        };
    }
    // Only ASCII hex digits were written.
    core::str::from_utf8(buf).unwrap_or("0000000000000000")
}
