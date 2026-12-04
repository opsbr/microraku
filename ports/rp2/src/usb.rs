//! The host link: USB CDC-ACM (embassy-usb) carrying the plain console and
//! the framed tether protocol (ADR 0010), as a `board_runtime::Transport`.
//!
//! The runtime is synchronous (thread mode); USB is async (one Embassy task
//! in the interrupt executor, [`usb_task`], running the device, a receive
//! loop, a transmit loop and a control-line loop). They meet in two
//! [`ByteRing`]s guarded by `critical-section`:
//!
//! - **Receive**: [`usb_task`] copies each OUT packet into [`RX`]; when it
//!   is full the task waits for [`RX_SPACE`] and the host's further packets
//!   are NAKed (USB flow control; nothing is dropped).
//! - **Transmit**: [`UsbTransport::write`] queues into [`TX`] and signals
//!   [`TX_READY`]; the task sends 64-byte packets, ending a run of full
//!   packets with a zero-length one so the host sees the data at once.
//!   `write` never blocks: it takes what fits, and the runtime's console
//!   decides what waits (framed replies) and what is dropped (plain output
//!   nobody reads).
//! - **Flush** (before a reset): an empty [`TX`] does not mean the host has
//!   the bytes. embassy-rp's `write_packet` returns as soon as the packet
//!   is in the endpoint's buffer, and the host takes it at its next IN
//!   token; a reset before that loses it (a `RESET` request's reply: 2 of
//!   40 `--reset`s on a Pico 2, 7 of 40 right after an `--install`, ADR
//!   0017's M8 status notes). So the task marks what it takes from [`TX`]
//!   as [`UNCONFIRMED`], and while [`FLUSH`] is asked for it sends a
//!   zero-length packet behind it: that write returns only once the
//!   endpoint is free, so the host has taken the packet before it.
//!   [`drain`] and [`Transport::flushed`] wait for that.
//! - **Connection**: DTR, from the CDC `SET_CONTROL_LINE_STATE` request
//!   (`ControlChanged::dtr`). A terminal or `microraku --board` sets it on
//!   open and clears it on close; a USB reset clears it. While it is clear,
//!   `write` discards everything, so an installed program never waits for
//!   a host that is not there, and [`TX`] is emptied so a reconnecting host
//!   does not get stale output before the banner. [`RX`] is kept: what a
//!   terminal sent before it closed is still read (`printf 'bootsel\r' >
//!   /dev/ttyACM0` works); the runtime's console then drops the
//!   unfinished line, so it never reaches the next terminal's input.
//!
//! Descriptors, from the board definition (`rp2_logic::boards::Usb`):
//! VID:PID `1209:0001` (pid.codes test PID: private use only),
//! manufacturer `microraku`, product `microraku-<board>`
//! (`microraku-pico2`, `microraku-pico`), serial number in hex: the
//! RP2350's chip ID, the RP2040's flash unique ID (what `picotool --ser`
//! matches in BOOTSEL)
//! (`crate::chip::serial_number`), so Linux names the port
//! `/dev/serial/by-id/usb-microraku_microraku-pico2_<ID>-if00`, which
//! `microraku --board auto` and `tools/run-hw` find by name.

use core::cell::{Cell, RefCell};

use board_runtime::Transport;
use critical_section::{CriticalSection, Mutex};
use embassy_futures::join::join4;
use embassy_rp::peripherals::USB;
use embassy_rp::usb::{Driver, InterruptHandler};
use embassy_rp::{bind_interrupts, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_usb::class::cdc_acm::{CdcAcmClass, ControlChanged, Receiver, Sender, State};
use rp2_logic::bytering::ByteRing;
use static_cell::{ConstStaticCell, StaticCell};

use crate::BOARD;

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => InterruptHandler<USB>;
});

/// USB vendor/product ID: the pid.codes test pair (VID 0x1209, PID 0x0001),
/// valid for private development only. Allocate a real PID before boards
/// are distributed. Tools find the board by the strings below, not by ID.
const USB_VID: u16 = BOARD.run.usb.vid;
const USB_PID: u16 = BOARD.run.usb.pid;
/// Must match `usb_prefix` in `tools/run-hw`; `microraku --board auto`
/// looks for `microraku` in the by-id name.
const USB_MANUFACTURER: &str = BOARD.run.usb.manufacturer;
const USB_PRODUCT: &str = BOARD.run.usb.product;

