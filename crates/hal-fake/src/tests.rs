//! Behavioural tests of `FakeHal` through the `hal` traits.

use hal::{
    Clock, Console, Edges, Event, EventKind, Events, Hal, HalError, LineReader, Mmio, PinMode,
    Pins, Pull, SourceId, Timers, Uart, Wake,
};

use crate::{sio, Access, Action, ConsoleMode, FakeConfig, FakeHal, PinActivity, Script};

const MS: u64 = 1_000;
const S: u64 = 1_000_000;

/// Drains every event until the HAL reports a deadline or exhaustion.
fn drain_until(
    hal: &mut dyn Hal,
    deadline: Option<u64>,
    mut on: impl FnMut(&mut dyn Hal, Event),
) -> Wake {
    loop {
        match hal.wait_for_event(deadline) {
            Wake::Event => {
                while let Some(e) = hal.poll_event() {
                    on(hal, e);
                }
            }
            other => return other,
        }
    }
}

#[test]
fn blink_every_500ms() {
    let mut fake = FakeHal::new();
    let hal: &mut dyn Hal = &mut fake;
    hal.pin_configure(25, PinMode::Output, Pull::None).unwrap();
    hal.timer_start(0, 0, 500 * MS).unwrap();
    let wake = drain_until(hal, Some(3 * S), |hal, e| {
        assert_eq!(e.source, SourceId::timer(0));
        assert_eq!(e.kind, EventKind::TimerFired);
        assert_eq!(e.timestamp_us, hal.now_us());
        hal.pin_toggle(25).unwrap();
    });
    assert_eq!(wake, Wake::Deadline);
    assert_eq!(fake.now_us(), 3 * S);
    let hist = fake.pin_history(25);
    let times: Vec<u64> = hist.iter().map(|h| h.0).collect();
    assert_eq!(times, (0..=6).map(|i| i * 500 * MS).collect::<Vec<_>>());
    for (i, (_, level)) in hist.iter().enumerate() {
        assert_eq!(*level, i % 2 == 0, "toggle {i}");
    }
    assert_eq!(fake.pin_output(25), Some(true));
}

#[test]
fn button_falling_edges_from_script() {
    let mut fake = FakeHal::from_script(
        "at 500ms pin 15 falling\n\
         at 600ms pin 15 rising\n\
         at 1.2s pin 15 falling",
    )
    .unwrap();
    fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
    fake.pin_listen(15, Edges::FALLING).unwrap();
    let mut seen = Vec::new();
    let wake = drain_until(&mut fake, None, |_, e| {
        seen.push((e.source, e.kind, e.timestamp_us))
    });
    assert_eq!(wake, Wake::Exhausted);
    assert_eq!(
        seen,
        [
            (SourceId::pin(15), EventKind::PinFalling, 500 * MS),
            (SourceId::pin(15), EventKind::PinFalling, 1_200 * MS),
        ]
    );
    assert_eq!(fake.now_us(), 1_200 * MS);
    assert_eq!(fake.pin_read(15), Ok(false));
}

#[test]
fn edge_and_level_semantics() {
    let mut fake = FakeHal::new();
    fake.pin_configure(2, PinMode::Input, Pull::Down).unwrap();
    fake.pin_listen(2, Edges::BOTH).unwrap();
    assert_eq!(fake.pin_read(2), Ok(false));
    // `low` on a low pin: no edge. `falling` on a low pin: still one edge.
    fake.inject(Action::PinLevel {
        pin: 2,
        high: false,
    })
    .unwrap();
    assert_eq!(fake.poll_event(), None);
    fake.inject(Action::PinEdge {
        pin: 2,
        rising: false,
    })
    .unwrap();
    assert_eq!(
        fake.poll_event().map(|e| e.kind),
        Some(EventKind::PinFalling)
    );
    fake.inject(Action::PinLevel { pin: 2, high: true })
        .unwrap();
    fake.inject(Action::PinLevel { pin: 2, high: true })
        .unwrap();
    assert_eq!(
        fake.poll_event().map(|e| e.kind),
        Some(EventKind::PinRising)
    );
    assert_eq!(fake.poll_event(), None);
    // Pull-up makes the idle level high.
    fake.pin_configure(3, PinMode::Input, Pull::Up).unwrap();
    assert_eq!(fake.pin_read(3), Ok(true));
    assert_eq!(fake.pin_input(3), Some(true));
}

#[test]
fn unlistened_and_reconfigured_pins_produce_no_events() {
    let mut fake = FakeHal::new();
    fake.pin_configure(4, PinMode::Input, Pull::None).unwrap();
    fake.inject(Action::PinEdge {
        pin: 4,
        rising: true,
    })
    .unwrap();
    assert_eq!(fake.poll_event(), None);
    assert_eq!(fake.pin_read(4), Ok(true));
    fake.pin_listen(4, Edges::RISING).unwrap();
    fake.pin_configure(4, PinMode::Input, Pull::None).unwrap();
    assert_eq!(fake.pin_edges(4), Edges::NONE);
    fake.inject(Action::PinEdge {
        pin: 4,
        rising: true,
    })
    .unwrap();
    assert_eq!(fake.poll_event(), None);
    // Outputs read their latch, never the externally driven level.
    fake.pin_configure(5, PinMode::Output, Pull::None).unwrap();
    fake.inject(Action::PinLevel { pin: 5, high: true })
        .unwrap();
    assert_eq!(fake.pin_read(5), Ok(false));
    assert_eq!(fake.poll_event(), None);
}

