//! The board panel's pin readouts (ADR 0017 D6): per pin its mode, pull,
//! level and **duty** (the share of the frame it was high), from
//! `hal-fake`'s per-pin activity counters, without a pin-write log.
//!
//! The HAL's clock does not move inside a slice, so all writes of a slice
//! share one time stamp and durations cannot come from time stamps. After
//! every slice the port hands [`Panel::slice`] the counters and the
//! slice's real-time span `[t0, t1]`; for each pin its `k` writes (`h` of
//! them high) are spread evenly over the span:
//!
//! * high time += (t0 − previous t1) × level before (the idle time
//!   between slices holds the level);
//! * high time += (t1 − t0) × (level before + h) / (k + 1).
//!
//! [`Panel::snapshot`] adds the time since the last slice at the current
//! level, reports duty = high time / frame time, and starts a new frame.
//! A `loop { $p.high; $p.low }` then shows about 50 % instead of
//! flickering, a slow blink 0 % and 100 %, and MMIO stores to SIO reach
//! the same counters.

use hal::{PinMode, Pull};
use hal_fake::{FakeHal, PinActivity};

/// Pins in a snapshot: GPIO 0–29, the Pico 2's (`hal-fake`'s default).
pub const PINS: usize = 30;
/// Bytes per pin in a snapshot record (see [`Panel::snapshot`]).
pub const RECORD: usize = 8;
/// Duty of a pin that is high the whole frame.
pub const FULL: u32 = 10_000;

#[derive(Clone, Copy, Default)]
struct Pin {
    /// The level at the end of the last slice.
    level: bool,
    /// Microseconds high in this frame (as a float: spread writes give
    /// fractions).
    high: f64,
    /// Writes in this frame.
    writes: u32,
}

/// Duty bookkeeping for [`PINS`] pins (see the module docs).
pub struct Panel {
    pins: [Pin; PINS],
    frame_start: u64,
    last_t1: u64,
}

impl Panel {
    /// A panel whose first frame starts at `now` (microseconds of the
    /// page's clock), every pin low.
    pub fn new(now: u64) -> Panel {
        Panel {
            pins: [Pin::default(); PINS],
            frame_start: now,
            last_t1: now,
        }
    }

    /// Forgets every pin (a fresh HAL: a program started, or a reset).
    pub fn reset(&mut self, now: u64) {
        *self = Panel::new(now);
    }

    /// Accounts one slice that ran from `t0` to `t1`: `activity` are the
    /// HAL's counters taken right after it (indexed by pin), `level(pin)`
    /// the level each pin has after it.
    pub fn slice(
        &mut self,
        t0: u64,
        t1: u64,
        activity: &[PinActivity],
        level: impl Fn(usize) -> bool,
    ) {
        let t0 = t0.max(self.last_t1);
        let t1 = t1.max(t0);
        let idle = (t0 - self.last_t1) as f64;
        let span = (t1 - t0) as f64;
        for (i, p) in self.pins.iter_mut().enumerate() {
            let before = f64::from(u8::from(p.level));
            p.high += idle * before;
            let a = activity.get(i).copied().unwrap_or_default();
            let k = f64::from(a.writes);
            let h = f64::from(a.high_writes);
            p.high += span * (before + h) / (k + 1.0);
            p.writes = p.writes.saturating_add(a.writes);
            p.level = level(i);
        }
        self.last_t1 = t1;
    }

    /// Writes one [`RECORD`] per pin into `out` (as many as fit) and starts
    /// a new frame at `now`; returns the number of records. A record:
    ///
    /// | Byte | |
    /// | --- | --- |
    /// | 0 | mode: 0 not configured, 1 input, 2 output |
    /// | 1 | an input's pull: 0 none, 1 up, 2 down (0 for other pins) |
    /// | 2 | level: 0 low, 1 high (an output's latch, an input's pad) |
    /// | 3 | flags: bit 0 written in this frame |
    /// | 4–5 | duty in this frame, 0..=[`FULL`] (`u16` LE) |
    /// | 6–7 | writes in this frame, saturating (`u16` LE) |
    pub fn snapshot(&mut self, now: u64, hal: &FakeHal, out: &mut [u8]) -> usize {
        let now = now.max(self.last_t1);
        let tail = (now - self.last_t1) as f64;
        let frame = (now - self.frame_start) as f64;
        let mut n = 0;
        for (i, p) in self.pins.iter_mut().enumerate() {
            let Some(rec) = out.get_mut(i * RECORD..(i + 1) * RECORD) else {
                break;
            };
            p.high += tail * f64::from(u8::from(p.level));
            let duty = if frame > 0.0 {
                ((p.high / frame) * f64::from(FULL))
                    .round()
                    .clamp(0.0, f64::from(FULL)) as u16
            } else if p.level {
                FULL as u16
            } else {
                0
            };
            let pin = i as hal::PinId;
            let mode = hal.pin_mode(pin);
            let level = match mode {
                Some(PinMode::Output) => hal.pin_output(pin).unwrap_or(false),
                _ => hal.pin_input(pin).unwrap_or(false),
            };
            rec[0] = match mode {
                None => 0,
                Some(PinMode::Input) => 1,
                Some(PinMode::Output) => 2,
            };
            // The pad's pulls matter to an input only (an unconfigured
            // RP2350 pad has its pull-down on from reset).
            rec[1] = match (mode, hal.pin_pull_of(pin)) {
                (Some(PinMode::Input), Pull::Up) => 1,
                (Some(PinMode::Input), Pull::Down) => 2,
                _ => 0,
            };
            rec[2] = u8::from(level);
            rec[3] = u8::from(p.writes > 0);
            rec[4..6].copy_from_slice(&duty.to_le_bytes());
            rec[6..8].copy_from_slice(&(p.writes.min(u32::from(u16::MAX)) as u16).to_le_bytes());
            p.high = 0.0;
            p.writes = 0;
            n += 1;
        }
        self.frame_start = now;
        self.last_t1 = now;
        n
    }
}