/// Full-speed bulk packet size.
const MAX_PACKET: usize = 64;

/// Bytes from the host not yet read by the runtime. Holds two tether
/// frames (522 bytes each, encoded).
const RX_BYTES: usize = 1024;
/// Bytes for the host not yet sent. The runtime keeps its own queue
/// behind this one (`board_runtime::console`).
const TX_BYTES: usize = 2048;

type UsbDriver = Driver<'static, USB>;

static RX: Mutex<RefCell<ByteRing<RX_BYTES>>> = Mutex::new(RefCell::new(ByteRing::new()));
static TX: Mutex<RefCell<ByteRing<TX_BYTES>>> = Mutex::new(RefCell::new(ByteRing::new()));
/// DTR: a host has the port open.
static CONNECTED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
/// The runtime made room in [`RX`].
static RX_SPACE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The runtime queued bytes in [`TX`], or asked for a [`FLUSH`].
static TX_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The transmit task took bytes from [`TX`] (set in the same critical
/// section) that the host may not have taken from the endpoint yet: a
/// packet waiting in the task or in the endpoint's buffer, or the
/// zero-length packet that ends a run of full ones.
static UNCONFIRMED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
/// A reset waits for the host to take everything ([`flushed`]): the
/// transmit task confirms [`UNCONFIRMED`] bytes with a zero-length packet.
static FLUSH: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));

/// Asks the transmit task to confirm what it sent ([`FLUSH`]) and returns
/// true once the host has everything written so far, or nobody listens.
fn flushed() -> bool {
    let done = critical_section::with(|cs| {
        FLUSH.borrow(cs).set(true);
        !CONNECTED.borrow(cs).get()
            || (TX.borrow_ref(cs).is_empty() && !UNCONFIRMED.borrow(cs).get())
    });
    if !done {
        TX_READY.signal(());
    }
    done
}

/// The thread-mode end of the link.
pub struct UsbTransport {
    /// What [`Transport::connected`] last reported: a change is input
    /// the runtime must see (banner on connect, plain mode on disconnect).
    reported: Cell<bool>,
}

impl UsbTransport {
    /// The link (the USB task must be running).
    pub fn new() -> UsbTransport {
        UsbTransport {
            reported: Cell::new(false),
        }
    }

    /// True when the runtime has something to read: bytes, or a change of
    /// the connection it has not seen.
    pub fn input_pending(&self, cs: CriticalSection<'_>) -> bool {
        !RX.borrow_ref(cs).is_empty() || CONNECTED.borrow(cs).get() != self.reported.get()
    }
}

impl Transport for UsbTransport {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = critical_section::with(|cs| RX.borrow_ref_mut(cs).pop(buf));
        if n > 0 {
            RX_SPACE.signal(());
        }
        n
    }

    fn write(&mut self, buf: &[u8]) -> usize {
        let n = critical_section::with(|cs| {
            if !CONNECTED.borrow(cs).get() {
                // Nobody listens: accept and drop.
                return None;
            }
            Some(TX.borrow_ref_mut(cs).push(buf))
        });
        match n {
            None => buf.len(),
            Some(n) => {
                if n > 0 {
                    TX_READY.signal(());
                }
                n
            }
        }
    }

    fn connected(&self) -> bool {
        let c = critical_section::with(|cs| CONNECTED.borrow(cs).get());
        self.reported.set(c);
        c
    }

    fn senses_disconnect(&self) -> bool {
        // DTR drops when the host's tty closes, including when the host
        // tool dies (the kernel closes its descriptors).
        true
    }

    fn flushed(&mut self) -> bool {
        flushed()
    }
}

/// Runs the USB device and the CDC-ACM link (never returns).
#[embassy_executor::task]
pub async fn usb_task(usb: Peri<'static, USB>, serial: &'static str) -> ! {
    let mut config = embassy_usb::Config::new(USB_VID, USB_PID);
    config.manufacturer = Some(USB_MANUFACTURER);
    config.product = Some(USB_PRODUCT);
    config.serial_number = Some(serial);
    config.max_power = 100;
    config.max_packet_size_0 = 64;

    static CONFIG_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static BOS_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static CONTROL_BUF: ConstStaticCell<[u8; 64]> = ConstStaticCell::new([0; 64]);
    static CDC_STATE: StaticCell<State> = StaticCell::new();

    let mut builder = embassy_usb::Builder::new(
        Driver::new(usb, Irqs),
        config,
        CONFIG_DESC.take(),
        BOS_DESC.take(),
        &mut [], // no Microsoft OS descriptors
        CONTROL_BUF.take(),
    );
    let class = CdcAcmClass::new(
        &mut builder,
        CDC_STATE.init(State::new()),
        MAX_PACKET as u16,
    );
    let (tx, rx, control) = class.split_with_control();
    let mut device = builder.build();
    // Every future loops forever.
    let (never, _, _, _) = join4(device.run(), receive(rx), transmit(tx), lines(control)).await;
    never
}