#[test]
fn pull_changes_keep_listening_and_make_edges() {
    let mut fake = FakeHal::new();
    fake.pin_configure(2, PinMode::Input, Pull::Down).unwrap();
    fake.pin_listen(2, Edges::BOTH).unwrap();
    fake.pin_pull(2, Pull::Up).unwrap();
    assert_eq!(fake.pin_read(2), Ok(true));
    assert_eq!(fake.pin_edges(2), Edges::BOTH, "still listening");
    // Same pull again, or none: the level stays, so no edge.
    fake.pin_pull(2, Pull::Up).unwrap();
    fake.pin_pull(2, Pull::None).unwrap();
    assert_eq!(fake.pin_read(2), Ok(true));
    fake.pin_pull(2, Pull::Down).unwrap();
    let kinds: Vec<_> = std::iter::from_fn(|| fake.poll_event().map(|e| e.kind)).collect();
    assert_eq!(kinds, [EventKind::PinRising, EventKind::PinFalling]);
    assert!(fake.trace_text().contains("pin.pull pin=2 pull=up"));
    // Inputs only.
    assert_eq!(fake.pin_pull(9, Pull::Up), Err(HalError::WrongMode));
    fake.pin_configure(9, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.pin_pull(9, Pull::Up), Err(HalError::WrongMode));
    assert_eq!(fake.pin_pull(30, Pull::Up), Err(HalError::InvalidPin));
}

#[test]
fn pin_errors() {
    let mut fake = FakeHal::new();
    assert_eq!(
        fake.pin_configure(30, PinMode::Output, Pull::None),
        Err(HalError::InvalidPin)
    );
    assert_eq!(fake.pin_read(1), Err(HalError::WrongMode), "unconfigured");
    assert_eq!(fake.pin_set(1, true), Err(HalError::WrongMode));
    assert_eq!(fake.pin_listen(1, Edges::BOTH), Err(HalError::WrongMode));
    fake.pin_configure(1, PinMode::Input, Pull::None).unwrap();
    assert_eq!(fake.pin_set(1, true), Err(HalError::WrongMode));
    assert_eq!(fake.pin_toggle(1), Err(HalError::WrongMode));
    fake.pin_configure(1, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.pin_listen(1, Edges::BOTH), Err(HalError::WrongMode));
    assert_eq!(fake.pin_toggle(1), Ok(true));
    assert_eq!(fake.pin_toggle(1), Ok(false));
    assert_eq!(fake.pin_mode(1), Some(PinMode::Output));
    assert_eq!(fake.pin_writes().len(), 2);
}

#[test]
fn timers_one_shot_periodic_cancel_restart() {
    let mut fake = FakeHal::new();
    assert_eq!(fake.timer_slots(), 16);
    assert_eq!(fake.timer_start(16, 0, 0), Err(HalError::InvalidTimer));
    assert_eq!(fake.timer_cancel(16), Err(HalError::InvalidTimer));

    fake.timer_start(1, 100, 0).unwrap();
    fake.timer_start(2, 50, 30).unwrap();
    assert_eq!(fake.timer_deadline(1), Some(100));
    fake.advance_to(200);
    let fired: Vec<(u16, u64)> = std::iter::from_fn(|| fake.poll_event())
        .map(|e| (e.source.index(), e.timestamp_us))
        .collect();
    assert_eq!(
        fired,
        [
            (2, 50),
            (2, 80),
            (1, 100),
            (2, 110),
            (2, 140),
            (2, 170),
            (2, 200)
        ]
    );
    assert_eq!(fake.timer_deadline(1), None, "one-shot is done");
    assert_eq!(fake.timer_cancel(1), Ok(false));
    assert_eq!(fake.timer_cancel(2), Ok(true));
    fake.advance_by(1_000);
    assert_eq!(fake.poll_event(), None);

    // Restarting replaces the schedule, relative to now.
    fake.timer_start(3, 10, 0).unwrap();
    fake.timer_start(3, 20, 0).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(fake.poll_event().map(|e| e.timestamp_us), Some(1_220));
    assert_eq!(fake.wait_for_event(None), Wake::Exhausted);
}

#[test]
fn zero_delay_timer_fires_at_once() {
    let mut fake = FakeHal::new();
    fake.advance_to(7);
    fake.timer_start(0, 0, 0).unwrap();
    let e = fake.poll_event().expect("due now");
    assert_eq!((e.source, e.timestamp_us), (SourceId::timer(0), 7));
}

#[test]
fn ties_apply_script_before_timers_in_id_order() {
    let mut fake = FakeHal::from_script("at 100us custom 1 9").unwrap();
    fake.timer_start(5, 100, 0).unwrap();
    fake.timer_start(4, 100, 0).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    let order: Vec<SourceId> = std::iter::from_fn(|| fake.poll_event())
        .map(|e| e.source)
        .collect();
    assert_eq!(
        order,
        [SourceId::custom(1), SourceId::timer(4), SourceId::timer(5)]
    );
}

