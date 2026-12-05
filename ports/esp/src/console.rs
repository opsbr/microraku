//! The host link (ADR 0018 D5): the plain console and the framed tether
//! protocol, as a `board_runtime::Transport`.
//!
//! **USB-Serial-JTAG** (the C6, C3 and S3 boards; `cfg(console_usj)`): a
//! fixed-function CDC-ACM device (`303a:1001`, serial number = MAC) with a
//! 64-byte FIFO each way.
//!
//! - **Receive**: the peripheral's "packet received" interrupt moves bytes
//!   from the FIFO into [`RX`] (1 KiB, two tether frames), and
//!   [`Transport::read`] also drains the FIFO itself, so bytes left there
//!   while [`RX`] was full are picked up without a further interrupt. The
//!   host's writes are flow-controlled by USB (it waits while the FIFO is
//!   full), so nothing is lost.
//! - **Transmit**: [`Transport::write`] queues into [`TX`], a
//!   `board_runtime::txdrain::TxDrain` of 1 KiB (the drop policy), and
//!   [`tx_task`] drains it into the FIFO, at most 63 bytes per packet
//!   (`esp_logic::usj`: a 64-byte packet would not end the host's read).
//!   If the FIFO accepts nothing for
//!   50 ms while output waits (no host reads: the USJ cannot tell an open
//!   port on the C3 and S3), the console drops output and counts it
//!   (`INFO`'s `console-dropped`), and says so once a host reads again.
//!   Except in the boot grace (`txdrain::BOOT_GRACE_US`, 3 s from the
//!   first drain): then a stalled FIFO never enters drop mode, so the
//!   banner and an autorun program's first lines wait for the host to
//!   reopen the port after a reset. On the C3 and S3, where `connected`
//!   is SOF-based (true while the board is enumerated, with or without a
//!   terminal), a program that fills the 1 KiB ring and the runtime's
//!   8 KiB console queue (`board_runtime::console::TX_MAX`) in that window
//!   waits, until the grace ends and the drain enters drop mode or until
//!   `HOST_STALL_US` (2 s) passes without progress; on the C6 the host's
//!   DTR gates output first (low: discarded, never waits). Past the grace
//!   the VM waits on USB only within the 50 ms stall.
//! - **Connected**: on the C6 (`cfg(console_dtr)`), the host's DTR
//!   (`USB_SERIAL_JTAG_CHIP_RST_REG.USB_SERIAL_JTAG_DTR`, C6 TRM §32.3.2),
//!   as the Picos' CDC: while it is low, output is discarded. On the C3 the
//!   USJ has no line state: [`Transport::connected`] is "USB frames (SOF)
//!   seen in the last 100 ms", bus activity rather than an open port, and
//!   `senses_disconnect` is false (the drop policy covers a closed port).
//!   The frame number has 11 bits and wraps every 2.048 s, so the same
//!   number a whole wrap later keeps the last answer for one call
//!   (`esp_logic::usj::sof_connected`).
//! - **A wedged IN endpoint** (the C6): after an RTC watchdog's system
//!   reset the boot leaves the IN endpoint unable to take a byte with its
//!   FIFO empty, for good; [`start`] then re-attaches the USJ (pull-up off,
//!   a peripheral reset, pull-up on) before anything uses it.
//!
//! **UART0** (`esp32c3-qemu`, `esp32s3-qemu`; `cfg(console_uart0)`): the
//! chip's UART0 pins (the C3's GPIO21 TX and GPIO20 RX, the S3's GPIO43
//! and GPIO44) at 115200 baud, as Espressif QEMU's `esp32c3` and `esp32s3`
//! machines wire their first serial port. Receive as above, from the RX
//! FIFO interrupt (a full ring
//! stops listening until [`Transport::read`] made room); transmit straight
//! into the 128-byte TX FIFO, taking what fits (the runtime keeps the
//! rest). A UART has no line state: always connected.

use core::cell::RefCell;

use board_runtime::Transport;
use critical_section::{CriticalSection, Mutex};
use rp2_logic::bytering::ByteRing;

/// Bytes from the host not yet read by the runtime (two tether frames).
const RX_BYTES: usize = 1024;

static RX: Mutex<RefCell<ByteRing<RX_BYTES>>> = Mutex::new(RefCell::new(ByteRing::new()));

#[cfg(console_usj)]
pub use usj::{drain, start, Usj as Console};

#[cfg(console_uart0)]
pub use uart::{drain, start, Uart0 as Console};

