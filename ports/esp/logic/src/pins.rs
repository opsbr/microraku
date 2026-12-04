//! [`PinBank`]: the `hal::Pins` semantics of the ESP boards over a
//! [`PinIo`] that touches the chip, with the boards' refusals and the LED
//! capability (ADR 0018 D11), and [`edges_since`], which turns a GPIO
//! interrupt into edge events.
//!
//! The semantics are `hal-fake`'s (ADR 0005), as on the rp2 boards
//! (`rp2_logic::pins`, whose rules this follows call for call):
//!
//! | Call | Rule |
//! | --- | --- |
//! | `pin_configure(pin, mode, pull)` | the chip's GPIOs the board does not reserve; stops listening; an output starts low; removes the pin's queued events |
//! | `pin_set`, `pin_toggle` | outputs only (`WrongMode` otherwise) |
//! | `pin_read` | any configured pin: an output's latch, an input's level |
//! | `pin_listen(pin, edges)` | inputs only; removes queued edges no longer listened to; tracks the pin's drop counter |
//! | `pin_pull(pin, pull)` | inputs only |
//!
//! **Refusals** (`InvalidPin`): a GPIO the chip does not have, a pin the
//! board reserves (the USB-Serial-JTAG's D-/D+, the module's flash and
//! PSRAM, a QEMU board's UART0 console: [`crate::boards::Why`]), the S3's
//! GPIO45 as an output (its level at reset selects the flash voltage), and
//! the data GPIO of a WS2812 `LED` (the firmware drives it through RMT).
//! The ADR's sentences for these ("GPIO19 is the USB console on this
//! board") need an error with a message in `hal`, a core-crate change; M9
//! reports `InvalidPin`'s "invalid pin number". Strapping pins are not
//! refused; the ADR's one-time warning on `Pin.new` as an output needs a
//! warning channel the HAL does not have (later).
//!
//! **The LED** (`Pin.new('LED', :out)`): a plain active-high LED is its
//! GPIO (`RunTime::pin` gives the number). Any other LED is the pseudo pin
//! [`LED_PIN`], which only this bank knows: an active-low GPIO (writes
//! inverted, reads the logical level; the GPIO by number stays raw) or a
//! WS2812 (a virtual pin the firmware drives through [`LedIo`]; reads
//! return the last level written, `.toggle` writes its inverse). An input,
//! a pull or a listen on [`LED_PIN`] is `Unsupported` ("LED on this board
//! is an RGB LED driven by the firmware" in the ADR).

use hal::{Edges, Event, EventKind, HalError, PinId, PinMode, Pull, SourceId};
use port_common::board::Led;

use crate::boards::BoardDef;
use crate::chip::Chip;

/// The pseudo pin id of an LED that is not a plain active-high GPIO
/// (`vm_core::BoardIdentity::pin` returns it for `LED`). Above every
/// chip's GPIOs.
pub const LED_PIN: PinId = 0x100;

/// What [`PinBank`] needs from the chip: the GPIO matrix and IO MUX
/// registers, and an edge task per pin.
pub trait PinIo {
    /// Routes the pin to the GPIO function with its input buffer on (the
    /// first call takes the pin and starts its edge task; later ones undo
    /// what `repr('MMIO')` writes may have changed).
    fn claim(&mut self, pin: u8);
    /// Drives the pin (`true`) or releases it as an input (`false`).
    fn set_output_enable(&mut self, pin: u8, on: bool);
    /// The pad's pull resistors.
    fn set_pull(&mut self, pin: u8, pull: Pull);
    /// Sets the output latch (`GPIO_OUT`).
    fn write(&mut self, pin: u8, high: bool);
    /// The output latch as the chip holds it (MMIO writes change it behind
    /// the bank's back).
    fn latch(&self, pin: u8) -> bool;
    /// The level at the pad.
    fn read(&self, pin: u8) -> bool;
    /// Starts or stops edge interrupts (empty: stop).
    fn listen(&mut self, pin: u8, edges: Edges);
}

