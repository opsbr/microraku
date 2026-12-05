//! The test requests of a `test-commands` firmware (`proto::cmd::TEST`),
//! on the host simulator: an unknown code is a malformed request, and
//! `proto::test::HANG` answers first, then hangs the main loop for good
//! (on a board, until its watchdog resets it: tools/run-hw's check). The
//! deliberate overflow is not run here: it would overflow this process's
//! thread.
//!
//! Run with `cargo test -p board-runtime --no-default-features --features
//! sim,test-commands --test test_commands` (the justfile's `unit` recipe).
#![cfg(all(feature = "sim", feature = "test-commands"))]

use std::time::{Duration, Instant};

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use port_common::proto::{self, cmd, kind, status, FrameReader, Received};

/// One framed request; the reply's status and payload, or `None` when
/// nothing answers within `within`.
fn request(
    h: &HostEnd,
    seq: u8,
    kind_: u8,
    payload: &[u8],
    within: Duration,
) -> Option<(u8, Vec<u8>)> {
    // A leading delimiter, as the host link sends it.
    let mut frame = vec![0u8];
    frame.extend_from_slice(&proto::frame_bytes(kind_, seq, payload));
    h.write(&frame);
    let mut r = FrameReader::new();
    let end = Instant::now() + within;
    while Instant::now() < end {
        let mut buf = [0u8; 256];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        for &b in &buf[..n] {
            if let Received::Frame(f) = r.feed(b) {
                if f.kind == kind::RESP && f.seq == seq {
                    let (s, rest) = f.payload.split_first().expect("a status byte");
                    return Some((*s, rest.to_vec()));
                }
            }
        }
    }
    None
}

#[test]
fn hang_replies_then_the_main_loop_never_comes_back() {
    let (b, h) = sim::loopback();
    // No prelude: the test requests need no VM.
    let sim = SimBoard::spawn(
        sim::flash_with_prelude(None),
        SimTransport::Loop(b),
        Config::default(),
    );
    let ten = Duration::from_secs(10);
    let hello = {
        let mut w = proto::Writer::new();
        w.bytes(&proto::HELLO_MAGIC).u16(proto::PROTOCOL_VERSION);
        w.finish()
    };
    let (s, _) = request(&h, 1, cmd::HELLO, &hello, ten).expect("HELLO");
    assert_eq!(s, status::OK);
    // A code no firmware knows; a request without one.
    assert_eq!(
        request(&h, 2, cmd::TEST, &[0xEE], ten).map(|r| r.0),
        Some(status::BAD_REQUEST)
    );
    assert_eq!(
        request(&h, 3, cmd::TEST, &[], ten).map(|r| r.0),
        Some(status::BAD_REQUEST)
    );
    // The board still answers.
    assert_eq!(
        request(&h, 4, cmd::INFO, &[0], ten).map(|r| r.0),
        Some(status::OK)
    );
    // The hang: its reply first (the host must have it before the board
    // stops), then nothing, ever.
    assert_eq!(
        request(&h, 5, cmd::TEST, &[proto::test::HANG], ten),
        Some((status::OK, Vec::new()))
    );
    for seq in 6..9 {
        assert_eq!(
            request(&h, seq, cmd::INFO, &[0], Duration::from_millis(500)),
            None,
            "the board answered after the hang"
        );
    }
    assert_eq!(sim.boots(), 1, "no reboot: the simulator has no watchdog");
    // Its thread spins until this process ends: dropping the board would
    // wait for it.
    std::mem::forget(sim);
}