#[cfg(console_usj)]
mod usj {
    use core::cell::Cell;

    use board_runtime::txdrain::TxDrain;
    use embassy_executor::SendSpawner;
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::signal::Signal;
    use esp_hal::interrupt::{InterruptHandler, Priority};
    use esp_hal::peripherals::USB_DEVICE;
    use esp_hal::usb::usb_serial_jtag::UsbSerialJtag;

    use super::*;
    use crate::clock;

    /// Bytes for the host not yet in the FIFO, with the drop policy (ADR
    /// 0018 D5: 1 KiB). The runtime keeps its own queue behind it.
    const TX_BYTES: usize = 1024;

    static TX: Mutex<RefCell<TxDrain<TX_BYTES>>> = Mutex::new(RefCell::new(TxDrain::new()));

    /// The runtime queued bytes in [`TX`].
    static TX_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

    /// The peripheral's registers (the register crate's types are not
    /// re-exported, so they are reached through esp-hal's singleton).
    macro_rules! regs {
        () => {
            USB_DEVICE::regs()
        };
    }

    /// Moves bytes from the RX FIFO into [`RX`] while both allow.
    fn pull_rx(cs: CriticalSection<'_>) {
        let r = regs!();
        let mut ring = RX.borrow_ref_mut(cs);
        while ring.len() < RX_BYTES && r.ep1_conf().read().serial_out_ep_data_avail().bit_is_set() {
            let b = r.ep1().read().rdwr_byte().bits();
            ring.push(&[b]);
        }
    }

    /// Writes bytes into the TX FIFO while it has room, at most
    /// `esp_logic::usj::PACKET_MAX` (63), and sends them (`WR_DONE`) as one
    /// short packet, so the host's read completes without a zero-length
    /// packet; returns how many.
    fn fifo_write(bytes: &[u8]) -> usize {
        let r = regs!();
        let n = esp_logic::usj::fill_packet(
            bytes,
            || r.ep1_conf().read().serial_in_ep_data_free().bit_is_set(),
            // SAFETY: a byte into the FIFO.
            |b| {
                r.ep1().write(|w| unsafe { w.rdwr_byte().bits(b) });
            },
        );
        if n > 0 {
            r.ep1_conf().modify(|_, w| w.wr_done().set_bit());
        }
        n
    }

    /// The TX FIFO has sent everything it was given.
    fn fifo_empty() -> bool {
        let s = regs!().in_ep1_st().read();
        s.in_ep1_wr_addr().bits() == s.in_ep1_rd_addr().bits()
    }

    /// The "packet received" interrupt.
    extern "C" fn on_rx() {
        critical_section::with(|cs| {
            pull_rx(cs);
            regs!()
                .int_clr()
                .write(|w| w.serial_out_recv_pkt().clear_bit_by_one());
        });
    }

    /// Re-attaches the USJ when the boot left its IN endpoint wedged
    /// (`esp_logic::usj::in_ep1_wedged`: on the C6 after an RTC
    /// watchdog's system reset, ADR 0018's "The C6 watchdog finding"):
    /// with D+'s pull-up off (the host sees the device leave), the
    /// peripheral is reset through PCR, which no other way clears (resetting
    /// the CDC IN async FIFO and `WR_DONE` were tried and did not), and the
    /// reset's defaults put the pull-up back, so the host enumerates a fresh
    /// device, as after a power-on. Never otherwise: resetting a working
    /// USJ would drop the host's session (esp-hal's driver avoids it too).
    #[cfg(feature = "esp32c6")]
    fn reattach_if_wedged() {
        let r = regs!();
        let wedged = esp_logic::usj::in_ep1_wedged(r.ep1_conf().read().bits(), r.in_ep1_st().read().bits());
        if !wedged {
            return;
        }
        let delay = esp_hal::delay::Delay::new();
        r.conf0().modify(|_, w| {
            w.pad_pull_override().set_bit();
            w.dp_pullup().clear_bit()
        });
        delay.delay_millis(esp_logic::usj::REATTACH_DETACH_MS);
        let pcr = esp_hal::peripherals::PCR::regs();
        pcr.usb_device_conf().modify(|_, w| w.usb_device_rst_en().set_bit());
        pcr.usb_device_conf().modify(|_, w| w.usb_device_rst_en().clear_bit());
        // The reset restored CONF0's defaults (pull-up on, no override);
        // say so explicitly in case the reset leaves CONF0 alone.
        r.conf0().modify(|_, w| {
            w.dp_pullup().set_bit();
            w.pad_pull_override().clear_bit()
        });
    }

