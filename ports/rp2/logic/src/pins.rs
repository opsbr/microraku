//! [`PinBank`]: the `hal::Pins` semantics of the Pico 2, over a
//! [`PinIo`] that touches the chip, and [`decode_edges`], which turns a GPIO
//! interrupt's latched edge bits into events.
//!
//! The semantics are `hal-fake`'s (ADR 0005), which the host's reference
//! output comes from and the QEMU port also follows:
//!
//! | Call | Rule |
//! | --- | --- |
//! | `pin_configure(pin, mode, pull)` | pins `0..30`; stops listening; an output starts low; removes the pin's queued events |
//! | `pin_set`, `pin_toggle` | outputs only (`WrongMode` otherwise) |
//! | `pin_read` | any configured pin: an output's latch (read from the chip, so MMIO writes show), an input's level |
//! | `pin_listen(pin, edges)` | inputs only; removes queued edges no longer listened to; tracks the pin's drop counter |
//! | `pin_pull(pin, pull)` | inputs only; sets the pad's pulls, keeps listening and queued events |
//!
//! [`PinBank::stop_listening`] is what a finished job leaves behind:
//! listening stops, configurations stay (the standalone REPL goes on in
//! the job's VM, whose `Pin` objects must keep working; ADR 0012).
//! [`PinBank::reset`] also forgets every configuration, before a program
//! starts in a fresh VM (it starts from a fresh HAL, as on the host).
//! Output levels always stay driven (an LED a program turned on stays on,
//! as with MicroPython).

use hal::{Edges, Event, EventKind, HalError, PinId, PinMode, Pull, SourceId};

/// GPIOs of the RP2350A (QFN-60), as on the Pico 2 and in `hal-fake`.
pub const PIN_COUNT: u16 = 30;

/// What [`PinBank`] needs from the chip. On the Pico 2: SIO for levels
/// and output enables, the pad registers for pulls, and an Embassy task
/// per pin for edge interrupts.
pub trait PinIo {
    /// Routes the pin to the GPIO function (SIO), enables its input buffer
    /// and lifts the pad's isolation and output disable. Called at every
    /// `pin_configure`: the first call takes the pin; later ones undo what
    /// `repr('MMIO')` writes may have changed in `IO_BANK0` `FUNCSEL` or
    /// the pad (`IE`, `OD`, `ISO`), as `hal-fake` and the QEMU board do.
    fn claim(&mut self, pin: u8);
    /// Drives the pin (`true`) or releases it as an input (`false`).
    fn set_output_enable(&mut self, pin: u8, on: bool);
    /// The pad's pull resistors.
    fn set_pull(&mut self, pin: u8, pull: Pull);
    /// Sets the output latch.
    fn write(&mut self, pin: u8, high: bool);
    /// The output latch as the chip holds it (SIO `GPIO_OUT`): MMIO writes
    /// to `GPIO_OUT` and its aliases change it behind the bank's back, so
    /// the bank never keeps a copy.
    fn latch(&self, pin: u8) -> bool;
    /// The level at the pad.
    fn read(&self, pin: u8) -> bool;
    /// Starts or stops edge interrupts (empty: stop). The bank's
    /// [`PinBank::listened`] already reports the new edges.
    fn listen(&mut self, pin: u8, edges: Edges);
}

/// What [`PinBank`] needs from the event queue (`hal::EventRing` on the
/// board, inside the caller's critical section).
pub trait PinEvents {
    /// Removes every queued event of `source`.
    fn purge(&mut self, source: SourceId);
    /// Removes queued edge events of `pin` whose edge is not in `edges`.
    fn retain_edges(&mut self, pin: PinId, edges: Edges);
    /// Reserves a drop counter for `source` (`$pin.dropped`).
    fn track(&mut self, source: SourceId);
}

/// The state of the 30 pins, one bit per pin.
#[derive(Clone, Copy, Default)]
pub struct PinBank {
    configured: u32,
    outputs: u32,
    rising: u32,
    falling: u32,
}

fn bit(pin: PinId) -> Result<u32, HalError> {
    if pin < PIN_COUNT {
        Ok(1 << pin)
    } else {
        Err(HalError::InvalidPin)
    }
}

fn set_bit(mask: &mut u32, bit: u32, on: bool) {
    if on {
        *mask |= bit;
    } else {
        *mask &= !bit;
    }
}

