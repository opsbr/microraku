//! MicroRaku on the ESP boards (ADR 0018): the skeleton of step 3.
//!
//! It boots through espflash's ESP-IDF bootloader (the app descriptor
//! below), runs the CPU at the chip's maximum (`CpuClock::max()`: esp-hal
//! defaults to 80 MHz), gives the Rust heap the reclaimed region (ADR 0018
//! D7), starts esp-rtos (the Embassy integration and time driver) and
//! prints a banner on the board's console, again every few seconds. No ESP
//! chip has run it: it is built, linked and sized only (M9a), the first
//! run is the `esp32c3` QEMU lane (step 7) or a board (step 10).
//!
//! Step 5 replaces the banner loop with the board runtime: the console
//! transport and its drop policy, flash with the MMU map, the partition
//! check, the GC-heap carve and its guard, the watchdog, the crash record
//! and safe boot, the panic path, the LED, MMIO and `HELLO`.
#![no_std]
#![no_main]

use core::mem::MaybeUninit;

use esp_hal::clock::CpuClock;
use esp_hal::delay::Delay;
use esp_hal::timer::timg::TimerGroup;

esp_bootloader_esp_idf::esp_app_desc!();

mod board {
    include!(concat!(env!("OUT_DIR"), "/board.rs"));
}

/// The firmware's version.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Until step 5's panic path (crash record, UART0, reset): stop.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[global_allocator]
static HEAP: embedded_alloc::LlffHeap = embedded_alloc::LlffHeap::empty();

/// The Rust heap: the region the 2nd-stage bootloader used, free once the
/// app runs (`.dram2_uninit`).
#[esp_hal::ram(reclaimed)]
static mut RUST_HEAP: [MaybeUninit<u8>; board::RUST_HEAP_BYTES] =
    [MaybeUninit::uninit(); board::RUST_HEAP_BYTES];

/// The banner's text.
fn banner(out: &mut impl FnMut(&[u8])) {
    for part in [
        "\r\nmicroraku ",
        VERSION,
        " on ",
        board::BOARD,
        " (",
        board::CHIP,
        ", ",
        board::PROFILE,
        "): the ESP skeleton of ADR 0018 step 3; no runtime yet\r\n",
    ] {
        out(part.as_bytes());
    }
}

#[esp_hal::main]
fn main() -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    // SAFETY: called once, before any allocation; the region is ours.
    unsafe {
        HEAP.init(
            core::ptr::addr_of_mut!(RUST_HEAP) as usize,
            board::RUST_HEAP_BYTES,
        )
    };
    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);

    #[cfg(console_usj)]
    let mut write = {
        let mut usj = esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(p.USB_DEVICE);
        // At most 50 ms per stalled byte when no host reads (ADR 0018 D5's
        // drop policy comes with step 5); the USJ's blocking write would
        // wait forever.
        move |bytes: &[u8]| {
            for &b in bytes {
                let start = esp_hal::time::Instant::now();
                while usj.write_byte_nb(b).is_err() {
                    if start.elapsed().as_millis() > 50 {
                        return;
                    }
                }
            }
            let _ = usj.flush_tx_nb();
        }
    };
    #[cfg(console_uart0)]
    let mut write = {
        let mut uart = esp_hal::uart::Uart::new(p.UART0, esp_hal::uart::Config::default())
            .expect("UART0's default configuration")
            .with_tx(p.GPIO21)
            .with_rx(p.GPIO20);
        move |mut bytes: &[u8]| {
            while !bytes.is_empty() {
                match uart.write(bytes) {
                    Ok(n) => bytes = &bytes[n..],
                    Err(_) => return,
                }
            }
        }
    };

    let delay = Delay::new();
    loop {
        banner(&mut write);
        delay.delay_millis(5_000);
    }
}
