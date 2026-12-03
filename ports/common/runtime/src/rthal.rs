//! [`RtHal`]: the HAL the VM runs against. Everything goes to the port's
//! HAL except the console, which the runtime owns: program output becomes
//! plain text or framed `POLL` records ([`crate::console`]).

use hal::{
    Clock, Console as HalConsole, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull,
    SourceId, TimerId, Timers, Uart, UartId, Wake,
};
use port_common::proto::{cmd, status, stream};

use crate::console::{Console, Input, Mode};
use crate::platform::Platform;

/// How long one wait for `POLL` sleeps at most (HAL time).
const PUMP_WAIT_US: u64 = 5_000;

/// The VM-facing HAL during a slice: the port's HAL plus the runtime's
/// console. A port names this type in its RAM-placed
/// [`Platform::run_slice`].
pub struct RtHal<'a, P: Platform> {
    pub(crate) plat: &'a mut P,
    pub(crate) hal: &'a mut P::Hal,
    pub(crate) transport: &'a mut P::Transport,
    pub(crate) con: &'a mut Console,
}

impl<P: Platform> RtHal<'_, P> {
    /// Framed output is full: serve `POLL` (and `INTERRUPT`, `HELLO`,
    /// `BYE`; anything else is `BUSY`) until there is room, the job is
    /// interrupted, or the host stops polling (then the oldest output is
    /// dropped and counted).
    fn wait_for_poll(&mut self) {
        loop {
            self.con.flush(self.transport);
            let now = self.plat.now_us();
            while let Some(input) = self.con.poll_input(self.transport, now) {
                match input {
                    Input::Request { kind, seq, .. } => match kind {
                        cmd::POLL => self.con.reply_poll(seq, now),
                        cmd::INTERRUPT => {
                            self.con.interrupt = true;
                            self.con.ok(seq, &[]);
                        }
                        cmd::HELLO => {
                            let h = core::mem::take(&mut self.con.hello);
                            self.con.ok(seq, &h);
                            self.con.hello = h;
                        }
                        cmd::BYE => {
                            self.con.ok(seq, &[]);
                            self.con.flush(self.transport);
                            self.con.leave_framed();
                        }
                        _ => self.con.reply(seq, status::BUSY, &[]),
                    },
                    Input::CtrlC => self.con.interrupt = true,
                    Input::Line(_) | Input::Connected | Input::Disconnected => {}
                }
            }
            self.con.flush(self.transport);
            if self.con.mode() != Mode::Framed || !self.con.out_full() || self.con.interrupt {
                return;
            }
            if self.con.host_stalled(now) {
                self.con.drop_oldest_output();
                return;
            }
            let deadline = self.hal.now_us().saturating_add(PUMP_WAIT_US);
            let _ = self
                .plat
                .wait(self.hal, self.transport, Some(deadline), true);
        }
    }
}

impl<P: Platform> Clock for RtHal<'_, P> {
    fn now_us(&self) -> u64 {
        self.hal.now_us()
    }
}

impl<P: Platform> Pins for RtHal<'_, P> {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        self.hal.pin_configure(pin, mode, pull)
    }
    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        self.hal.pin_set(pin, high)
    }
    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        self.hal.pin_read(pin)
    }
    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        self.hal.pin_toggle(pin)
    }
    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        self.hal.pin_listen(pin, edges)
    }
    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        self.hal.pin_pull(pin, pull)
    }
}

impl<P: Platform> Timers for RtHal<'_, P> {
    fn timer_slots(&self) -> u16 {
        self.hal.timer_slots()
    }
    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        self.hal.timer_start(id, delay_us, period_us)
    }
    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        self.hal.timer_cancel(id)
    }
}

impl<P: Platform> Uart for RtHal<'_, P> {
    fn uart_configure(&mut self, uart: UartId, baud: u32) -> Result<(), HalError> {
        self.hal.uart_configure(uart, baud)
    }
    fn uart_write(&mut self, uart: UartId, bytes: &[u8]) -> Result<usize, HalError> {
        self.hal.uart_write(uart, bytes)
    }
    fn uart_read(&mut self, uart: UartId, buf: &mut [u8]) -> Result<usize, HalError> {
        self.hal.uart_read(uart, buf)
    }
    fn uart_listen(&mut self, uart: UartId, enable: bool) -> Result<(), HalError> {
        self.hal.uart_listen(uart, enable)
    }
}

impl<P: Platform> Mmio for RtHal<'_, P> {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        self.hal.mmio_read32(addr)
    }
    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        self.hal.mmio_write32(addr, value)
    }
}

impl<P: Platform> HalConsole for RtHal<'_, P> {
    /// Program output. Never blocks for long: in framed mode it waits for
    /// the host's `POLL` only while the queue is full and the host keeps
    /// polling; in plain mode output nobody reads is dropped.
    fn console_write(&mut self, bytes: &[u8]) {
        if self.con.interrupt {
            return;
        }
        if !self.con.write_out(stream::STDOUT, bytes) {
            self.wait_for_poll();
        }
        self.con.flush(self.transport);
        self.con.discard_tx_if_disconnected();
    }

    fn console_flush(&mut self) {
        self.con.flush(self.transport);
    }
}

impl<P: Platform> Events for RtHal<'_, P> {
    fn poll_event(&mut self) -> Option<Event> {
        self.hal.poll_event()
    }
    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        self.plat.wait(self.hal, self.transport, deadline_us, false)
    }
    fn events_dropped(&self, source: SourceId) -> u32 {
        self.hal.events_dropped(source)
    }
    fn events_dropped_untracked(&self) -> u32 {
        self.hal.events_dropped_untracked()
    }
}