impl PinBank {
    /// No pin configured.
    pub const fn new() -> Self {
        PinBank {
            configured: 0,
            outputs: 0,
            rising: 0,
            falling: 0,
        }
    }

    /// `Pins::pin_configure`.
    pub fn configure(
        &mut self,
        io: &mut impl PinIo,
        q: &mut impl PinEvents,
        pin: PinId,
        mode: PinMode,
        pull: Pull,
    ) -> Result<(), HalError> {
        let b = bit(pin)?;
        let p = pin as u8;
        io.claim(p);
        if (self.rising | self.falling) & b != 0 {
            self.rising &= !b;
            self.falling &= !b;
            io.listen(p, Edges::NONE);
        }
        match mode {
            PinMode::Output => {
                // Latch low before driving, so the pin never glitches high.
                io.write(p, false);
                io.set_pull(p, Pull::None);
                io.set_output_enable(p, true);
                self.outputs |= b;
            }
            PinMode::Input => {
                io.set_output_enable(p, false);
                io.set_pull(p, pull);
                self.outputs &= !b;
            }
        }
        self.configured |= b;
        q.purge(SourceId::pin(pin));
        Ok(())
    }

    fn output(&self, pin: PinId) -> Result<u8, HalError> {
        let b = bit(pin)?;
        if self.configured & self.outputs & b == 0 {
            return Err(HalError::WrongMode);
        }
        Ok(pin as u8)
    }

    /// `Pins::pin_set`.
    pub fn set(&self, io: &mut impl PinIo, pin: PinId, high: bool) -> Result<(), HalError> {
        io.write(self.output(pin)?, high);
        Ok(())
    }

    /// `Pins::pin_toggle`: the new level.
    pub fn toggle(&self, io: &mut impl PinIo, pin: PinId) -> Result<bool, HalError> {
        let p = self.output(pin)?;
        let high = !io.latch(p);
        io.write(p, high);
        Ok(high)
    }

    /// `Pins::pin_read`: an output's latch, an input's level.
    pub fn read(&self, io: &impl PinIo, pin: PinId) -> Result<bool, HalError> {
        let b = bit(pin)?;
        if self.configured & b == 0 {
            return Err(HalError::WrongMode);
        }
        if self.outputs & b != 0 {
            Ok(io.latch(pin as u8))
        } else {
            Ok(io.read(pin as u8))
        }
    }

    /// `Pins::pin_listen`.
    pub fn listen(
        &mut self,
        io: &mut impl PinIo,
        q: &mut impl PinEvents,
        pin: PinId,
        edges: Edges,
    ) -> Result<(), HalError> {
        let b = bit(pin)?;
        if self.configured & !self.outputs & b == 0 {
            return Err(HalError::WrongMode);
        }
        set_bit(&mut self.rising, b, edges.contains(Edges::RISING));
        set_bit(&mut self.falling, b, edges.contains(Edges::FALLING));
        q.retain_edges(pin, edges);
        io.listen(pin as u8, edges);
        if !edges.is_empty() {
            q.track(SourceId::pin(pin));
        }
        Ok(())
    }

    /// `Pins::pin_pull`: an input's pull, listening untouched. The pad
    /// follows at once (a floating pin, through the pull's ~50 kΩ and a
    /// few pF, in well under a microsecond), and the GPIO interrupt
    /// reports the edge like any other.
    pub fn pull(&self, io: &mut impl PinIo, pin: PinId, pull: Pull) -> Result<(), HalError> {
        let b = bit(pin)?;
        if self.configured & !self.outputs & b == 0 {
            return Err(HalError::WrongMode);
        }
        io.set_pull(pin as u8, pull);
        Ok(())
    }

    /// The edges `pin` listens to (none for an invalid pin).
    pub fn listened(&self, pin: PinId) -> Edges {
        let Ok(b) = bit(pin) else {
            return Edges::NONE;
        };
        let mut e = Edges::NONE;
        if self.rising & b != 0 {
            e = e | Edges::RISING;
        }
        if self.falling & b != 0 {
            e = e | Edges::FALLING;
        }
        e
    }