    /// Sets up the USB-Serial-JTAG and starts [`tx_task`].
    pub fn start(usb: USB_DEVICE<'static>, spawner: SendSpawner) -> Usj {
        #[cfg(feature = "esp32c6")]
        reattach_if_wedged();
        let mut usj = UsbSerialJtag::new(usb);
        usj.set_interrupt_handler(InterruptHandler::new(on_rx, Priority::Priority1));
        usj.listen_rx_packet_recv_interrupt();
        // The driver stays configured (and its clock on) for the program's
        // life; the module drives the registers.
        core::mem::forget(usj);
        if let Ok(task) = tx_task() {
            spawner.spawn(task);
        }
        Usj {
            reported: Cell::new(false),
            #[cfg(not(console_dtr))]
            sof: Cell::new((0, 0)),
        }
    }

    /// Board to host: [`TX`] into the FIFO, at most every millisecond while
    /// output waits, every 10 ms in drop mode (polling for a reader).
    #[embassy_executor::task]
    async fn tx_task() -> ! {
        loop {
            let (pending, dropping) = critical_section::with(|cs| {
                let mut t = TX.borrow_ref_mut(cs);
                t.drain(clock::raw_us(), fifo_write);
                (t.pending(), t.dropping())
            });
            if pending > 0 {
                crate::timers::at(clock::raw_us() + 1_000).await;
            } else if dropping {
                crate::timers::at(clock::raw_us() + 10_000).await;
            } else {
                TX_READY.wait().await;
            }
        }
    }

    /// The main task's end of the link.
    pub struct Usj {
        /// What [`Transport::connected`] last reported.
        reported: Cell<bool>,
        /// The last USB frame number seen and when (raw µs): bus activity
        /// on the C3.
        #[cfg(not(console_dtr))]
        sof: Cell<(u32, u64)>,
    }

    impl Usj {
        /// True when the runtime has something to read: bytes, or a change
        /// of the connection it has not seen.
        pub fn input_pending(&self, cs: CriticalSection<'_>) -> bool {
            !RX.borrow_ref(cs).is_empty()
                || regs!()
                    .ep1_conf()
                    .read()
                    .serial_out_ep_data_avail()
                    .bit_is_set()
                || self.line() != self.reported.get()
        }

        /// The connection as the chip sees it (see the module docs).
        fn line(&self) -> bool {
            #[cfg(console_dtr)]
            {
                regs!().chip_rst().read().dtr().bit_is_set()
            }
            #[cfg(not(console_dtr))]
            {
                let frame = regs!().fram_num().read().sof_frame_index().bits() as u32;
                let (c, seen) = esp_logic::usj::sof_connected(
                    frame,
                    clock::raw_us(),
                    self.sof.get(),
                    self.reported.get(),
                );
                self.sof.set(seen);
                c
            }
        }
    }

    impl Transport for Usj {
        fn read(&mut self, buf: &mut [u8]) -> usize {
            critical_section::with(|cs| {
                pull_rx(cs);
                let n = RX.borrow_ref_mut(cs).pop(buf);
                pull_rx(cs);
                n
            })
        }

        fn write(&mut self, buf: &[u8]) -> usize {
            #[cfg(console_dtr)]
            if !self.line() {
                // Nobody listens: accept and drop.
                critical_section::with(|cs| TX.borrow_ref_mut(cs).clear());
                return buf.len();
            }
            let n = critical_section::with(|cs| TX.borrow_ref_mut(cs).push(buf));
            if n > 0 {
                TX_READY.signal(());
            }
            n
        }

        fn connected(&self) -> bool {
            let c = self.line();
            self.reported.set(c);
            c
        }

        fn senses_disconnect(&self) -> bool {
            cfg!(console_dtr)
        }

        fn flushed(&mut self) -> bool {
            let (pending, dropping) = critical_section::with(|cs| {
                let t = TX.borrow_ref(cs);
                (t.pending(), t.dropping())
            });
            dropping || (pending == 0 && fifo_empty())
        }

        fn output_dropped(&self) -> Option<u32> {
            Some(critical_section::with(|cs| TX.borrow_ref(cs).dropped()))
        }
    }

