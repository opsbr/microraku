//! What a board port provides: a [`Platform`] with its HAL, [`Transport`]
//! and [`Flash`](port_common::flash::Flash).

use hal::Wake;
use port_common::flash::Flash;
use vm_core::{PauseClock, Status, Vm};

use crate::rthal::RtHal;

/// The byte stream to the host: USB CDC on the Pico 2, a UART under QEMU,
/// a loopback or socket in the host simulator. Both directions are
/// non-blocking; the port buffers (an ISR or an Embassy task fills a ring
/// that [`read`](Self::read) drains, [`write`](Self::write) fills one that
/// a task sends).
pub trait Transport {
    /// Copies received bytes into `buf`; returns how many (0: none yet).
    fn read(&mut self, buf: &mut [u8]) -> usize;
    /// Queues bytes for sending; returns how many were accepted (fewer
    /// than `buf.len()` when the queue is full). While no host is
    /// connected a port may accept and discard everything.
    fn write(&mut self, buf: &[u8]) -> usize;
    /// True while a host has the port open (USB CDC: DTR asserted). The
    /// runtime prints its banner when this becomes true and leaves framed
    /// mode when it becomes false. Ports that cannot tell return `true`.
    fn connected(&self) -> bool {
        true
    }
    /// True when [`connected`](Self::connected) really falls when the
    /// host goes away (USB CDC: the host's tty closes and drops DTR). The
    /// runtime then trusts it and does not leave framed mode after
    /// [`proto::FRAMED_IDLE_US`](port_common::proto::FRAMED_IDLE_US) of
    /// host silence while a job runs or its output waits: a host that is
    /// merely slow keeps its output. Ports that cannot tell (a UART)
    /// return `false`.
    fn senses_disconnect(&self) -> bool {
        false
    }
    /// True when everything [`write`](Self::write) accepted has reached
    /// the host (or no host listens), so a reset now loses none of it.
    /// The runtime asks only right before it resets the board, and a port
    /// may start making sure when asked (USB: a buffer the host has not
    /// taken yet is lost at a reset; the rp2 port sends a zero-length
    /// packet behind it, whose send completes once the host took it).
    /// Ports whose writes are on the wire at once return `true`.
    fn flushed(&mut self) -> bool {
        true
    }
    /// Output bytes the port has discarded because no host read them, if
    /// it keeps such a count: `INFO`'s `console-dropped`. A transport
    /// that cannot sense the host and must not block on it (the ESP32s'
    /// USB-Serial-JTAG) discards output under [`crate::txdrain`]'s drop
    /// policy; ports that drop nothing, or drop silently while no host is
    /// connected (the Picos, by DTR), return `None`.
    fn output_dropped(&self) -> Option<u32> {
        None
    }
}

/// Fixed facts about the board, for the banner and `HELLO`.
#[derive(Clone, Copy)]
pub struct BoardInfo {
    /// Short board name (`pico2`, `qemu-an505`, `sim`).
    pub name: &'static str,
    /// Firmware version (`env!("CARGO_PKG_VERSION")` of the port).
    pub firmware: &'static str,
    /// The board as programs see it (ADR 0014 D6): `Board::name()`,
    /// `Board::chip()` (also in `HELLO` and `INFO`), the named pins of
    /// `Pin.new('LED')`, and the chip `?mmio` images must match.
    pub identity: &'static vm_core::BoardIdentity,
    /// What the REPL's `:bootsel` prints before it calls
    /// [`Platform::reboot_to_bootloader`] (ADR 0018 D3, D5): on the Picos
    /// "rebooting into the USB bootloader: ...", on a board whose
    /// bootloader the firmware cannot enter the way there (an ESP board:
    /// espflash's reset), elsewhere [`BoardInfo::NO_BOOTLOADER`]. The
    /// board definition supplies it (`port_common::board::RunTime`).
    pub bootsel: &'static str,
}

impl BoardInfo {
    /// The `:bootsel` sentence of a board without a bootloader to reboot
    /// into (QEMU, the host simulator, the browser playground).
    pub const NO_BOOTLOADER: &'static str = "this board has no USB bootloader";
}

/// Rust-heap usage, if the port's allocator reports it.
#[derive(Clone, Copy, Default)]
pub struct RustHeap {
    /// Bytes allocated now.
    pub used: usize,
    /// Most bytes allocated at once.
    pub peak: usize,
    /// Heap size.
    pub size: usize,
}

/// A board port.
///
/// The port owns the hardware and gives the runtime its parts
/// ([`crate::Parts`]); the runtime owns the VM. Keep implementations thin:
/// everything here is about *how* to do something on this chip, never
/// *what* the board does (that is the runtime's, tested on the host).
pub trait Platform: Sized {
    /// The VM-facing HAL (pins, timers, events, ...). Its `Console` part
    /// is not used: the runtime routes program output itself.
    type Hal: hal::Hal;
    /// The host link.
    type Transport: Transport;
    /// The flash holding the program partition and the prelude.
    type Flash: Flash;