    /// After a job (a program, or a REPL line that died or was
    /// interrupted): stop listening everywhere and remove the pins' queued
    /// events. Configurations stay, so the session's `Pin` objects keep
    /// working when the REPL goes on in the same VM (as with `hal-fake`
    /// and on the QEMU board).
    pub fn stop_listening(&mut self, io: &mut impl PinIo, q: &mut impl PinEvents) {
        let listening = self.rising | self.falling;
        for pin in 0..PIN_COUNT {
            if listening & (1 << pin) != 0 {
                io.listen(pin as u8, Edges::NONE);
            }
            if self.configured & (1 << pin) != 0 {
                q.purge(SourceId::pin(pin));
            }
        }
        self.rising = 0;
        self.falling = 0;
    }

    /// Before a program starts in a fresh VM: [`stop_listening`](Self::stop_listening)
    /// and forget every configuration, so the program starts from a fresh
    /// HAL, as on the host. Output levels stay as they are.
    pub fn reset(&mut self, io: &mut impl PinIo, q: &mut impl PinEvents) {
        self.stop_listening(io, q);
        *self = PinBank::new();
    }
}

/// How many edges `pin` made since its edge task last reported it, from
/// the level it reported then (`last_level`), the edges latched since
/// (`rose`, `fell`) and the level now. A pin's edges alternate, so they
/// are that many edges in turn from `last_level`: from low a rise first,
/// from high a fall first ([`decode_edges`] turns them into events).
///
/// The count is the shortest run from `last_level` to `level_now` that
/// holds every latched kind: an edge of the kind that leaves
/// `last_level` makes it at least 1, one of the other kind at least 2,
/// and a run ends at `level_now`, so it is even when the levels agree and
/// odd when they differ (0 to 3).
///
/// The latch alone can miss an edge: re-arming the interrupt clears it
/// (embassy-rp does, so that no stale edge fires the interrupt), so an
/// edge between the task's last read of the latch and the re-arm leaves
/// no trace there; only the level remembers it. And it can hold more than
/// the levels show: from low, a rise and a fall latched with the pad high
/// now was rise, fall, rise (a pulse shorter than the interrupt latency
/// on a rising pad, or a glitch on a slow edge: seen on a Nano RP2040
/// Connect's pulled pin), never fall first, which would leave the
/// program believing the pin fell from a level it never left. Two edges
/// of one kind still count as one: the latch is a bit, not a counter.
pub fn edges_since(last_level: bool, rose: bool, fell: bool, level_now: bool) -> u8 {
    // The kind that leaves `last_level` and the kind that comes back.
    let (away, back) = if last_level { (fell, rose) } else { (rose, fell) };
    let changed = u8::from(last_level != level_now);
    if back {
        2 + changed
    } else if away && changed == 0 {
        2
    } else {
        changed
    }
}

