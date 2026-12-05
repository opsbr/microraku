//! How the firmware fills the USB-Serial-JTAG's IN FIFO and when its last
//! words have left the chip (ADR 0018 D5).
//!
//! **Packets end short.** The USJ sends what the FIFO holds as one bulk IN
//! packet when the firmware sets `WR_DONE`, and by itself when the FIFO is
//! full (64 bytes). A host (Linux's cdc-acm reads with a 128-byte request)
//! completes a read only on a short packet or a full request: a reply that
//! ends on a 64-byte packet would wait in the host until more output
//! arrives, and a tether reply would time out depending on its length.
//! ESP-IDF's driver header says the same ("a 64-byte packet will be
//! interpreted as a not-complete USB transaction, you need to transfer
//! either more data or a zero-length packet", `usb_serial_jtag_ll.h`,
//! IDF 6.1.1). So every packet the firmware sends holds at most
//! [`PACKET_MAX`] = 63 bytes ([`fill_packet`]): each one completes the
//! host's read at once, for about 1.5% of the throughput, and no
//! zero-length packet is ever needed. After `WR_DONE` the FIFO accepts
//! nothing until the host has taken the packet (`SERIAL_IN_EP_DATA_FREE`
//! reads 0), so two calls never merge into one 64-byte packet.
//!
//! **The crash path waits for its line** ([`in_ep1_idle`],
//! [`uart_tx_idle`]): a software reset clears UART0 and may drop the USJ's
//! packet, so the panic and exception paths wait, bounded, until the UART
//! has shifted out its last bit and the USJ's IN FIFO is empty.
//!
//! **"Connected" without DTR** ([`sof_connected`], the C3 and S3): USB
//! frames seen in the last 100 ms, by the 11-bit SOF frame number.

/// The most bytes one IN packet carries: one less than the endpoint's 64,
/// so the packet is short (see the module docs).
pub const PACKET_MAX: usize = 63;

/// Writes the start of `bytes` into the IN FIFO as one packet: at most
/// [`PACKET_MAX`] bytes, while `room()` says the FIFO takes another
/// (`SERIAL_IN_EP_DATA_FREE`), each through `put`. Returns how many it
/// wrote; the caller sets `WR_DONE` when that is not zero.
pub fn fill_packet(
    bytes: &[u8],
    mut room: impl FnMut() -> bool,
    mut put: impl FnMut(u8),
) -> usize {
    let mut n = 0;
    for &b in bytes.iter().take(PACKET_MAX) {
        if !room() {
            break;
        }
        put(b);
        n += 1;
    }
    n
}

/// Whether the USJ's IN FIFO is empty, from `USB_SERIAL_JTAG_IN_EP1_ST_REG`
/// (offset [`IN_EP1_ST`]): its write address (bits 2-8) equals its read
/// address (bits 9-15). The same on the C3 and C6 (register crates
/// `esp32c3` 0.33.0, `esp32c6` 0.24.0).
pub const fn in_ep1_idle(in_ep1_st: u32) -> bool {
    (in_ep1_st >> 2) & 0x7F == (in_ep1_st >> 9) & 0x7F
}

/// Offset of `USB_SERIAL_JTAG_IN_EP1_ST_REG` from the USJ's base.
pub const IN_EP1_ST: usize = 0x2C;

/// `SERIAL_IN_EP_DATA_FREE`: bit 1 of `USB_SERIAL_JTAG_EP1_CONF_REG`, set
/// while the IN FIFO takes bytes (C3, C6, S3).
pub const EP1_CONF_IN_FREE: u32 = 1 << 1;

