//! The host link of the tether firmware: `virt`'s 16550 UART at
//! `0x1000_0000`, its interrupt (source 10) through the PLIC.
//!
//! QEMU connects it to its first `-serial` backend;
//! `tools/test-qemu-tether` uses `-serial tcp:127.0.0.1:PORT,server=on,wait=off`,
//! so the host's `microraku --board tcp:127.0.0.1:PORT` talks to the board
//! exactly as to a board's USB-Serial-JTAG port. The same contract as
//! ports/qemu's CMSDK UART (`ports/qemu/src/tether/uart.rs`):
//!
//! * **Receive**: the receive interrupt ([`interrupt`]) moves bytes from
//!   the UART's FIFO into a static ring ([`RX_CAPACITY`] bytes, no
//!   allocation) inside a critical section; [`Uart0::read`] drains the
//!   ring. The 16550's interrupt is a level (pending while a byte waits),
//!   so when the ring is full the handler turns the receive interrupt off
//!   and leaves the bytes in the UART, whose FIFO then pushes back on the
//!   host (QEMU takes no more from the socket); [`Uart0::read`] drains the
//!   UART itself and turns the interrupt on again.
//! * **Send**: [`Uart0::write`] writes while the transmitter takes bytes
//!   and returns how much it took; the runtime keeps the rest queued.
//! * **Connected**: no modem lines are read, so `Transport::connected`
//!   keeps its default (always true), as on ports/qemu.

use core::cell::RefCell;
use core::ptr::{read_volatile, write_volatile};

use board_runtime::Transport;
use critical_section::{CriticalSection, Mutex};

use crate::arch;

/// The 16550 of `virt` (byte-wide registers).
const UART0: usize = 0x1000_0000;
/// Receive buffer (read) / transmit holding register (write).
const RBR_THR: usize = UART0;
/// Interrupt enable.
const IER: usize = UART0 + 1;
/// FIFO control (write).
const FCR: usize = UART0 + 2;
/// Line control.
const LCR: usize = UART0 + 3;
/// Modem control.
const MCR: usize = UART0 + 4;
/// Line status.
const LSR: usize = UART0 + 5;
/// The divisor latch (with LCR.DLAB).
const DLL: usize = UART0;
const DLM: usize = UART0 + 1;

/// IER: received data available.
const IER_RX: u8 = 1;
/// LSR: a received byte waits.
const LSR_DR: u8 = 1;
/// LSR: the transmitter takes a byte.
const LSR_THRE: u8 = 1 << 5;
/// LCR: 8 data bits, no parity, one stop bit; and the divisor latch bit.
const LCR_8N1: u8 = 3;
const LCR_DLAB: u8 = 1 << 7;
/// FCR: FIFOs on and cleared, interrupt at one byte.
const FCR_ON: u8 = 0x07;
/// MCR: DTR, RTS and OUT2 (the interrupt gate of PC-style boards).
const MCR_ON: u8 = 0x0B;

/// The line rate: 115200 baud from a 1.8432 MHz clock (QEMU does not
/// model bit times; the divisor is set as hardware needs it).
const DIVISOR: u16 = 1;

/// The PLIC of `virt`.
const PLIC: usize = 0x0C00_0000;
/// The UART's interrupt source on `virt`.
const UART0_IRQ: usize = 10;
/// Source priority registers.
const PLIC_PRIORITY: usize = PLIC;
/// Enable bits of context 0 (hart 0, machine mode).
const PLIC_ENABLE: usize = PLIC + 0x2000;
/// Context 0's threshold and claim/complete registers.
const PLIC_THRESHOLD: usize = PLIC + 0x20_0000;
const PLIC_CLAIM: usize = PLIC + 0x20_0004;

/// Bytes the receive ring holds: more than the largest tether frame
/// (`port_common::proto::MAX_ENCODED`), so one request always fits.
pub const RX_CAPACITY: usize = 2048;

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

fn read8(reg: usize) -> u8 {
    // SAFETY: `reg` is one of the 16550's byte registers, always mapped on
    // `virt`; this module alone uses the UART.
    unsafe { read_volatile(reg as *const u8) }
}

fn write8(reg: usize, value: u8) {
    // SAFETY: as in `read8`.
    unsafe { write_volatile(reg as *mut u8, value) }
}

fn write32(reg: usize, value: u32) {
    // SAFETY: `reg` is one of the PLIC's word registers, always mapped on
    // `virt`; this module alone uses source 10 and context 0.
    unsafe { write_volatile(reg as *mut u32, value) }
}

fn read32(reg: usize) -> u32 {
    // SAFETY: as in `write32`; reading the claim register claims the
    // highest pending source, which [`interrupt`] completes.
    unsafe { read_volatile(reg as *const u32) }
}

/// Moves received bytes from the UART into the ring while it has room;
/// with the ring full, turns the receive interrupt off (the level would
/// stay up), else on.
fn drain(cs: CriticalSection<'_>) {
    let mut ring = RX.borrow_ref_mut(cs);
    while ring.len < RX_CAPACITY && read8(LSR) & LSR_DR != 0 {
        ring.push(read8(RBR_THR));
    }
    write8(IER, if ring.len < RX_CAPACITY { IER_RX } else { 0 });
}

/// Sets the UART to 8N1 with FIFOs and its receive interrupt, and routes
/// that through the PLIC to machine mode. Call once at boot, after the
/// alarm (which enables interrupts).
pub fn init() {
    write8(IER, 0);
    write8(LCR, LCR_DLAB);
    write8(DLL, DIVISOR as u8);
    write8(DLM, (DIVISOR >> 8) as u8);
    write8(LCR, LCR_8N1);
    write8(FCR, FCR_ON);
    write8(MCR, MCR_ON);
    // Bytes that came before the ring existed go to the ring.
    critical_section::with(drain);
    write32(PLIC_PRIORITY + 4 * UART0_IRQ, 1);
    write32(PLIC_THRESHOLD, 0);
    write32(PLIC_ENABLE + 4 * (UART0_IRQ / 32), 1 << (UART0_IRQ % 32));
    arch::enable_irq(arch::irq::MACHINE_EXTERNAL);
}

/// The machine external interrupt (`microraku_interrupt`): claims the
/// PLIC's source, drains the UART, completes the claim. Never allocates.
pub fn interrupt() {
    let source = read32(PLIC_CLAIM);
    if source as usize == UART0_IRQ {
        critical_section::with(drain);
    }
    if source != 0 {
        write32(PLIC_CLAIM, source);
    }
}

/// True when received bytes wait (in the ring or in the UART); for the
/// sleeps' wake-up check, inside their critical section.
pub fn input_in(cs: CriticalSection<'_>) -> bool {
    RX.borrow_ref(cs).len > 0 || read8(LSR) & LSR_DR != 0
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
            // Room again: take what waited in the UART (and turn the
            // interrupt back on).
            drain(cs);
            n
        })
    }

    fn write(&mut self, buf: &[u8]) -> usize {
        let mut n = 0;
        while n < buf.len() && read8(LSR) & LSR_THRE != 0 {
            write8(RBR_THR, buf[n]);
            n += 1;
        }
        n
    }
}