#[test]
fn wait_for_event_deadlines() {
    let mut fake = FakeHal::from_script("at 1s custom 0 1").unwrap();
    assert_eq!(fake.wait_for_event(Some(400 * MS)), Wake::Deadline);
    assert_eq!(fake.now_us(), 400 * MS);
    // A deadline in the past returns at once without moving time.
    assert_eq!(fake.wait_for_event(Some(10)), Wake::Deadline);
    assert_eq!(fake.now_us(), 400 * MS);
    // Event exactly at the deadline wins.
    assert_eq!(fake.wait_for_event(Some(S)), Wake::Event);
    assert_eq!(fake.now_us(), S);
    // A pending event returns immediately, even with a past deadline.
    assert_eq!(fake.wait_for_event(Some(0)), Wake::Event);
    assert!(fake.poll_event().is_some());
    assert_eq!(fake.wait_for_event(None), Wake::Exhausted);
    assert_eq!(fake.wait_for_event(Some(5 * S)), Wake::Deadline);
    assert_eq!(fake.now_us(), 5 * S);
}

#[test]
fn stimuli_without_events_do_not_wake() {
    // A level change on an unlistened pin advances time but does not wake.
    let mut fake = FakeHal::from_script("at 1s pin 7 high\nat 2s custom 0 0").unwrap();
    fake.pin_configure(7, PinMode::Input, Pull::None).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(fake.now_us(), 2 * S);
    assert_eq!(fake.pin_read(7), Ok(true));
    assert_eq!(fake.pending_stimuli(), 0);
}

#[test]
fn overflow_drops_newest_and_counts_per_source() {
    let mut fake = FakeHal::with_config(FakeConfig {
        queue_capacity: 2,
        ..FakeConfig::default()
    });
    fake.load_script(Script::parse(&"at 1s pin 15 falling\n".repeat(5)).unwrap())
        .unwrap();
    fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
    fake.pin_listen(15, Edges::FALLING).unwrap();
    fake.timer_start(0, S, 0).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(fake.queued_events(), 2);
    let hal: &mut dyn Hal = &mut fake;
    assert_eq!(hal.events_dropped(SourceId::pin(15)), 3);
    assert_eq!(hal.events_dropped(SourceId::timer(0)), 1);
    assert_eq!(hal.events_dropped(SourceId::pin(14)), 0);
    assert!(fake
        .trace_text()
        .contains("event.dropped source=timer0 kind=fired"));
}

#[test]
fn uart_rx_events_reads_and_tx_capture() {
    let mut fake = FakeHal::from_script(
        "at 1s uart0 rx 'ab'\n\
         at 2s uart1 rx \"xyz\"",
    )
    .unwrap();
    fake.uart_configure(0, 115_200).unwrap();
    fake.uart_listen(0, true).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    let got: Vec<EventKind> = std::iter::from_fn(|| fake.poll_event())
        .map(|e| e.kind)
        .collect();
    assert_eq!(got, [EventKind::UartRx(b'a'), EventKind::UartRx(b'b')]);
    // uart1 is not listening: bytes wait for uart_read.
    assert_eq!(fake.wait_for_event(None), Wake::Exhausted);
    let mut buf = [0u8; 2];
    assert_eq!(fake.uart_read(1, &mut buf), Ok(2));
    assert_eq!(&buf, b"xy");
    assert_eq!(fake.uart_read(1, &mut buf), Ok(1));
    assert_eq!(fake.uart_read(1, &mut buf), Ok(0));

    assert_eq!(fake.uart_write(0, b"hello"), Ok(5));
    assert_eq!(fake.uart_tx(0), b"hello");
    assert_eq!(fake.take_uart_tx(0), b"hello");
    assert!(fake.uart_tx(0).is_empty());

    assert_eq!(fake.uart_write(2, b"x"), Err(HalError::InvalidUart));
    assert_eq!(fake.uart_configure(0, 0), Err(HalError::InvalidConfig));
    assert!(fake.uart_tx(9).is_empty());
}

#[test]
fn console_capture_and_repl_input() {
    let mut fake =
        FakeHal::from_script("at 1s console \"say 1\\nsay\"\nat 2s console \" 2\\r\\n\"").unwrap();
    {
        let console: &mut dyn Console = &mut fake;
        console.console_write_str("ok 1 - hi\n");
        console.console_flush();
    }
    assert_eq!(fake.console_text(), "ok 1 - hi\n");
    let mut reader: LineReader<64> = LineReader::new();
    assert_eq!(reader.read_line(&mut fake), None);
    fake.advance_to(S);
    assert_eq!(reader.read_line(&mut fake), Some(&b"say 1"[..]));
    assert_eq!(reader.read_line(&mut fake), None);
    fake.advance_to(2 * S);
    assert_eq!(reader.read_line(&mut fake), Some(&b"say 2"[..]));
    fake.push_console_input(b"x\n");
    assert_eq!(reader.read_line(&mut fake), Some(&b"x"[..]));
    assert_eq!(fake.take_console_output(), b"ok 1 - hi\n");
    assert!(fake.console_output().is_empty());
}