/// Whether the boot left the CDC IN endpoint wedged (ADR 0018, the status
/// note "The C6 watchdog finding"): `SERIAL_IN_EP_DATA_FREE` reads 0 while
/// the IN FIFO is empty. Measured on the ESP32-C6 (rev v0.2, an Arduino
/// Nesso N1) at the firmware's entry after an RTC watchdog's system reset
/// (`SysRtcWdt`): `EP1_CONF` 0 and `IN_EP1_ST` 0, and they stay so for
/// good (the host's IN tokens arrive, nothing is ever sent), where every
/// other boot measured reads `EP1_CONF` 6 (free). A packet that waits for
/// a host that is not reading (the crash path's line, a reply before a
/// reset the USJ survives) is not this: its bytes sit between the read
/// and write addresses, so the FIFO is not empty.
pub const fn in_ep1_wedged(ep1_conf: u32, in_ep1_st: u32) -> bool {
    ep1_conf & EP1_CONF_IN_FREE == 0 && in_ep1_idle(in_ep1_st)
}

/// How long the C6 holds its D+ pull-up off when it re-attaches a wedged
/// USJ (ms): far longer than the host's disconnect detection (2.5 µs of
/// SE0 by the USB 2.0 spec, §7.1.7.3), so every host sees the device go.
pub const REATTACH_DETACH_MS: u32 = 100;

/// Offset of `UART_INT_RAW_REG` from UART0's base.
pub const UART_INT_RAW: usize = 0x04;

/// Offset of `UART_INT_CLR_REG` from UART0's base.
pub const UART_INT_CLR: usize = 0x10;

/// Offset of `UART_STATUS_REG` from UART0's base.
pub const UART_STATUS: usize = 0x1C;

/// `UART_TX_DONE_INT_RAW` (bit 14 of `UART_INT_RAW_REG` and of
/// `UART_INT_CLR_REG`): the transmitter has sent everything in the FIFO.
pub const UART_TX_DONE: u32 = 1 << 14;

/// The bytes waiting in UART0's TX FIFO, from `UART_STATUS_REG`
/// (`TXFIFO_CNT` from bit 16: 10 bits on the C3, 8 on the C6, whose bits
/// 24-25 are reserved and read 0, so one mask fits both).
pub const fn uart_tx_count(status: u32) -> u32 {
    (status >> 16) & 0x3FF
}

/// Whether UART0 has shifted out everything: its TX FIFO is empty and
/// `TX_DONE` was raised (after the caller cleared it, before writing).
pub const fn uart_tx_idle(status: u32, int_raw: u32) -> bool {
    uart_tx_count(status) == 0 && int_raw & UART_TX_DONE != 0
}

/// How long the crash path waits for its line to leave (µs): 128 bytes at
/// 115200 baud are 11.1 ms.
pub const CRASH_DRAIN_US: u64 = 15_000;

/// The C3's and S3's "connected" (they have no DTR): USB frames (SOF) were
/// seen within this long (µs).
pub const SOF_RECENT_US: u64 = 100_000;

/// The SOF frame number has 11 bits and counts milliseconds: it wraps
/// every this long (µs).
pub const SOF_WRAP_US: u64 = 2_048_000;

/// The last frame number seen and when (µs), as [`sof_connected`] keeps it.
pub type SofSeen = (u32, u64);

