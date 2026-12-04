//! The board's WS2812 `LED` (ADR 0018 D11): the DevKits' addressable RGB
//! LED, driven through RMT channel 0 as a virtual pin
//! (`esp_logic::pins::LED_PIN`): on is a fixed dim white, off is black.
//! About 50 lines instead of `esp-hal-smartled` (which pulls `thiserror`).
//!
//! RMT counts at 80 MHz (12.5 ns): a 0 bit is 0.4 µs high and 0.85 µs low,
//! a 1 bit 0.8 µs high and 0.45 µs low (WS2812B datasheet), 24 bits in GRB
//! order, then [`RESET_GAP`]: 300 µs low, longer than any of the parts'
//! reset (latch) times (WS2812 50 µs, SK6812 80 µs, WS2812B-V5 280 µs), so
//! two writes in a row never run together into one 48-bit frame (whose
//! second half a single LED would pass on to a next pixel that is not
//! there, losing a fast `toggle`). Its zero-length second half is the end
//! marker. 25 codes fit one 48-word RMT memory block, so a frame needs no
//! refill. A write waits for its frame and the gap (about 330 µs).
//!
//! Boards whose LED is a GPIO (plain or active-low) drive it through
//! `crate::pins`; on those, and on boards without an LED, [`WsLed`] does
//! nothing.

use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal::gpio::{AnyPin, Level};
use esp_hal::peripherals::RMT;
use esp_hal::rmt::{Channel, PulseCode, Rmt, Tx, TxChannelConfig, TxChannelCreator};
use esp_hal::time::Rate;
use esp_hal::Blocking;
use esp_logic::pins::LedIo;
use port_common::board::Led;

use crate::BOARD;

/// The RMT channel driving the LED, once [`init`] ran on a WS2812 board.
static CHANNEL: Mutex<RefCell<Option<Channel<'static, Blocking, Tx>>>> =
    Mutex::new(RefCell::new(None));

/// The dim white: each of G, R and B at 16 of 255.
const ON_GRB: u32 = 0x10_10_10;

/// Bit timings in 12.5 ns ticks.
const T0H: u16 = 32;
const T0L: u16 = 68;
const T1H: u16 = 64;
const T1L: u16 = 36;

/// The low period after a frame (24,000 ticks: 300 µs) that latches it; a
/// zero second length makes it the end marker too.
const RESET_GAP: PulseCode = PulseCode::new(Level::Low, 24_000, Level::Low, 0);

/// Sets up RMT channel 0 on the WS2812's data GPIO and turns the LED off;
/// does nothing on a board whose LED is not a WS2812.
///
/// Not inlined into `main`: on its own, esp-hal's pin connection folds to
/// the RMT signal; inlined into a larger `main` it kept a general path
/// whose panic formats an `OutputSignal`, and that `Debug` impl's two
/// 1 KiB switch tables then sit in RAM (esp-hal's
/// `place-switch-tables-in-ram`; measured on the C6, 2,048 B).
#[inline(never)]
pub fn init(rmt: RMT<'static>) {
    let Some(Led::Ws2812 { gpio }) = BOARD.run.led else {
        return;
    };
    let Ok(rmt) = Rmt::new(rmt, Rate::from_mhz(80)) else {
        return;
    };
    let config = TxChannelConfig::default()
        .with_clk_divider(1)
        .with_idle_output_level(Level::Low)
        .with_idle_output(true);
    let Ok(channel) = rmt.channel0.configure_tx(&config) else {
        return;
    };
    // SAFETY: the WS2812's data GPIO is refused to programs
    // (`esp_logic::pins`) and taken by nothing else.
    let channel = channel.with_pin(unsafe { AnyPin::steal(gpio) });
    critical_section::with(|cs| *CHANNEL.borrow_ref_mut(cs) = Some(channel));
    WsLed.set_led(false);
}

/// The WS2812 as the pin bank's [`LedIo`].
pub struct WsLed;

impl LedIo for WsLed {
    fn set_led(&mut self, on: bool) {
        let grb = if on { ON_GRB } else { 0 };
        let mut frame = [RESET_GAP; 25];
        for (i, code) in frame.iter_mut().take(24).enumerate() {
            let one = grb & (1 << (23 - i)) != 0;
            let (high, low) = if one { (T1H, T1L) } else { (T0H, T0L) };
            *code = PulseCode::new(Level::High, high, Level::Low, low);
        }
        critical_section::with(|cs| {
            let mut slot = CHANNEL.borrow_ref_mut(cs);
            let Some(channel) = slot.take() else {
                return;
            };
            *slot = Some(match channel.transmit(&frame) {
                Ok(tx) => match tx.wait() {
                    Ok(ch) | Err((_, ch)) => ch,
                },
                Err((_, ch)) => ch,
            });
        });
    }
}