#[test]
fn console_stdout_mode_does_not_capture() {
    let mut fake = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Stdout,
        ..FakeConfig::default()
    });
    fake.console_write(b"");
    assert!(fake.console_output().is_empty());
    let mut tee = FakeHal::with_config(FakeConfig {
        console: ConsoleMode::Tee,
        ..FakeConfig::default()
    });
    tee.console_write(b"");
    tee.console_flush();
    assert_eq!(tee.trace().len(), 1);
}

#[test]
fn sio_reflects_and_drives_pins() {
    let mut fake = FakeHal::new();
    fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
    fake.pin_configure(25, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.mmio_read32(sio::CPUID), Ok(0));
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(1 << 15));
    assert_eq!(fake.mmio_read32(sio::GPIO_HI_IN), Ok(0));

    fake.mmio_write32(sio::GPIO_OUT_XOR, 1 << 25).unwrap();
    assert_eq!(fake.pin_output(25), Some(true));
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(1 << 15 | 1 << 25));
    fake.mmio_write32(sio::GPIO_OUT_CLR, 1 << 25).unwrap();
    fake.mmio_write32(sio::GPIO_OUT_SET, 1 << 25 | 1 << 3)
        .unwrap();
    // Pin 3 is not an output: the latch changes, the pad does not.
    assert_eq!(fake.mmio_read32(sio::GPIO_OUT), Ok(1 << 25 | 1 << 3));
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(1 << 15 | 1 << 25));
    fake.mmio_write32(sio::GPIO_OUT, 0).unwrap();
    assert_eq!(
        fake.pin_history(25),
        [(0, true), (0, false), (0, true), (0, false)]
    );
    assert!(fake.pin_history(3).is_empty());

    assert_eq!(
        fake.mmio_write32(sio::GPIO_IN, 0),
        Err(HalError::AccessDenied)
    );
    assert_eq!(
        fake.mmio_write32(sio::CPUID, 0),
        Err(HalError::AccessDenied)
    );
    assert_eq!(
        fake.mmio_read32(sio::GPIO_OUT_SET),
        Err(HalError::AccessDenied)
    );
    assert_eq!(fake.mmio_read32(sio::BASE + 2), Err(HalError::Misaligned));
    assert_eq!(
        fake.mmio_write32(sio::BASE + 1, 0),
        Err(HalError::Misaligned)
    );
    // Inside the SIO block but not on the Pico's allow-list (spinlocks).
    assert_eq!(
        fake.mmio_read32(sio::BASE + 0x100),
        Err(HalError::AccessDenied)
    );
    // GPIO_HI_OUT drives the QSPI flash pins on a Pico 2.
    assert_eq!(
        fake.mmio_write32(sio::GPIO_HI_OUT, 0),
        Err(HalError::AccessDenied)
    );
    assert_eq!(fake.mmio_read32(0x5000_0000), Err(HalError::BadAddress));
}

#[test]
fn sio_output_enable_switches_pin_direction() {
    let mut fake = FakeHal::new();
    // Unconfigured pins are inputs at reset.
    assert_eq!(fake.mmio_read32(sio::GPIO_OE), Ok(0));
    fake.mmio_write32(sio::GPIO_OUT_SET, 1 << 4).unwrap();
    assert_eq!(
        fake.mmio_read32(sio::GPIO_IN),
        Ok(0),
        "latch, but no driver"
    );
    fake.mmio_write32(sio::GPIO_OE_SET, 1 << 4).unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_OE), Ok(1 << 4));
    assert_eq!(
        fake.mmio_read32(sio::GPIO_IN),
        Ok(1 << 4),
        "the pad shows the latch"
    );
    assert_eq!(fake.pin_history(4), [(0, true)]);
    fake.mmio_write32(sio::GPIO_OE_XOR, 1 << 4 | 1 << 5)
        .unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_OE), Ok(1 << 5));
    fake.mmio_write32(sio::GPIO_OE_CLR, u32::MAX).unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_OE), Ok(0));
    // A HAL-configured output shows in GPIO_OE.
    fake.pin_configure(25, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_OE), Ok(1 << 25));
    assert_eq!(
        fake.mmio_read32(sio::GPIO_OE_SET),
        Err(HalError::AccessDenied)
    );
}