/// Host to board: OUT packets into [`RX`].
async fn receive(mut rx: Receiver<'static, UsbDriver>) -> ! {
    let mut packet = [0u8; MAX_PACKET];
    loop {
        rx.wait_connection().await;
        // An error means the device was reset or deconfigured.
        while let Ok(n) = rx.read_packet(&mut packet).await {
            let mut rest = &packet[..n];
            while !rest.is_empty() {
                let taken = critical_section::with(|cs| RX.borrow_ref_mut(cs).push(rest));
                rest = &rest[taken..];
                if !rest.is_empty() {
                    RX_SPACE.wait().await;
                }
            }
        }
    }
}

/// Board to host: [`TX`] in IN packets.
async fn transmit(mut tx: Sender<'static, UsbDriver>) -> ! {
    let mut packet = [0u8; MAX_PACKET];
    loop {
        tx.wait_connection().await;
        let mut last_full = false;
        loop {
            let (n, confirm) = critical_section::with(|cs| {
                let n = TX.borrow_ref_mut(cs).pop(&mut packet);
                let unconfirmed = UNCONFIRMED.borrow(cs);
                if n > 0 {
                    unconfirmed.set(true);
                }
                (n, FLUSH.borrow(cs).get() && unconfirmed.get())
            });
            if n == 0 {
                if last_full {
                    // End the transfer so the host delivers it now (this
                    // packet is owed too: it stays unconfirmed).
                    last_full = false;
                    if tx.write_packet(&[]).await.is_err() {
                        break;
                    }
                    continue;
                }
                if confirm {
                    // Returns once the host took the packet before it.
                    if tx.write_packet(&[]).await.is_err() {
                        break;
                    }
                    critical_section::with(|cs| UNCONFIRMED.borrow(cs).set(false));
                    continue;
                }
                TX_READY.wait().await;
                continue;
            }
            if tx.write_packet(&packet[..n]).await.is_err() {
                break;
            }
            last_full = n == MAX_PACKET;
        }
        // Disconnected: nothing is owed to a host that is gone.
        critical_section::with(|cs| UNCONFIRMED.borrow(cs).set(false));
    }
}

/// DTR changes: connect and disconnect.
async fn lines(control: ControlChanged<'static>) -> ! {
    loop {
        control.control_changed().await;
        let dtr = control.dtr();
        critical_section::with(|cs| {
            CONNECTED.borrow(cs).set(dtr);
            if !dtr {
                TX.borrow_ref_mut(cs).clear();
            }
        });
    }
}

/// The firmware cannot run on this chip (`why`; the RP2040's boot ROM v1,
/// ADR 0014 D4): starts no VM, says why to every host that opens the
/// port, and reads and drops its input. The watchdog stays fed; `bootsel`
/// is the way out (the BOOTSEL button, or `picotool reboot -u`).
pub fn refuse(why: &str) -> ! {
    let mut link = UsbTransport::new();
    let mut told = false;
    loop {
        let connected = link.connected();
        if connected && !told {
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
        }
        told = connected;
        let mut drop = [0u8; MAX_PACKET];
        while link.read(&mut drop) > 0 {}
        let next = crate::clock::hal_us().saturating_add(1_000_000);
        crate::timers::sleep(Some(next), |cs| link.input_pending(cs));
    }
}

/// Waits up to `max_us` until the host has taken everything queued
/// ([`flushed`]; before a reset, so its last words reach the host).
pub fn drain(max_us: u64) {
    let end = crate::clock::raw_us().saturating_add(max_us);
    while crate::clock::raw_us() < end && !flushed() {
        let next = crate::clock::hal_us().saturating_add(1_000);
        crate::timers::sleep(Some(next), |_| false);
    }
    critical_section::with(|cs| FLUSH.borrow(cs).set(false));
}