/// The firmware's driver of a WS2812 `LED`.
pub trait LedIo {
    /// Lights the LED (a fixed dim white) or turns it off.
    fn set_led(&mut self, on: bool);
}

/// What [`PinBank`] needs from the event queue.
pub trait PinEvents {
    /// Removes every queued event of `source`.
    fn purge(&mut self, source: SourceId);
    /// Removes queued edge events of `pin` whose edge is not in `edges`.
    fn retain_edges(&mut self, pin: PinId, edges: Edges);
    /// Reserves a drop counter for `source` (`$pin.dropped`).
    fn track(&mut self, source: SourceId);
}

/// The pins' HAL state, one bit per GPIO (the S3 has 49), and the LED's.
#[derive(Clone, Copy)]
pub struct PinBank {
    board: &'static BoardDef,
    configured: u64,
    outputs: u64,
    rising: u64,
    falling: u64,
    /// [`LED_PIN`] configured (always as an output).
    led_configured: bool,
    /// [`LED_PIN`]'s logical level (a WS2812's, which cannot be read back).
    led_on: bool,
}

/// A GPIO's bit, or `InvalidPin` for a pin programs may not use on
/// `board` (see the module docs).
fn gpio_bit(board: &BoardDef, pin: PinId) -> Result<u64, HalError> {
    let chip: Chip = board.chip;
    let Ok(n) = u8::try_from(pin) else {
        return Err(HalError::InvalidPin);
    };
    if !chip.has_gpio(n) || board.reserved(n).is_some() {
        return Err(HalError::InvalidPin);
    }
    if let Some(Led::Ws2812 { gpio }) = board.run.led {
        if gpio == n {
            return Err(HalError::InvalidPin);
        }
    }
    Ok(1 << n)
}

fn set_bit(mask: &mut u64, bit: u64, on: bool) {
    if on {
        *mask |= bit;
    } else {
        *mask &= !bit;
    }
}

impl PinBank {
    /// No pin configured, on `board`.
    pub const fn new(board: &'static BoardDef) -> Self {
        PinBank {
            board,
            configured: 0,
            outputs: 0,
            rising: 0,
            falling: 0,
            led_configured: false,
            led_on: false,
        }
    }

    /// The board's LED when [`LED_PIN`] names it.
    fn led(&self, pin: PinId) -> Option<Led> {
        if pin != LED_PIN {
            return None;
        }
        match self.board.run.led {
            Some(Led::Gpio {
                active_low: false, ..
            })
            | None => None,
            other => other,
        }
    }

    /// `Pins::pin_configure`.
    pub fn configure(
        &mut self,
        io: &mut impl PinIo,
        led_io: &mut impl LedIo,
        q: &mut impl PinEvents,
        pin: PinId,
        mode: PinMode,
        pull: Pull,
    ) -> Result<(), HalError> {
        if let Some(led) = self.led(pin) {
            if mode != PinMode::Output {
                return Err(HalError::Unsupported);
            }
            match led {
                Led::Gpio { gpio, .. } => {
                    io.claim(gpio);
                    // Off is high on an active-low LED: latch it before
                    // driving, so the LED never flashes.
                    io.write(gpio, true);
                    io.set_pull(gpio, Pull::None);
                    io.set_output_enable(gpio, true);
                }
                Led::Ws2812 { .. } => led_io.set_led(false),
            }
            self.led_configured = true;
            self.led_on = false;
            q.purge(SourceId::pin(pin));
            return Ok(());
        }
        let b = gpio_bit(self.board, pin)?;
        let p = pin as u8;
        if mode == PinMode::Output && self.board.chip.refused_output() == Some(p) {
            return Err(HalError::InvalidPin);
        }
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
        let b = gpio_bit(self.board, pin)?;
        if self.configured & self.outputs & b == 0 {
            return Err(HalError::WrongMode);
        }
        Ok(pin as u8)
    }

    /// Sets the LED's logical level.
    fn set_led(
        &mut self,
        led: Led,
        io: &mut impl PinIo,
        led_io: &mut impl LedIo,
        on: bool,
    ) -> Result<(), HalError> {
        if !self.led_configured {
            return Err(HalError::WrongMode);
        }
        match led {
            Led::Gpio { gpio, .. } => io.write(gpio, !on),
            Led::Ws2812 { .. } => led_io.set_led(on),
        }
        self.led_on = on;
        Ok(())
    }