#[test]
fn pads_pulls_drive_an_unconnected_input() {
    use crate::{io_bank0, pads_bank0};
    let mut fake = FakeHal::new();
    assert_eq!(fake.mmio_read32(pads_bank0::gpio(2)), Ok(pads_bank0::RESET));
    assert_eq!(
        fake.mmio_read32(io_bank0::ctrl(2)),
        Ok(io_bank0::FUNCSEL_NULL)
    );
    fake.pin_configure(2, PinMode::Input, Pull::None).unwrap();
    fake.pin_listen(2, hal::Edges::BOTH).unwrap();
    // The HAL selected SIO and enabled the input, no pulls.
    assert_eq!(
        fake.mmio_read32(io_bank0::ctrl(2)),
        Ok(io_bank0::FUNCSEL_SIO)
    );
    let pad = fake.mmio_read32(pads_bank0::gpio(2)).unwrap();
    assert_eq!(
        pad & (pads_bank0::PUE | pads_bank0::PDE | pads_bank0::IE),
        pads_bank0::IE
    );
    // Pull-up through the SET alias: the pin rises, one edge.
    fake.mmio_write32(pads_bank0::gpio(2) + 0x2000, pads_bank0::PUE)
        .unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(1 << 2));
    assert_eq!(
        fake.mmio_read32(io_bank0::status(2)),
        Ok(io_bank0::STATUS_INFROMPAD)
    );
    let e = fake.poll_event().unwrap();
    assert_eq!(e.kind, EventKind::PinRising);
    // Both pulls keep the level; pull-down alone pulls it low.
    fake.mmio_write32(pads_bank0::gpio(2) + 0x2000, pads_bank0::PDE)
        .unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(1 << 2));
    fake.mmio_write32(pads_bank0::gpio(2) + 0x3000, pads_bank0::PUE)
        .unwrap();
    assert_eq!(fake.mmio_read32(sio::GPIO_IN), Ok(0));
    assert_eq!(fake.poll_event().unwrap().kind, EventKind::PinFalling);
    // FUNCSEL reads back; aliases are write-only; GPIO 30 is not listed.
    fake.mmio_write32(io_bank0::ctrl(2) + 0x1000, 5 ^ 4)
        .unwrap();
    assert_eq!(fake.mmio_read32(io_bank0::ctrl(2)).map(|c| c & 0x1F), Ok(4));
    assert_eq!(
        fake.mmio_read32(io_bank0::ctrl(2) + 0x1000),
        Err(HalError::AccessDenied)
    );
    // IRQOVER is never set (as on the Pico): plain, XOR and SET writes
    // that set it are refused and change nothing; CLR may clear it.
    for alias in [0, 0x1000, 0x2000] {
        assert_eq!(
            fake.mmio_write32(io_bank0::ctrl(2) + alias, 4 | io_bank0::CTRL_IRQOVER),
            Err(HalError::AccessDenied)
        );
    }
    assert_eq!(fake.mmio_read32(io_bank0::ctrl(2)), Ok(4));
    fake.mmio_write32(io_bank0::ctrl(2) + 0x3000, io_bank0::CTRL_IRQOVER)
        .unwrap();
    assert_eq!(
        fake.mmio_write32(io_bank0::status(2), 0),
        Err(HalError::AccessDenied)
    );
    assert_eq!(
        fake.mmio_read32(pads_bank0::gpio(30)),
        Err(HalError::AccessDenied)
    );
    assert_eq!(fake.mmio_read32(pads_bank0::BASE), Ok(0));
}

#[test]
fn timer_raw_count_follows_virtual_time() {
    use crate::timer0;
    let mut fake = FakeHal::from_script("at 5_000_000_000us pin 1 high").unwrap();
    assert_eq!(fake.mmio_read32(timer0::TIMERAWL), Ok(0));
    fake.advance_to(5_000_000_000);
    assert_eq!(
        fake.mmio_read32(timer0::TIMERAWL),
        Ok(5_000_000_000u64 as u32)
    );
    assert_eq!(fake.mmio_read32(timer0::TIMERAWH), Ok(1));
    assert_eq!(
        fake.mmio_write32(timer0::TIMERAWL, 0),
        Err(HalError::AccessDenied)
    );
}

#[test]
fn script_maps_registers_with_access() {
    let mut fake = FakeHal::from_script(
        "at 0s map 0x4000_0000 ro = 7
at 0s map 0x4000_0004 wo
at 0s map 0x4000_0008 rw = 0x10",
    )
    .unwrap();
    fake.advance_to(0);
    assert_eq!(fake.mmio_read32(0x4000_0000), Ok(7));
    assert_eq!(
        fake.mmio_write32(0x4000_0000, 1),
        Err(HalError::AccessDenied)
    );
    assert_eq!(fake.mmio_read32(0x4000_0004), Err(HalError::AccessDenied));
    assert_eq!(fake.mmio_write32(0x4000_0004, 3), Ok(()));
    assert_eq!(fake.mmio_read32(0x4000_0008), Ok(0x10));
    assert!(FakeHal::from_script("at 0s map 0x4000_0002 rw").is_err());
    assert!(FakeHal::from_script("at 0s map 0x4000_0000 rx").is_err());
    assert!(FakeHal::from_script("at 0s map 0xD000_0000 rw").is_err());
}

#[test]
fn sio_high_bank_with_48_pins() {
    let mut fake = FakeHal::with_config(FakeConfig {
        pins: 48,
        ..FakeConfig::default()
    });
    fake.pin_configure(40, PinMode::Output, Pull::None).unwrap();
    fake.mmio_write32(sio::GPIO_HI_OUT_SET, 1 << 8).unwrap();
    assert_eq!(fake.pin_output(40), Some(true));
    assert_eq!(fake.mmio_read32(sio::GPIO_HI_IN), Ok(1 << 8));
    assert_eq!(fake.mmio_read32(sio::GPIO_HI_OUT), Ok(1 << 8));
}

#[test]
fn sio_can_be_disabled() {
    let mut fake = FakeHal::with_config(FakeConfig {
        sio: false,
        ..FakeConfig::default()
    });
    assert_eq!(fake.mmio_read32(sio::CPUID), Err(HalError::BadAddress));
    fake.mmio_mut().define(sio::CPUID, Access::ReadOnly, 1);
    assert_eq!(fake.mmio_read32(sio::CPUID), Ok(1));
}