    /// Runs up to `budget` interpreter steps: the port's RAM-placed
    /// function that instantiates `vm_core::run_loop` for this HAL type
    /// (`docs/design.md`, "Interpreter placement"). How a function gets
    /// into RAM is the port's: on the ARM ports a `.data.ram_func.*`
    /// section that cortex-m-rt copies with `.data`,
    ///
    /// ```ignore
    /// #[inline(never)]
    /// #[link_section = ".data.ram_func.vm_run_slice"]
    /// fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Board>, budget: u32) -> Status {
    ///     vm_core::run_loop(vm, hal, budget)
    /// }
    /// ```
    ///
    /// and on the ESP32s esp-hal's `#[ram]`, which places it in `.rwtext`
    /// (ADR 0018 D3): on the C3 and S3 the data-bus address of internal
    /// SRAM is not executable, so RAM code must go through `.rwtext`, never
    /// a `.data` section. Either way the RAM-placement check (`tools/run-qemu`,
    /// ADR 0006) lists the calls it still makes into flash.
    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status;

    /// Sleeps until a HAL event is queued, the HAL clock reaches
    /// `deadline` (microseconds, [`hal::Clock::now_us`]), or, with
    /// `wake_on_rx`, the transport has input. May return early (spurious
    /// wake-ups are fine). Must be race-free as ADR 0005 describes (check
    /// and WFI in one critical section). [`Wake::Exhausted`] (no deadline
    /// and nothing can ever happen) is for virtual-time HALs only.
    fn wait(
        &mut self,
        hal: &mut Self::Hal,
        transport: &mut Self::Transport,
        deadline: Option<u64>,
        wake_on_rx: bool,
    ) -> Wake;

    /// Sleeps while the board has nothing to run, until the transport has
    /// input (or anything else wakes the CPU). The default waits for an
    /// event without a deadline.
    fn idle(&mut self, hal: &mut Self::Hal, transport: &mut Self::Transport) {
        let _ = self.wait(hal, transport, None, true);
    }

    /// A monotonic clock in microseconds for the link's own timeouts
    /// (plain-mode frame capture, host silence). On boards the HAL clock.
    fn now_us(&self) -> u64;

    /// Reboots the board. Never returns on hardware; the host simulator
    /// returns and the runtime's `step` reports [`crate::Step::Reset`].
    fn reset(&mut self);

    /// Reboots into the chip's USB bootloader (the RP2350's BOOTSEL mode),
    /// so new firmware can be flashed without holding a button: the console
    /// command `bootsel`. Returns only on a board without one (the default).
    fn reboot_to_bootloader(&mut self) {}

    /// Name and version for the banner and `HELLO`.
    fn info(&self) -> BoardInfo;

    /// Rust-heap usage for `INFO`, if known. The default reads the
    /// [`GuardedHeap`](crate::GuardedHeap) statistics when a port installed
    /// it as its global allocator.
    fn rust_heap(&self) -> Option<RustHeap> {
        crate::heap::installed().then(crate::heap::usage)
    }

    /// Bytes of stack left below the current stack pointer (to the stack
    /// limit), if the port knows: the standalone REPL then stops a compile
    /// that is about to run out of stack with an error (ADR 0012).
    fn stack_free(&self) -> Option<usize> {
        None
    }

    /// The stack's size, if known (`INFO`'s `repl-stack-peak`).
    fn stack_size(&self) -> Option<usize> {
        None
    }

    /// The deepest the handler stack has reached, if the port has one of
    /// its own and measures it (`INFO` `handler-stack-peak`: the RP2040's
    /// split stacks, ADR 0014 D1).
    fn handler_stack_peak(&self) -> Option<usize> {
        None
    }


    /// Microseconds the CPU has spent asleep (WFI) since boot, if the port
    /// counts them: `INFO`'s `idle-ms`, so a host can tell an idle board
    /// from one that spins (`tools/run-hw`, t/hw/idle.raku).
    fn idle_us(&self) -> Option<u64> {
        None
    }

    /// The clock the VM times collection pauses with.
    fn pause_clock(&self) -> Option<PauseClock> {
        None
    }

    /// A program is about to start in a fresh VM (`EXEC`, the installed
    /// program; not REPL lines). A port may re-base its clock here so
    /// `now` counts from the program's start, as on the host (the QEMU
    /// port does, ADR 0006); the simulator gives each program a fresh
    /// `hal-fake` HAL, like a fresh `microraku` process, and the Pico 2
    /// forgets its pin configurations.
    fn program_start(&mut self, hal: &mut Self::Hal) {
        let _ = hal;
    }

    /// Stops HAL activity a finished job left behind (the runtime has
    /// already cancelled every timer slot): typically pin interrupts. The
    /// standalone REPL may go on in the job's VM (after a REPL line that
    /// died or was interrupted, after the installed program), so what its
    /// objects refer to must keep working: pins stay configured.
    fn quiesce(&mut self, hal: &mut Self::Hal) {
        let _ = hal;
    }
}