    /// The LED's logical level.
    fn led_level(&self, led: Led, io: &impl PinIo) -> Result<bool, HalError> {
        if !self.led_configured {
            return Err(HalError::WrongMode);
        }
        Ok(match led {
            Led::Gpio { gpio, .. } => !io.latch(gpio),
            Led::Ws2812 { .. } => self.led_on,
        })
    }

    /// `Pins::pin_set`.
    pub fn set(
        &mut self,
        io: &mut impl PinIo,
        led_io: &mut impl LedIo,
        pin: PinId,
        high: bool,
    ) -> Result<(), HalError> {
        if let Some(led) = self.led(pin) {
            return self.set_led(led, io, led_io, high);
        }
        io.write(self.output(pin)?, high);
        Ok(())
    }

    /// `Pins::pin_toggle`: the new level.
    pub fn toggle(
        &mut self,
        io: &mut impl PinIo,
        led_io: &mut impl LedIo,
        pin: PinId,
    ) -> Result<bool, HalError> {
        if let Some(led) = self.led(pin) {
            let high = !self.led_level(led, io)?;
            self.set_led(led, io, led_io, high)?;
            return Ok(high);
        }
        let p = self.output(pin)?;
        let high = !io.latch(p);
        io.write(p, high);
        Ok(high)
    }