#[test]
fn user_registers_and_scripted_hardware_changes() {
    let mut fake =
        FakeHal::from_script("at 1s mmio 0x4000_0000 = 0xAB\nat 1s mmio 0x5000_0000 = 1").unwrap();
    fake.mmio_mut().define(0x4000_0000, Access::ReadOnly, 0);
    fake.mmio_mut().define(0x4000_0004, Access::ReadWrite, 0);
    assert_eq!(fake.mmio_read32(0x4000_0000), Ok(0));
    assert_eq!(
        fake.mmio_write32(0x4000_0000, 1),
        Err(HalError::AccessDenied)
    );
    fake.mmio_write32(0x4000_0004, 0xDEAD_BEEF).unwrap();
    assert_eq!(fake.mmio().peek(0x4000_0004), Some(0xDEAD_BEEF));
    assert_eq!(fake.mmio_read32(0x5000_0000), Err(HalError::BadAddress));
    fake.advance_to(S);
    assert_eq!(fake.mmio_read32(0x4000_0000), Ok(0xAB));
    assert_eq!(fake.mmio_read32(0x5000_0000), Ok(1));
}

#[test]
fn script_validation_against_the_config() {
    let mut fake = FakeHal::new();
    let err = fake
        .load_script(Script::parse("at 1s pin 1 high\nat 2s pin 99 high").unwrap())
        .unwrap_err();
    assert_eq!(err.line, 2);
    assert!(err.message.contains("pin 99 does not exist"));
    assert_eq!(fake.pending_stimuli(), 0, "nothing loaded on error");
    let err = FakeHal::from_script("at 0s uart5 rx 'a'").err().unwrap();
    assert!(err.message.contains("uart5"));
    let err = FakeHal::from_script("at 0s mmio 0xD0000004 = 1")
        .err()
        .unwrap();
    assert!(err.message.contains("RP2350"));
    assert!(fake
        .inject(Action::PinLevel {
            pin: 300,
            high: true
        })
        .is_err());
    assert!(fake
        .schedule(
            5,
            Action::Custom {
                index: 0x1000,
                data: 0
            }
        )
        .is_err());
    fake.schedule(5, Action::Custom { index: 3, data: 4 })
        .unwrap();
    assert_eq!(fake.next_happening_us(), Some(5));
}

#[test]
fn late_loaded_entries_happen_now() {
    let mut fake = FakeHal::new();
    fake.advance_to(10 * S);
    fake.schedule(S, Action::Custom { index: 2, data: 0 })
        .unwrap();
    let e = fake.poll_event().unwrap();
    assert_eq!((e.source, e.timestamp_us), (SourceId::custom(2), 10 * S));
}

