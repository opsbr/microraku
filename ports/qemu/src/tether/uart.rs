//! The host link of the tether firmware: CMSDK APB UART0 of the AN505.
//!
//! QEMU connects UART0 to its first `-serial` backend; `tools/test-qemu-tether`
//! uses `-serial tcp:127.0.0.1:PORT,server=on,wait=off`, so the host's
//! `microraku --board tcp:127.0.0.1:PORT` talks to the board exactly as it
//! talks to a Pico 2's USB CDC port.
//!
//! * **Receive**: the RX interrupt ([`interrupt`], line [`Irq::Uart0Rx`])
//!   moves bytes from the UART into a static ring ([`RX_CAPACITY`] bytes,
//!   no allocation) inside a critical section; [`Uart0::read`] drains the
//!   ring. When the ring is full the handler leaves the byte in the UART:
//!   QEMU's UART holds one byte and takes the next from the socket only
//!   once that one is read, so a full ring pushes back on the host
//!   instead of losing data (a real UART would overrun; the tether link
//!   would then retransmit). [`Uart0::read`] also drains the UART itself,
//!   so a byte left there is picked up without a further interrupt.
//! * **Send**: [`Uart0::write`] writes while the transmitter has room and
//!   returns how much it took; the runtime keeps the rest queued. QEMU
//!   sends each byte to the socket at once (or drops it while no host is
//!   connected).
//! * **Connected**: a UART has no DTR, so [`Transport::connected`] is
//!   always true; the runtime's banner goes out at boot, to a connected
//!   host or to nobody.

use core::cell::RefCell;
use core::ptr::{read_volatile, write_volatile};

use board_runtime::Transport;
use cortex_m::interrupt::InterruptNumber;
use cortex_m::peripheral::NVIC;
use critical_section::{CriticalSection, Mutex};

/// CMSDK APB UART0, Secure alias (the core runs Secure; the peripheral
/// protection controllers reset with every port Secure).
const UART0: usize = 0x5020_0000;
const DATA: usize = UART0;
const STATE: usize = UART0 + 0x04;
const CTRL: usize = UART0 + 0x08;
const INTCLEAR: usize = UART0 + 0x0C;
const BAUDDIV: usize = UART0 + 0x10;

/// STATE: a byte waits in the transmitter.
const STATE_TX_FULL: u32 = 1 << 0;
/// STATE: a received byte waits to be read.
const STATE_RX_FULL: u32 = 1 << 1;
/// CTRL: transmit enable, receive enable, receive interrupt enable.
const CTRL_TX_RX_RXINT: u32 = 1 | 1 << 1 | 1 << 3;
/// INTSTATUS/INTCLEAR: the receive interrupt.
const INT_RX: u32 = 1 << 1;

/// The line rate: 115200 baud from the 20 MHz APB clock
/// ([`crate::cycles::CORE_HZ`]). QEMU does not model bit times (bytes move
/// as fast as the socket takes them), but the divider is set as hardware
/// needs it (16 or more).
const BAUD: u32 = 115_200;

/// Bytes the receive ring holds: more than the largest tether frame
/// (`port_common::proto::MAX_ENCODED`), so one request always fits.
pub const RX_CAPACITY: usize = 2048;

/// The SSE-200 external interrupt of UART0's receiver (AN505: UART0 RX is
/// line 32, TX 33, combined 42).
#[derive(Clone, Copy)]
#[repr(u16)]
pub enum Irq {
    /// CMSDK UART0 receive.
    Uart0Rx = 32,
}

// SAFETY: line 32 is UART0's receive interrupt on the AN505 (QEMU's
// `mps2-tz` wires it so), and the tether firmware's vector table has an
// entry for it.
unsafe impl InterruptNumber for Irq {
    fn number(self) -> u16 {
        self as u16
    }
}

/// A fixed-size byte ring.
struct Ring {
    buf: [u8; RX_CAPACITY],
    head: usize,
    len: usize,
}

impl Ring {
    const EMPTY: Ring = Ring {
        buf: [0; RX_CAPACITY],
        head: 0,
        len: 0,
    };

    fn push(&mut self, b: u8) -> bool {
        if self.len == RX_CAPACITY {
            return false;
        }
        self.buf[(self.head + self.len) % RX_CAPACITY] = b;
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        let b = self.buf[self.head];
        self.head = (self.head + 1) % RX_CAPACITY;
        self.len -= 1;
        Some(b)
    }
}

static RX: Mutex<RefCell<Ring>> = Mutex::new(RefCell::new(Ring::EMPTY));

fn read(reg: usize) -> u32 {
    // SAFETY: `reg` is one of UART0's word-aligned registers, always mapped
    // on the AN505; this module alone uses UART0.
    unsafe { read_volatile(reg as *const u32) }
}

fn write(reg: usize, value: u32) {
    // SAFETY: as in `read`.
    unsafe { write_volatile(reg as *mut u32, value) }
}

/// Moves received bytes from the UART into the ring while it has room.
fn drain(cs: CriticalSection<'_>) {
    let mut ring = RX.borrow_ref_mut(cs);
    while ring.len < RX_CAPACITY && read(STATE) & STATE_RX_FULL != 0 {
        ring.push(read(DATA) as u8);
    }
}

/// Enables the UART (115200 8N1 dividers, receive interrupt) and its
/// interrupt line. Call once at boot.
pub fn init() {
    write(CTRL, 0);
    write(BAUDDIV, crate::cycles::CORE_HZ as u32 / BAUD);
    write(INTCLEAR, 0xF);
    write(CTRL, CTRL_TX_RX_RXINT);
    // SAFETY: the handler only touches state behind `critical_section`, so
    // unmasking cannot break a critical section of the main code.
    unsafe { NVIC::unmask(Irq::Uart0Rx) };
}

/// The handler of [`Irq::Uart0Rx`]; the tether firmware's vector table
/// names it. Never allocates.
///
/// # Safety
///
/// Only the NVIC may call it.
pub unsafe extern "C" fn interrupt() {
    // Clear first: a byte that arrives after the drain raises it again.
    write(INTCLEAR, INT_RX);
    critical_section::with(drain);
}

/// True when received bytes wait (in the ring or in the UART); for the
/// sleeps' wake-up check, inside their critical section.
pub fn input_in(cs: CriticalSection<'_>) -> bool {
    RX.borrow_ref(cs).len > 0 || read(STATE) & STATE_RX_FULL != 0
}

/// The transport the board runtime talks to the host through.
pub struct Uart0;

impl Transport for Uart0 {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        critical_section::with(|cs| {
            drain(cs);
            let mut ring = RX.borrow_ref_mut(cs);
            let mut n = 0;
            while n < buf.len() {
                match ring.pop() {
                    Some(b) => {
                        buf[n] = b;
                        n += 1;
                    }
                    None => break,
                }
            }
            drop(ring);
            // Room again: take what waited in the UART.
            drain(cs);
            n
        })
    }

    fn write(&mut self, buf: &[u8]) -> usize {
        let mut n = 0;
        while n < buf.len() && read(STATE) & STATE_TX_FULL == 0 {
            write(DATA, u32::from(buf[n]));
            n += 1;
        }
        n
    }
}