/// "Connected" on a USJ without DTR: the frame number (`frame`, read now,
/// at `now` µs) moved within [`SOF_RECENT_US`] of the last change in
/// `seen`. Returns the answer and the new `seen`. A frame number equal to
/// the last one after a whole wrap or more cannot tell a busy bus from an
/// idle one: that call keeps `reported` (what the last call said) and
/// dates `seen` so that the next call, a millisecond or more later,
/// decides (a busy bus has moved on by then).
pub const fn sof_connected(frame: u32, now: u64, seen: SofSeen, reported: bool) -> (bool, SofSeen) {
    let (last, at) = seen;
    let since = now.saturating_sub(at);
    if frame != last {
        (true, (frame, now))
    } else if since < SOF_RECENT_US {
        (true, seen)
    } else if since >= SOF_WRAP_US {
        (reported, (frame, now.saturating_sub(SOF_RECENT_US - 1_000)))
    } else {
        (false, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// A fake IN FIFO: takes bytes until `WR_DONE`, then nothing until the
    /// host took the packet, as `SERIAL_IN_EP_DATA_FREE` behaves.
    struct Fifo {
        fill: Vec<u8>,
        armed: bool,
        packets: Vec<usize>,
    }

    impl Fifo {
        fn send(&mut self, bytes: &[u8]) -> usize {
            let mut free = if self.armed { 0 } else { 64 - self.fill.len() };
            let fill = &mut self.fill;
            let room = || {
                let ok = free > 0;
                free = free.saturating_sub(1);
                ok
            };
            let n = fill_packet(bytes, room, |b| fill.push(b));
            if n > 0 {
                self.armed = true;
            }
            n
        }

        /// The host reads the armed packet.
        fn host_reads(&mut self) {
            if self.armed {
                self.packets.push(self.fill.len());
                self.fill.clear();
                self.armed = false;
            }
        }
    }

    #[test]
    fn every_packet_is_short() {
        for total in [1usize, 62, 63, 64, 65, 126, 127, 128, 1000] {
            let data: Vec<u8> = (0..total).map(|i| i as u8).collect();
            let mut f = Fifo {
                fill: Vec::new(),
                armed: false,
                packets: Vec::new(),
            };
            let mut sent = 0;
            while sent < total {
                sent += f.send(&data[sent..]);
                // A second offer before the host read takes nothing.
                assert_eq!(f.send(&data[sent..]), 0);
                f.host_reads();
            }
            assert_eq!(f.packets.iter().sum::<usize>(), total);
            assert!(
                f.packets.iter().all(|&p| p > 0 && p < 64),
                "{total} bytes went as {:?}",
                f.packets
            );
        }
    }

    #[test]
    fn sof_connection() {
        // A busy bus: the number moves.
        let (c, s) = sof_connected(5, 1_000, (4, 0), false);
        assert!(c);
        assert_eq!(s, (5, 1_000));
        // Within 100 ms of the last move.
        assert_eq!(sof_connected(5, 100_999, s, true), (true, s));
        // An idle bus, seen within a wrap: not connected.
        assert_eq!(sof_connected(5, 101_000, s, true), (false, s));
        // A whole wrap later on the same number: what it said last, then
        // the next call a millisecond on decides.
        let late = 1_000 + SOF_WRAP_US;
        let (c, s2) = sof_connected(5, late, s, true);
        assert!(c);
        let (c, _) = sof_connected(5, late + 1_000, s2, c);
        assert!(!c, "still 5: the bus is idle");
        let (c, _) = sof_connected(6, late + 1_000, s2, true);
        assert!(c, "moved on: busy");
        let (c, _) = sof_connected(5, late, s, false);
        assert!(!c);
    }

    #[test]
    fn a_full_fifo_takes_nothing() {
        let mut put = 0;
        assert_eq!(fill_packet(b"abc", || false, |_| put += 1), 0);
        assert_eq!(put, 0);
    }

    #[test]
    fn idle_fields() {
        assert!(in_ep1_idle(0));
        assert!(in_ep1_idle((5 << 2) | (5 << 9)));
        assert!(!in_ep1_idle((6 << 2) | (5 << 9)));
        // Other bits do not matter.
        assert!(in_ep1_idle(0xFFFF_0003 | (9 << 2) | (9 << 9)));
        assert!(uart_tx_idle(0x0000_00FF, UART_TX_DONE));
        assert!(!uart_tx_idle(1 << 16, UART_TX_DONE));
        assert!(!uart_tx_idle(0, 0));
        assert_eq!(uart_tx_count(0x03FF_0000), 1023);
    }

    #[test]
    fn wedged_in_endpoint() {
        // The Nesso N1 after an RTC watchdog reset: not free, FIFO empty.
        assert!(in_ep1_wedged(0, 0));
        // Every other boot measured: free (and OUT data available).
        assert!(!in_ep1_wedged(6, 0));
        assert!(!in_ep1_wedged(EP1_CONF_IN_FREE, (3 << 2) | (3 << 9)));
        // A packet waiting for a host that does not read: not empty.
        assert!(!in_ep1_wedged(0, 5 << 2));
        assert!(!in_ep1_wedged(1, (40 << 2) | (2 << 9)));
    }
}