/// The events of `count` edges of `pin` from `last_level` (see
/// [`edges_since`]), oldest first: from low rising, falling, rising; from
/// high falling, rising, falling.
///
/// The RP2350 and the RP2040 latch edges per pin in `IO_BANK0.INTR`
/// (`EDGE_HIGH` for a rising edge, `EDGE_LOW` for a falling one) until
/// software clears them. The firmware reads and clears the pin's two bits
/// when its interrupt fires, reads the pin's level, and counts the edges
/// with [`edges_since`]. Edges the program does not listen to (`wanted`)
/// are dropped here. Every event carries `at_us`, the time the interrupt
/// was handled.
pub fn decode_edges(
    pin: PinId,
    last_level: bool,
    count: u8,
    wanted: Edges,
    at_us: u64,
) -> [Option<Event>; 3] {
    let source = SourceId::pin(pin);
    let mut out = [None; 3];
    let mut rising = !last_level;
    for slot in out.iter_mut().take(usize::from(count)) {
        let (kind, edge) = if rising {
            (EventKind::PinRising, Edges::RISING)
        } else {
            (EventKind::PinFalling, Edges::FALLING)
        };
        if wanted.contains(edge) {
            *slot = Some(Event::new(source, kind, at_us));
        }
        rising = !rising;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct FakeIo {
        log: Vec<&'static str>,
        oe: u32,
        out: u32,
        level: u32,
        pulls: [Option<Pull>; 30],
        listening: [u8; 30],
        claims: u32,
    }

    impl PinIo for FakeIo {
        fn claim(&mut self, pin: u8) {
            self.claims += 1;
            self.log.push("claim");
            let _ = pin;
        }
        fn set_output_enable(&mut self, pin: u8, on: bool) {
            self.log.push(if on { "oe-on" } else { "oe-off" });
            set_bit(&mut self.oe, 1 << pin, on);
        }
        fn set_pull(&mut self, pin: u8, pull: Pull) {
            self.log.push("pull");
            self.pulls[pin as usize] = Some(pull);
        }
        fn write(&mut self, pin: u8, high: bool) {
            self.log.push(if high { "high" } else { "low" });
            set_bit(&mut self.out, 1 << pin, high);
        }
        fn latch(&self, pin: u8) -> bool {
            self.out & (1 << pin) != 0
        }
        fn read(&self, pin: u8) -> bool {
            self.level & (1 << pin) != 0
        }
        fn listen(&mut self, pin: u8, edges: Edges) {
            self.listening[pin as usize] = edges.bits();
        }
    }

    #[derive(Default)]
    struct FakeQ {
        purged: Vec<u16>,
        retained: Vec<(u16, u8)>,
        tracked: Vec<u16>,
    }

    impl PinEvents for FakeQ {
        fn purge(&mut self, source: SourceId) {
            self.purged.push(source.index());
        }
        fn retain_edges(&mut self, pin: PinId, edges: Edges) {
            self.retained.push((pin, edges.bits()));
        }
        fn track(&mut self, source: SourceId) {
            self.tracked.push(source.index());
        }
    }

    #[test]
    fn output_starts_low_without_a_glitch() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::Up)
            .unwrap();
        // Claimed once, latched low before the output is enabled.
        assert_eq!(io.log, ["claim", "low", "pull", "oe-on"]);
        assert_eq!(io.pulls[25], Some(Pull::None));
        assert_eq!(q.purged, [25]);
        assert_eq!(b.read(&io, 25), Ok(false));
        assert_eq!(b.toggle(&mut io, 25), Ok(true));
        assert_eq!(io.out, 1 << 25);
        assert_eq!(b.read(&io, 25), Ok(true));
        b.set(&mut io, 25, false).unwrap();
        assert_eq!(io.out, 0);
        // Reconfiguring claims again (undoing MMIO changes to the pad and
        // FUNCSEL), and starts low again.
        b.set(&mut io, 25, true).unwrap();
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        assert_eq!(io.claims, 2);
        assert_eq!(b.read(&io, 25), Ok(false));
    }

    #[test]
    fn outputs_follow_the_chip_latch_changed_by_mmio() {
        // A repr('MMIO') write to SIO GPIO_OUT_XOR flips the latch behind
        // the bank: reads and toggles see the chip, as on the host.
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        io.out ^= 1 << 25;
        assert_eq!(b.read(&io, 25), Ok(true));
        assert_eq!(b.toggle(&mut io, 25), Ok(false));
        assert_eq!(io.out, 0);
        io.out |= 1 << 25;
        assert_eq!(b.toggle(&mut io, 25), Ok(false));
    }

    #[test]
    fn inputs_read_the_pad_and_reject_writes() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 15, PinMode::Input, Pull::Up)
            .unwrap();
        assert_eq!(io.oe, 0);
        assert_eq!(io.pulls[15], Some(Pull::Up));
        io.level = 1 << 15;
        assert_eq!(b.read(&io, 15), Ok(true));
        io.level = 0;
        assert_eq!(b.read(&io, 15), Ok(false));
        assert_eq!(b.set(&mut io, 15, true), Err(HalError::WrongMode));
        assert_eq!(b.toggle(&mut io, 15), Err(HalError::WrongMode));
    }

    #[test]
    fn errors_match_hal_fake() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        assert_eq!(
            b.configure(&mut io, &mut q, 30, PinMode::Output, Pull::None),
            Err(HalError::InvalidPin)
        );
        assert_eq!(b.read(&io, 3), Err(HalError::WrongMode));
        assert_eq!(b.set(&mut io, 3, true), Err(HalError::WrongMode));
        assert_eq!(b.read(&io, 99), Err(HalError::InvalidPin));
        b.configure(&mut io, &mut q, 3, PinMode::Output, Pull::None)
            .unwrap();
        assert_eq!(
            b.listen(&mut io, &mut q, 3, Edges::RISING),
            Err(HalError::WrongMode)
        );
        assert_eq!(
            b.listen(&mut io, &mut q, 4, Edges::RISING),
            Err(HalError::WrongMode)
        );
    }

    #[test]
    fn listen_purges_and_tracks_and_reconfigure_stops_it() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 15, PinMode::Input, Pull::Up)
            .unwrap();
        b.listen(&mut io, &mut q, 15, Edges::FALLING).unwrap();
        assert_eq!(b.listened(15), Edges::FALLING);
        assert_eq!(io.listening[15], Edges::FALLING.bits());
        assert_eq!(q.retained, [(15, Edges::FALLING.bits())]);
        assert_eq!(q.tracked, [15]);
        b.listen(&mut io, &mut q, 15, Edges::BOTH).unwrap();
        assert_eq!(b.listened(15), Edges::BOTH);
        // Reconfiguring stops listening and drops the pin's queued events.
        b.configure(&mut io, &mut q, 15, PinMode::Input, Pull::Down)
            .unwrap();
        assert_eq!(b.listened(15), Edges::NONE);
        assert_eq!(io.listening[15], 0);
        assert_eq!(q.purged.last(), Some(&15));
        // Listening to nothing does not reserve a counter.
        b.listen(&mut io, &mut q, 15, Edges::NONE).unwrap();
        assert_eq!(q.tracked, [15, 15]);
    }

    #[test]
    fn pull_changes_only_the_pads_of_inputs() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        assert_eq!(b.pull(&mut io, 2, Pull::Up), Err(HalError::WrongMode));
        assert_eq!(b.pull(&mut io, 30, Pull::Up), Err(HalError::InvalidPin));
        b.configure(&mut io, &mut q, 2, PinMode::Input, Pull::Down)
            .unwrap();
        b.listen(&mut io, &mut q, 2, Edges::BOTH).unwrap();
        let purged = q.purged.len();
        b.pull(&mut io, 2, Pull::Up).unwrap();
        assert_eq!(io.pulls[2], Some(Pull::Up));
        assert_eq!(b.listened(2), Edges::BOTH, "still listening");
        assert_eq!(io.listening[2], Edges::BOTH.bits());
        assert_eq!(q.purged.len(), purged, "queued edges stay");
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        assert_eq!(b.pull(&mut io, 25, Pull::Up), Err(HalError::WrongMode));
        assert_eq!(io.pulls[25], Some(Pull::None));
    }

    #[test]
    fn reset_stops_listening_and_forgets_configuration_but_keeps_levels() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        b.set(&mut io, 25, true).unwrap();
        b.configure(&mut io, &mut q, 15, PinMode::Input, Pull::Up)
            .unwrap();
        b.listen(&mut io, &mut q, 15, Edges::BOTH).unwrap();
        q.purged.clear();
        b.reset(&mut io, &mut q);
        assert_eq!(io.listening[15], 0);
        assert_eq!(q.purged, [15, 25]);
        assert_eq!(b.listened(15), Edges::NONE);
        assert_eq!(b.read(&io, 25), Err(HalError::WrongMode));
        // The LED stays on.
        assert_eq!(io.out, 1 << 25);
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        assert_eq!(io.claims, 3, "every configure claims");
    }

    #[test]
    fn stop_listening_keeps_configuration_for_the_session() {
        let (mut b, mut io, mut q) = (PinBank::new(), FakeIo::default(), FakeQ::default());
        b.configure(&mut io, &mut q, 25, PinMode::Output, Pull::None)
            .unwrap();
        b.set(&mut io, 25, true).unwrap();
        b.configure(&mut io, &mut q, 15, PinMode::Input, Pull::Up)
            .unwrap();
        b.listen(&mut io, &mut q, 15, Edges::BOTH).unwrap();
        q.purged.clear();
        b.stop_listening(&mut io, &mut q);
        assert_eq!(io.listening[15], 0);
        assert_eq!(q.purged, [15, 25]);
        assert_eq!(b.listened(15), Edges::NONE);
        // Both pins still work: the REPL's `$led` after a Ctrl-C.
        assert_eq!(b.read(&io, 25), Ok(true));
        b.set(&mut io, 25, false).unwrap();
        assert_eq!(b.read(&io, 25), Ok(false));
        assert_eq!(b.pull(&mut io, 15, Pull::Down), Ok(()));
        // Listening can start again.
        b.listen(&mut io, &mut q, 15, Edges::RISING).unwrap();
        assert_eq!(b.listened(15), Edges::RISING);
    }

    #[test]
    fn edges_since_recovers_what_the_latch_lost() {
        // Latched and consistent with the levels: as latched.
        assert_eq!(edges_since(false, true, false, true), 1);
        assert_eq!(edges_since(true, false, true, false), 1);
        assert_eq!(edges_since(false, true, true, false), 2);
        assert_eq!(edges_since(true, true, true, true), 2);
        // Nothing latched, same level: nothing.
        assert_eq!(edges_since(true, false, false, true), 0);
        assert_eq!(edges_since(false, false, false, false), 0);
        // An edge cleared by the re-arm: the level tells.
        assert_eq!(edges_since(false, false, false, true), 1);
        assert_eq!(edges_since(true, false, false, false), 1);
        // A rise lost, then a latched fall back to low: both.
        assert_eq!(edges_since(false, false, true, false), 2);
        // A fall lost, then a latched rise back to high: both.
        assert_eq!(edges_since(true, true, false, true), 2);
        // A latched edge away and the level back where it was: the edge
        // back was lost.
        assert_eq!(edges_since(false, true, false, false), 2);
        assert_eq!(edges_since(true, false, true, true), 2);
        // The edge back latched and the level away: three edges.
        assert_eq!(edges_since(false, true, true, true), 3);
        assert_eq!(edges_since(false, false, true, true), 3);
        assert_eq!(edges_since(true, true, true, false), 3);
        assert_eq!(edges_since(true, true, false, false), 3);
    }

    fn kinds<const N: usize>(evs: [Option<Event>; N]) -> Vec<EventKind> {
        evs.iter().flatten().map(|e| e.kind).collect()
    }

    /// The events `edges_since` and `decode_edges` make together.
    fn decode(last: bool, rose: bool, fell: bool, now: bool, wanted: Edges) -> Vec<EventKind> {
        kinds(decode_edges(7, last, edges_since(last, rose, fell, now), wanted, 0))
    }

    #[test]
    fn every_latch_and_level_decodes_to_an_alternating_run_that_ends_at_the_level() {
        // All 16 cases: the events start with the edge that leaves the
        // level last reported, alternate, end at the level now, and hold
        // every latched kind; the replayed level is the program's.
        for bits in 0..16u8 {
            let (last, rose, fell, now) =
                (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            let evs = decode(last, rose, fell, now, Edges::BOTH);
            let mut level = last;
            for k in &evs {
                let up = *k == EventKind::PinRising;
                assert_eq!(up, !level, "case {bits:04b}: {evs:?} does not alternate from {last}");
                level = up;
            }
            assert_eq!(level, now, "case {bits:04b}: {evs:?} ends away from the level now");
            assert!(!rose || evs.contains(&EventKind::PinRising), "case {bits:04b}");
            assert!(!fell || evs.contains(&EventKind::PinFalling), "case {bits:04b}");
            assert!(evs.len() <= 3);
        }
    }

    #[test]
    fn edges_decode_in_order_from_the_level_last_reported_and_filter() {
        use EventKind::{PinFalling as F, PinRising as R};
        assert_eq!(decode(false, true, false, true, Edges::BOTH), [R]);
        assert_eq!(decode(true, false, true, false, Edges::BOTH), [F]);
        // A short pulse latched both edges and the level is back: in
        // order from the level before it.
        assert_eq!(decode(true, true, true, true, Edges::BOTH), [F, R]);
        assert_eq!(decode(false, true, true, false, Edges::BOTH), [R, F]);
        // From low, both latched and the pad high now (a Nano RP2040
        // Connect's pulled pin on its way up, t/hw/edges.raku): rise,
        // fall, rise. Ordered by the level now alone this was fall, rise:
        // a fall from low, and 'ff' in the program's log.
        assert_eq!(decode(false, true, true, true, Edges::BOTH), [R, F, R]);
        assert_eq!(decode(true, true, true, false, Edges::BOTH), [F, R, F]);
        // From high, a fall latched and the pad high again: the rise
        // back is reported (it was lost before, leaving the program low).
        assert_eq!(decode(true, false, true, true, Edges::BOTH), [F, R]);
        // Only listened edges become events.
        assert_eq!(decode(false, true, true, false, Edges::FALLING), [F]);
        assert_eq!(decode(false, true, true, true, Edges::FALLING), [F]);
        assert_eq!(decode(false, true, true, true, Edges::RISING), [R, R]);
        assert!(decode(false, true, false, true, Edges::FALLING).is_empty());
        let e = decode_edges(4, true, 1, Edges::BOTH, 42)
            .into_iter()
            .flatten()
            .next()
            .unwrap();
        assert_eq!(e.source, SourceId::pin(4));
        assert_eq!(e.kind, F);
        assert_eq!(e.timestamp_us, 42);
    }
}
