//! Line console over USB CDC-ACM: the stand-in for the tethered REPL.
//!
//! Bytes are echoed as typed (the host terminal runs in raw mode, as with
//! MicroPython). A completed line is a command:
//!
//! - `tap`: run the smoke cases and print TAP. `tools/run-hw` sends this and
//!   reads the result; it is how tier 2 gets test output without defmt.
//! - anything else: echoed back on its own line.
//!
//! When the VM lands, non-command lines become bytecode frames from the host
//! compiler (docs/design.md, "Tethered REPL") and output comes from the VM's
//! `Console`.

use alloc::vec::Vec;

use embassy_rp::peripherals::USB;
use embassy_rp::usb::Driver;
use embassy_usb::class::cdc_acm::CdcAcmClass;
use embassy_usb::driver::EndpointError;
use port_common::line::{self, Key, LineEditor};
use port_common::smoke;
use port_common::tap::{CrlfBuffer, Tap};

/// The CDC class on this board's USB driver.
pub type Class = CdcAcmClass<'static, Driver<'static, USB>>;

/// Full-speed bulk endpoint size.
pub const MAX_PACKET: u16 = 64;

/// Longest accepted input line, in bytes.
const LINE_MAX: usize = 256;

/// Serves one host connection until it goes away (USB reset or unplug).
pub async fn session(class: &mut Class, cases: &[smoke::Case]) -> Result<(), EndpointError> {
    let mut editor = LineEditor::<LINE_MAX>::new();
    let mut packet = [0u8; MAX_PACKET as usize];
    let mut out: Vec<u8> = Vec::new();
    loop {
        let n = class.read_packet(&mut packet).await?;
        for &byte in &packet[..n] {
            match editor.feed(byte) {
                Key::Char(c) => out.push(c),
                Key::Erase => out.extend_from_slice(line::ERASE),
                Key::Cancel => out.extend_from_slice(line::CANCEL),
                Key::Ignored => {}
                Key::Enter => {
                    out.extend_from_slice(line::NEWLINE);
                    run_command(editor.line(), cases, &mut out);
                    editor.clear();
                }
            }
        }
        write_all(class, &out).await?;
        out.clear();
    }
}

fn run_command(line: &[u8], cases: &[smoke::Case], out: &mut Vec<u8>) {
    match line {
        b"" => {}
        b"tap" => {
            let mut tap = Tap::new(CrlfBuffer(out));
            smoke::run(&mut tap, cases);
        }
        other => {
            out.extend_from_slice(other);
            out.extend_from_slice(line::NEWLINE);
        }
    }
}

/// Sends `data` as bulk packets, ending with a zero-length packet when the
/// last one is full so the host does not wait for more.
async fn write_all(class: &mut Class, data: &[u8]) -> Result<(), EndpointError> {
    let size = usize::from(MAX_PACKET);
    for chunk in data.chunks(size) {
        class.write_packet(chunk).await?;
    }
    if !data.is_empty() && data.len().is_multiple_of(size) {
        class.write_packet(&[]).await?;
    }
    Ok(())
}