    /// `Pins::pin_read`: an output's latch, an input's level.
    pub fn read(&self, io: &impl PinIo, pin: PinId) -> Result<bool, HalError> {
        if let Some(led) = self.led(pin) {
            return self.led_level(led, io);
        }
        let b = gpio_bit(self.board, pin)?;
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
        if self.led(pin).is_some() {
            return Err(HalError::Unsupported);
        }
        let b = gpio_bit(self.board, pin)?;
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

    /// `Pins::pin_pull`: an input's pull, listening untouched.
    pub fn pull(&self, io: &mut impl PinIo, pin: PinId, pull: Pull) -> Result<(), HalError> {
        if self.led(pin).is_some() {
            return Err(HalError::Unsupported);
        }
        let b = gpio_bit(self.board, pin)?;
        if self.configured & !self.outputs & b == 0 {
            return Err(HalError::WrongMode);
        }
        io.set_pull(pin as u8, pull);
        Ok(())
    }

    /// The edges `pin` listens to (none for a pin it cannot).
    pub fn listened(&self, pin: PinId) -> Edges {
        let Ok(b) = gpio_bit(self.board, pin) else {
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

    /// After a job: stop listening everywhere and remove the pins' queued
    /// events; configurations stay (the REPL goes on in the job's VM).
    pub fn stop_listening(&mut self, io: &mut impl PinIo, q: &mut impl PinEvents) {
        let listening = self.rising | self.falling;
        for pin in 0..64u16 {
            let b = 1u64 << pin;
            if listening & b != 0 {
                io.listen(pin as u8, Edges::NONE);
            }
            if self.configured & b != 0 {
                q.purge(SourceId::pin(pin));
            }
        }
        self.rising = 0;
        self.falling = 0;
    }

    /// Before a program starts in a fresh VM: stop listening and forget
    /// every configuration (output levels and the LED stay as they are).
    pub fn reset(&mut self, io: &mut impl PinIo, q: &mut impl PinEvents) {
        self.stop_listening(io, q);
        *self = PinBank::new(self.board);
    }
}

/// Which edges happened on a pin since its edge task last reported it at
/// `last_level`, when its any-edge interrupt `fired` and the pad is at
/// `level_now`. The ESP GPIO latches one interrupt bit per pin, not one per
/// direction (unlike the RP2's `INTR` latches), so the level decides: a
/// different level is one edge towards it; the same level after an
/// interrupt is a pulse, both edges (their order follows from the level,
/// [`decode_edges`]); no interrupt and the same level is nothing. Two
/// pulses before the task runs still count as one.
pub const fn edges_since(last_level: bool, fired: bool, level_now: bool) -> (bool, bool) {
    if level_now != last_level {
        (level_now, !level_now)
    } else if fired {
        (true, true)
    } else {
        (false, false)
    }
}

/// The events one wake-up of `pin`'s edge task reports: the edges the
/// program listens to (`wanted`), stamped `at_us`, in the order the level
/// now implies (high: falling came first).
pub fn decode_edges(
    pin: PinId,
    rose: bool,
    fell: bool,
    level_now: bool,
    wanted: Edges,
    at_us: u64,
) -> [Option<Event>; 2] {
    let source = SourceId::pin(pin);
    let rising = (rose && wanted.contains(Edges::RISING))
        .then(|| Event::new(source, EventKind::PinRising, at_us));
    let falling = (fell && wanted.contains(Edges::FALLING))
        .then(|| Event::new(source, EventKind::PinFalling, at_us));
    if level_now {
        [falling, rising]
    } else {
        [rising, falling]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards::{
        ESP32C3_QEMU, ESP32C3_RUST, ESP32C6_DEVKITC, ESP32S3_DEVKITC, ESP32S3_XIAO,
    };
    use std::vec::Vec;

    #[derive(Default)]
    struct FakeIo {
        log: Vec<(&'static str, u8)>,
        oe: u64,
        out: u64,
        level: u64,
        listening: u64,
    }

    impl PinIo for FakeIo {
        fn claim(&mut self, pin: u8) {
            self.log.push(("claim", pin));
        }
        fn set_output_enable(&mut self, pin: u8, on: bool) {
            set_bit(&mut self.oe, 1 << pin, on);
        }
        fn set_pull(&mut self, pin: u8, _pull: Pull) {
            self.log.push(("pull", pin));
        }
        fn write(&mut self, pin: u8, high: bool) {
            set_bit(&mut self.out, 1 << pin, high);
        }
        fn latch(&self, pin: u8) -> bool {
            self.out & (1 << pin) != 0
        }
        fn read(&self, pin: u8) -> bool {
            self.level & (1 << pin) != 0
        }
        fn listen(&mut self, pin: u8, edges: Edges) {
            set_bit(&mut self.listening, 1 << pin, !edges.is_empty());
        }
    }

    #[derive(Default)]
    struct FakeLed(Vec<bool>);
    impl LedIo for FakeLed {
        fn set_led(&mut self, on: bool) {
            self.0.push(on);
        }
    }

    #[derive(Default)]
    struct FakeQ {
        purged: Vec<SourceId>,
        tracked: Vec<SourceId>,
    }
    impl PinEvents for FakeQ {
        fn purge(&mut self, source: SourceId) {
            self.purged.push(source);
        }
        fn retain_edges(&mut self, _pin: PinId, _edges: Edges) {}
        fn track(&mut self, source: SourceId) {
            self.tracked.push(source);
        }
    }

    static C6: BoardDef = ESP32C6_DEVKITC;
    static C3: BoardDef = ESP32C3_RUST;
    static C3Q: BoardDef = ESP32C3_QEMU;
    static S3: BoardDef = ESP32S3_DEVKITC;
    static XIAO: BoardDef = ESP32S3_XIAO;

    fn parts() -> (FakeIo, FakeLed, FakeQ) {
        (FakeIo::default(), FakeLed::default(), FakeQ::default())
    }

    #[test]
    fn outputs_and_inputs_as_hal_fake() {
        let (mut io, mut led, mut q) = parts();
        let mut b = PinBank::new(&C6);
        assert_eq!(b.set(&mut io, &mut led, 2, true), Err(HalError::WrongMode));
        b.configure(&mut io, &mut led, &mut q, 2, PinMode::Output, Pull::Up)
            .unwrap();
        assert!(io.oe & 4 != 0 && io.out & 4 == 0, "an output starts low");
        b.set(&mut io, &mut led, 2, true).unwrap();
        assert_eq!(b.read(&io, 2), Ok(true));
        assert_eq!(b.toggle(&mut io, &mut led, 2), Ok(false));
        assert_eq!(
            b.listen(&mut io, &mut q, 2, Edges::BOTH),
            Err(HalError::WrongMode)
        );
        b.configure(&mut io, &mut led, &mut q, 3, PinMode::Input, Pull::Up)
            .unwrap();
        io.level = 1 << 3;
        assert_eq!(b.read(&io, 3), Ok(true));
        b.listen(&mut io, &mut q, 3, Edges::RISING).unwrap();
        assert_eq!(b.listened(3), Edges::RISING);
        assert!(io.listening & 8 != 0);
        assert_eq!(q.tracked, [SourceId::pin(3)]);
        // Reconfiguring stops listening and purges.
        b.configure(&mut io, &mut led, &mut q, 3, PinMode::Input, Pull::None)
            .unwrap();
        assert_eq!(b.listened(3), Edges::NONE);
        assert!(io.listening & 8 == 0);
        b.listen(&mut io, &mut q, 3, Edges::BOTH).unwrap();
        b.stop_listening(&mut io, &mut q);
        assert_eq!(b.listened(3), Edges::NONE);
        assert_eq!(b.read(&io, 3), Ok(true), "configurations stay");
        b.reset(&mut io, &mut q);
        assert_eq!(b.read(&io, 3), Err(HalError::WrongMode));
    }

    /// ADR 0018 D11: reserved pins, missing GPIOs, the WS2812's data pin.
    #[test]
    fn refusals() {
        let (mut io, mut led, mut q) = parts();
        let mut c6 = PinBank::new(&C6);
        for pin in [12, 13, 24, 25, 26, 28, 29, 30, 31, 8, 64, 1000] {
            assert_eq!(
                c6.configure(&mut io, &mut led, &mut q, pin, PinMode::Input, Pull::None),
                Err(HalError::InvalidPin),
                "C6 GPIO{pin}"
            );
        }
        // Strapping pins are allowed (the ADR's warning needs a channel).
        for pin in [4, 5, 9, 15, 27] {
            assert!(c6
                .configure(&mut io, &mut led, &mut q, pin, PinMode::Output, Pull::None)
                .is_ok());
        }
        let mut c3 = PinBank::new(&C3);
        for pin in [12, 17, 18, 19, 22] {
            assert_eq!(
                c3.configure(&mut io, &mut led, &mut q, pin, PinMode::Output, Pull::None),
                Err(HalError::InvalidPin)
            );
        }
        assert!(c3
            .configure(&mut io, &mut led, &mut q, 20, PinMode::Output, Pull::None)
            .is_ok());
        let mut qemu = PinBank::new(&C3Q);
        for pin in [20, 21] {
            assert_eq!(
                qemu.configure(&mut io, &mut led, &mut q, pin, PinMode::Input, Pull::None),
                Err(HalError::InvalidPin),
                "the QEMU board's UART0 console"
            );
        }
        let mut s3 = PinBank::new(&S3);
        assert_eq!(
            s3.configure(&mut io, &mut led, &mut q, 45, PinMode::Output, Pull::None),
            Err(HalError::InvalidPin),
            "GPIO45 selects the flash voltage"
        );
        assert!(s3
            .configure(&mut io, &mut led, &mut q, 45, PinMode::Input, Pull::None)
            .is_ok());
        for pin in [22, 25, 33, 37, 19, 20, 49] {
            assert_eq!(
                s3.configure(&mut io, &mut led, &mut q, pin, PinMode::Input, Pull::None),
                Err(HalError::InvalidPin),
                "S3 GPIO{pin}"
            );
        }
        assert!(s3
            .configure(&mut io, &mut led, &mut q, 48, PinMode::Output, Pull::None)
            .is_ok());
        assert!(io.oe & (1 << 48) != 0, "GPIO 32-48 use the high bits");
    }

    /// A WS2812 `LED` is a virtual pin: writes, reads of the last level,
    /// toggles; no input, pull or listen.
    #[test]
    fn ws2812_led() {
        let (mut io, mut led, mut q) = parts();
        let mut b = PinBank::new(&C6);
        assert_eq!(
            b.set(&mut io, &mut led, LED_PIN, true),
            Err(HalError::WrongMode)
        );
        assert_eq!(
            b.configure(
                &mut io,
                &mut led,
                &mut q,
                LED_PIN,
                PinMode::Input,
                Pull::None
            ),
            Err(HalError::Unsupported)
        );
        b.configure(
            &mut io,
            &mut led,
            &mut q,
            LED_PIN,
            PinMode::Output,
            Pull::None,
        )
        .unwrap();
        assert_eq!(led.0, [false]);
        assert_eq!(b.read(&io, LED_PIN), Ok(false));
        assert_eq!(b.toggle(&mut io, &mut led, LED_PIN), Ok(true));
        assert_eq!(b.toggle(&mut io, &mut led, LED_PIN), Ok(false));
        b.set(&mut io, &mut led, LED_PIN, true).unwrap();
        assert_eq!(b.read(&io, LED_PIN), Ok(true));
        assert_eq!(led.0, [false, true, false, true]);
        assert_eq!(
            b.listen(&mut io, &mut q, LED_PIN, Edges::BOTH),
            Err(HalError::Unsupported)
        );
        assert_eq!(
            b.pull(&mut io, LED_PIN, Pull::Up),
            Err(HalError::Unsupported)
        );
        assert!(io.log.is_empty(), "no GPIO touched");
        // A board whose LED is a plain GPIO has no pseudo pin.
        let mut c3 = PinBank::new(&C3);
        assert_eq!(
            c3.configure(
                &mut io,
                &mut led,
                &mut q,
                LED_PIN,
                PinMode::Output,
                Pull::None
            ),
            Err(HalError::InvalidPin)
        );
    }

    /// An active-low LED: `LED` high drives the GPIO low; the GPIO by
    /// number stays raw.
    #[test]
    fn active_low_led() {
        let (mut io, mut led, mut q) = parts();
        let mut b = PinBank::new(&XIAO);
        b.configure(
            &mut io,
            &mut led,
            &mut q,
            LED_PIN,
            PinMode::Output,
            Pull::None,
        )
        .unwrap();
        assert!(
            io.oe & (1 << 21) != 0 && io.out & (1 << 21) != 0,
            "off: high"
        );
        b.set(&mut io, &mut led, LED_PIN, true).unwrap();
        assert!(io.out & (1 << 21) == 0, "on: low");
        assert_eq!(b.read(&io, LED_PIN), Ok(true));
        assert_eq!(b.toggle(&mut io, &mut led, LED_PIN), Ok(false));
        assert!(io.out & (1 << 21) != 0);
        assert!(led.0.is_empty());
        b.configure(&mut io, &mut led, &mut q, 21, PinMode::Output, Pull::None)
            .unwrap();
        b.set(&mut io, &mut led, 21, true).unwrap();
        assert_eq!(b.read(&io, 21), Ok(true), "the number is raw");
    }

    #[test]
    fn edges_from_one_latch() {
        // A level change is one edge towards it.
        assert_eq!(edges_since(false, true, true), (true, false));
        assert_eq!(edges_since(true, true, false), (false, true));
        // Even when the interrupt was cleared by a re-arm.
        assert_eq!(edges_since(false, false, true), (true, false));
        // The same level after an interrupt: a pulse.
        assert_eq!(edges_since(false, true, false), (true, true));
        assert_eq!(edges_since(true, true, true), (true, true));
        assert_eq!(edges_since(true, false, true), (false, false));
        // A low pulse ends high: falling first.
        let [a, b] = decode_edges(3, true, true, true, Edges::BOTH, 7);
        assert_eq!(a.map(|e| e.kind), Some(EventKind::PinFalling));
        assert_eq!(b.map(|e| e.kind), Some(EventKind::PinRising));
        let [a, b] = decode_edges(3, true, true, false, Edges::RISING, 7);
        assert_eq!(
            a.map(|e| (e.kind, e.timestamp_us)),
            Some((EventKind::PinRising, 7))
        );
        assert_eq!(b, None);
    }
}