#[test]
fn trace_records_calls_in_both_formats() {
    let mut fake = FakeHal::from_script("at 1ms pin 15 falling").unwrap();
    fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
    fake.pin_listen(15, Edges::FALLING).unwrap();
    fake.wait_for_event(None);
    fake.poll_event();
    let text = fake.trace_text();
    assert_eq!(
        text,
        "0 pin.configure pin=15 mode=in pull=up\n\
         0 pin.listen pin=15 edges=falling\n\
         1000 pin.input pin=15 level=0\n\
         1000 event.queued source=pin15 kind=falling at_us=1000\n\
         1000 wait wake=event\n\
         1000 event.polled source=pin15 kind=falling at_us=1000\n"
    );
    let json = fake.trace_jsonl();
    assert_eq!(json.lines().count(), 6);
    assert!(json.starts_with(r#"{"t_us":0,"op":"pin.configure","pin":15,"mode":"in","pull":"up"}"#));
    fake.clear_trace();
    fake.set_tracing(false);
    fake.pin_configure(1, PinMode::Output, Pull::None).unwrap();
    assert!(fake.trace().is_empty());
}

#[test]
fn identical_runs_produce_identical_traces() {
    fn run() -> String {
        let mut fake = FakeHal::from_script(
            "at 0s uart0 rx 'q'\nat 120ms pin 15 falling\nafter 1ms pin 15 rising\nat 1s custom 1 2",
        )
        .unwrap();
        fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
        fake.pin_listen(15, Edges::BOTH).unwrap();
        fake.uart_listen(0, true).unwrap();
        fake.timer_start(0, 0, 100 * MS).unwrap();
        drain_until(&mut fake, Some(2 * S), |hal, e| {
            if e.source == SourceId::timer(0) {
                hal.console_write(b"tick\n");
            }
        });
        fake.trace_jsonl()
    }
    let a = run();
    assert!(a.lines().count() > 40);
    assert_eq!(a, run());
}

fn drain(fake: &mut FakeHal) -> Vec<(SourceId, EventKind, u64)> {
    std::iter::from_fn(|| fake.poll_event())
        .map(|e| (e.source, e.kind, e.timestamp_us))
        .collect()
}

#[test]
fn restarting_or_cancelling_a_timer_purges_its_queued_firings() {
    let mut fake = FakeHal::new();
    let t0 = SourceId::timer(0);
    // A firing is queued at t=0 ...
    fake.timer_start(0, 0, 0).unwrap();
    fake.timer_start(1, 0, 0).unwrap();
    fake.advance_by(0);
    assert_eq!(fake.queued_events(), 2);
    // ... then the `react` ends and a new one reuses id 0.
    assert_eq!(fake.timer_cancel(0), Ok(false));
    fake.timer_start(0, S, 0).unwrap();
    assert_eq!(
        drain(&mut fake),
        [(SourceId::timer(1), EventKind::TimerFired, 0)],
        "the old firing of timer 0 is gone; other timers are untouched"
    );
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(drain(&mut fake), [(t0, EventKind::TimerFired, S)]);

    // Restart without cancelling purges too.
    fake.timer_start(2, 0, 10).unwrap();
    fake.advance_by(25);
    assert_eq!(fake.queued_events(), 3);
    fake.timer_start(2, 100, 0).unwrap();
    assert_eq!(fake.queued_events(), 0);
    assert!(fake
        .trace_text()
        .contains("event.purged source=timer2 count=3"));
}

#[test]
fn listen_and_configure_purge_stale_pin_edges() {
    let mut fake = FakeHal::from_script(
        "at 1s pin 15 falling\n\
         at 1.1s pin 15 rising\n\
         at 1.2s pin 16 falling",
    )
    .unwrap();
    for pin in [15, 16] {
        fake.pin_configure(pin, PinMode::Input, Pull::Up).unwrap();
        fake.pin_listen(pin, Edges::BOTH).unwrap();
    }
    fake.advance_to(2 * S);
    assert_eq!(fake.queued_events(), 3);
    // Narrowing to RISING drops only the queued falling edge of pin 15.
    fake.pin_listen(15, Edges::RISING).unwrap();
    assert_eq!(fake.queued_events(), 2);
    // Re-listening to the same edges keeps them.
    fake.pin_listen(15, Edges::RISING).unwrap();
    assert_eq!(fake.queued_events(), 2);
    fake.pin_listen(15, Edges::NONE).unwrap();
    assert_eq!(
        drain(&mut fake),
        [(SourceId::pin(16), EventKind::PinFalling, 1_200 * MS)]
    );

    // Reconfiguring purges everything of that pin.
    fake.pin_listen(16, Edges::BOTH).unwrap();
    fake.inject(Action::PinLevel {
        pin: 16,
        high: true,
    })
    .unwrap();
    assert_eq!(fake.queued_events(), 1);
    fake.pin_configure(16, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.queued_events(), 0);
}

#[test]
fn disabling_uart_listen_purges_its_rx_events() {
    let mut fake = FakeHal::from_script("at 1s uart0 rx 'ab'\nat 1s uart1 rx 'c'").unwrap();
    fake.uart_listen(0, true).unwrap();
    fake.uart_listen(1, true).unwrap();
    fake.advance_to(S);
    assert_eq!(fake.queued_events(), 3);
    // Enabling again (already on) keeps queued bytes.
    fake.uart_listen(0, true).unwrap();
    assert_eq!(fake.queued_events(), 3);
    fake.uart_listen(0, false).unwrap();
    assert_eq!(
        drain(&mut fake),
        [(SourceId::uart(1), EventKind::UartRx(b'c'), S)]
    );
    // Purged bytes are not readable afterwards; new bytes buffer again.
    let mut buf = [0u8; 4];
    assert_eq!(fake.uart_read(0, &mut buf), Ok(0));
    fake.inject(Action::UartRx {
        uart: 0,
        bytes: b"z".to_vec(),
    })
    .unwrap();
    assert_eq!(fake.uart_read(0, &mut buf), Ok(1));
    assert_eq!(buf[0], b'z');
}

#[test]
fn console_input_wakes_wait_for_event_while_listening() {
    let script = "at 1s console \"x\\n\"\nat 3s console \"y\\n\"";
    let mut fake = FakeHal::from_script(script).unwrap();
    fake.timer_start(0, 5 * S, 0).unwrap();
    assert_eq!(fake.console_listen(true), Ok(()));
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(fake.now_us(), S, "woken by the console, not the 5s timer");
    assert_eq!(
        drain(&mut fake),
        [(SourceId::console(), EventKind::ConsoleRx, S)]
    );
    let mut reader: LineReader<16> = LineReader::new();
    assert_eq!(reader.read_line(&mut fake), Some(&b"x"[..]));

    // Not listening: input at 3s lands silently and the timer wakes at 5s.
    fake.console_listen(false).unwrap();
    assert_eq!(fake.wait_for_event(None), Wake::Event);
    assert_eq!(fake.now_us(), 5 * S);
    assert_eq!(drain(&mut fake)[0].0, SourceId::timer(0));
    assert_eq!(reader.read_line(&mut fake), Some(&b"y"[..]));

    // Disabling purges queued console events but keeps the input.
    fake.console_listen(true).unwrap();
    fake.push_console_input(b"z\n");
    assert_eq!(fake.queued_events(), 1);
    fake.console_listen(false).unwrap();
    assert_eq!(fake.queued_events(), 0);
    assert_eq!(reader.read_line(&mut fake), Some(&b"z"[..]));
    let text = fake.trace_text();
    assert!(text.contains("console.listen enable=1"));
    assert!(text.contains("event.queued source=console kind=input"));
}

#[test]
fn periodic_timer_stops_at_the_end_of_time() {
    let mut fake = FakeHal::new();
    fake.timer_start(0, u64::MAX - 5, 3).unwrap();
    fake.timer_start(1, u64::MAX, 1).unwrap();
    fake.advance_to(u64::MAX); // must terminate
    assert_eq!(
        drain(&mut fake)
            .iter()
            .map(|e| (e.0.index(), e.2))
            .collect::<Vec<_>>(),
        [(0, u64::MAX - 5), (0, u64::MAX - 2), (1, u64::MAX)]
    );
    assert_eq!(fake.timer_deadline(0), None);
    assert_eq!(fake.timer_deadline(1), None);
    assert_eq!(fake.wait_for_event(Some(u64::MAX)), Wake::Deadline);
    assert_eq!(fake.wait_for_event(None), Wake::Exhausted);
    assert_eq!(fake.timer_start(0, 1, 0), Err(HalError::InvalidConfig));
}

#[test]
fn config_accepts_up_to_4096_sources() {
    let fake = FakeHal::with_config(FakeConfig {
        timers: SourceId::MAX_INDEX + 1,
        ..FakeConfig::default()
    });
    assert_eq!(fake.timer_slots(), 4096);
    assert_eq!(fake.events_dropped_untracked(), 0);
}

#[test]
#[should_panic(expected = "FakeConfig::timers = 4097 exceeds 4096")]
fn config_rejects_aliasing_timer_ids() {
    let _ = FakeHal::with_config(FakeConfig {
        timers: 4097,
        ..FakeConfig::default()
    });
}

#[test]
fn mmio_can_be_switched_off_for_compile_time_code() {
    let mut fake = FakeHal::new();
    fake.set_mmio_enabled(false);
    assert_eq!(fake.mmio_read32(sio::CPUID), Err(HalError::Unsupported));
    assert_eq!(
        fake.mmio_write32(sio::GPIO_OUT, 1),
        Err(HalError::Unsupported)
    );
    assert!(fake.trace().is_empty(), "refused accesses leave no trace");
    fake.set_mmio_enabled(true);
    assert_eq!(fake.mmio_read32(sio::CPUID), Ok(0));
}

#[test]
fn named_pins_are_a_pico_2s() {
    assert_eq!(crate::pin_named("LED"), Some(25));
    assert_eq!(crate::pin_named("TEST0"), Some(2));
    assert_eq!(crate::pin_named("TEST1"), Some(3));
    assert_eq!(crate::pin_named("GP0"), Some(0));
    assert_eq!(crate::pin_named("GP28"), Some(28));
    for bad in [
        "GP29", "GP", "GP01", "gp1", "LED2", "25", "GP100", "GP+5", "GP-1", "GP 5", "GP+", "TEST2",
        "test0",
    ] {
        assert_eq!(crate::pin_named(bad), None, "{bad}");
    }
}

#[test]
fn pin_activity_counts_writes_with_or_without_the_log() {
    for log in [true, false] {
        let mut fake = FakeHal::with_config(FakeConfig {
            pin_log: log,
            ..FakeConfig::default()
        });
        fake.pin_configure(25, PinMode::Output, Pull::None).unwrap();
        fake.pin_configure(3, PinMode::Output, Pull::None).unwrap();
        for _ in 0..1000 {
            fake.pin_set(25, true).unwrap();
            fake.pin_set(25, false).unwrap();
        }
        fake.pin_toggle(3).unwrap();
        // A write of the level the pin has counts as a write.
        fake.pin_set(3, true).unwrap();
        // MMIO writes reach the same counters (`examples/mmio-blink.raku`).
        fake.mmio_write32(sio::GPIO_OUT_XOR, 1 << 25).unwrap();
        let a = fake.take_pin_activity();
        assert_eq!(a.len(), 30);
        assert_eq!(
            a[25],
            PinActivity {
                writes: 2001,
                high_writes: 1001
            }
        );
        assert_eq!(
            a[3],
            PinActivity {
                writes: 2,
                high_writes: 2
            }
        );
        assert_eq!(a[4], PinActivity::default());
        // Taking them starts the counts again.
        assert!(fake.take_pin_activity().iter().all(|p| *p == PinActivity::default()));
        fake.pin_set(25, false).unwrap();
        assert_eq!(fake.take_pin_activity()[25].writes, 1);
        // The log: kept only when on (the host's `--trace-pins`).
        assert_eq!(fake.pin_writes().len(), if log { 2004 } else { 0 });
        assert_eq!(fake.pin_output(25), Some(false));
    }
    assert!(FakeConfig::default().pin_log, "the host keeps its log by default");
}

#[test]
fn pin_pull_of_reads_the_pad() {
    let mut fake = FakeHal::new();
    assert_eq!(fake.pin_pull_of(15), Pull::Down, "an RP2350 pad pulls down from reset");
    fake.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
    assert_eq!(fake.pin_pull_of(15), Pull::Up);
    fake.pin_pull(15, Pull::Down).unwrap();
    assert_eq!(fake.pin_pull_of(15), Pull::Down);
    fake.pin_configure(15, PinMode::Output, Pull::None).unwrap();
    assert_eq!(fake.pin_pull_of(15), Pull::None);
    assert_eq!(fake.pin_pull_of(99), Pull::None, "no such pin");
}