/// The duty of record `i` in a snapshot (tests, and the ABI's docs).
pub fn duty_of(snapshot: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([snapshot[i * RECORD + 4], snapshot[i * RECORD + 5]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use hal::Pins;

    fn act(writes: u32, high_writes: u32) -> Vec<PinActivity> {
        let mut v = vec![PinActivity::default(); PINS];
        v[25] = PinActivity {
            writes,
            high_writes,
        };
        v
    }

    fn hal_with_led() -> FakeHal {
        let mut hal = FakeHal::new();
        hal.pin_configure(25, PinMode::Output, Pull::None).unwrap();
        hal
    }

    #[test]
    fn a_high_low_loop_is_about_half() {
        let hal = hal_with_led();
        let mut p = Panel::new(0);
        let mut t = 0;
        // 8 ms steps of slices of 0.5 ms with a little idle time between,
        // 10,000 writes each, half of them high, ending low.
        for _ in 0..16 {
            for _ in 0..15 {
                p.slice(t + 20, t + 520, &act(10_000, 5_000), |_| false);
                t += 520;
            }
            t += 200;
        }
        let mut out = [0u8; PINS * RECORD];
        assert_eq!(p.snapshot(t, &hal, &mut out), PINS);
        let d = duty_of(&out, 25);
        assert!((4_000..=6_000).contains(&d), "duty {d}");
        assert_eq!(out[25 * RECORD], 2, "output");
        assert_eq!(out[25 * RECORD + 3], 1, "written");
        assert_eq!(duty_of(&out, 3), 0, "an idle pin");
    }

    #[test]
    fn a_slow_blink_is_all_or_nothing() {
        let hal = hal_with_led();
        let mut p = Panel::new(0);
        let mut out = [0u8; PINS * RECORD];
        // One write high at 1 ms, then 16 ms frames with nothing written.
        p.slice(1_000, 1_010, &act(1, 1), |i| i == 25);
        p.snapshot(16_000, &hal, &mut out);
        assert!(duty_of(&out, 25) > 9_000);
        for f in 1..5 {
            p.slice(16_000 * f + 100, 16_000 * f + 110, &act(0, 0), |i| i == 25);
            p.snapshot(16_000 * (f + 1), &hal, &mut out);
            assert_eq!(duty_of(&out, 25), FULL as u16);
            assert_eq!(out[25 * RECORD + 3], 0, "not written");
        }
        // Written low: 0 from the next frame.
        p.slice(80_000, 80_001, &act(1, 0), |_| false);
        p.snapshot(96_000, &hal, &mut out);
        p.snapshot(112_000, &hal, &mut out);
        assert_eq!(duty_of(&out, 25), 0);
    }

    #[test]
    fn records_carry_mode_pull_and_level() {
        let mut hal = FakeHal::new();
        hal.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
        hal.pin_configure(14, PinMode::Input, Pull::Down).unwrap();
        hal.pin_configure(25, PinMode::Output, Pull::None).unwrap();
        hal.pin_set(25, true).unwrap();
        let mut p = Panel::new(0);
        let mut out = [0u8; PINS * RECORD];
        p.snapshot(0, &hal, &mut out);
        assert_eq!(&out[15 * RECORD..15 * RECORD + 3], &[1, 1, 1]);
        assert_eq!(&out[14 * RECORD..14 * RECORD + 3], &[1, 2, 0]);
        assert_eq!(&out[25 * RECORD..25 * RECORD + 3], &[2, 0, 1]);
        assert_eq!(&out[0..3], &[0, 0, 0]);
        // A short buffer gets whole records only.
        let mut short = [0u8; 3 * RECORD + 4];
        assert_eq!(p.snapshot(1, &hal, &mut short), 3);
    }
}