    /// Waits up to `max_us` until the host has everything queued (before a
    /// reset, so its last words reach it).
    pub fn drain(max_us: u64) {
        let end = clock::raw_us().saturating_add(max_us);
        let mut link = Usj {
            reported: Cell::new(false),
            #[cfg(not(console_dtr))]
            sof: Cell::new((0, 0)),
        };
        while clock::raw_us() < end && !link.flushed() {
            TX_READY.signal(());
            let next = clock::hal_us().saturating_add(1_000);
            crate::timers::sleep(Some(next), |_| false);
        }
    }
}

#[cfg(console_uart0)]
mod uart {
    use esp_hal::gpio::interconnect::{PeripheralInput, PeripheralOutput};
    use esp_hal::interrupt::{InterruptHandler, Priority};
    use esp_hal::peripherals::UART0;
    use esp_hal::uart::{Config, Uart, UartInterrupt};
    use esp_hal::Blocking;

    use super::*;
    use crate::clock;

    /// UART0, once [`start`] ran.
    static UART: Mutex<RefCell<Option<Uart<'static, Blocking>>>> = Mutex::new(RefCell::new(None));

    /// Moves received bytes into [`RX`] while both allow; returns whether
    /// bytes are left in the FIFO (the ring is full).
    fn pull_rx(cs: CriticalSection<'_>, uart: &mut Uart<'static, Blocking>) -> bool {
        let mut ring = RX.borrow_ref_mut(cs);
        let mut buf = [0u8; 32];
        loop {
            let room = (RX_BYTES - ring.len()).min(buf.len());
            if room == 0 {
                return uart.read_ready();
            }
            match uart.read_buffered(&mut buf[..room]) {
                Ok(0) => return false,
                Ok(n) => {
                    ring.push(&buf[..n]);
                }
                // A framing or overrun error: the bytes are gone; the
                // tether's CRC catches what it cut.
                Err(_) => {}
            }
        }
    }

    /// The RX interrupt (FIFO threshold or timeout).
    extern "C" fn on_rx() {
        critical_section::with(|cs| {
            if let Some(uart) = UART.borrow_ref_mut(cs).as_mut() {
                if pull_rx(cs, uart) {
                    // The ring is full: stop listening until `read` made room.
                    uart.unlisten(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
                }
                uart.clear_interrupts(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
            }
        });
    }

    /// Sets up UART0 on `tx` and `rx` (the chip's UART0 pins).
    pub fn start(
        uart0: UART0<'static>,
        tx: impl PeripheralOutput<'static>,
        rx: impl PeripheralInput<'static>,
    ) -> Uart0 {
        let Ok(uart) = Uart::new(uart0, Config::default()) else {
            panic!("UART0's default configuration");
        };
        let mut uart = uart.with_tx(tx).with_rx(rx);
        uart.set_interrupt_handler(InterruptHandler::new(on_rx, Priority::Priority1));
        uart.listen(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
        critical_section::with(|cs| *UART.borrow_ref_mut(cs) = Some(uart));
        Uart0
    }

    /// The main task's end of the link.
    pub struct Uart0;

    impl Uart0 {
        /// True when the runtime has bytes to read.
        pub fn input_pending(&self, cs: CriticalSection<'_>) -> bool {
            !RX.borrow_ref(cs).is_empty()
                || UART.borrow_ref(cs).as_ref().is_some_and(|u| u.read_ready())
        }
    }

    impl Transport for Uart0 {
        fn read(&mut self, buf: &mut [u8]) -> usize {
            critical_section::with(|cs| {
                let mut slot = UART.borrow_ref_mut(cs);
                let Some(uart) = slot.as_mut() else { return 0 };
                pull_rx(cs, uart);
                let n = RX.borrow_ref_mut(cs).pop(buf);
                if !pull_rx(cs, uart) {
                    uart.listen(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
                }
                n
            })
        }

        fn write(&mut self, buf: &[u8]) -> usize {
            critical_section::with(|cs| {
                let mut slot = UART.borrow_ref_mut(cs);
                let Some(uart) = slot.as_mut() else {
                    return buf.len();
                };
                if buf.is_empty() || !uart.write_ready() {
                    return 0;
                }
                uart.write(buf).unwrap_or(buf.len())
            })
        }
    }

    /// Waits up to `max_us` for the TX FIFO to empty (before a reset).
    pub fn drain(max_us: u64) {
        let end = clock::raw_us().saturating_add(max_us);
        while clock::raw_us() < end {
            let done = critical_section::with(|cs| {
                UART.borrow_ref_mut(cs)
                    .as_mut()
                    .is_none_or(|u| u.flush().is_ok())
            });
            if done {
                return;
            }
        }
    }
}
