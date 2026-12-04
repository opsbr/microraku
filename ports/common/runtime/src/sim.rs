//! The host-side board simulator (feature `sim`): the real runtime with
//! `hal-fake` as its HAL (virtual clock: `sleep` costs no time), the flash
//! simulator, and a transport that is an in-process loopback, a TCP
//! listener or a Unix-socket listener. It runs in its own thread, so the
//! real host client (`crates/tether`, `microraku --board`) can drive it
//! exactly as it drives a board: the end-to-end tests do.

extern crate std;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hal::{Events, Wake};
use hal_fake::FakeHal;
use port_common::flash::SimFlash;
use port_common::layout::{FlashPlan, SIM};
use vm_core::{PauseClock, Status, Vm};

use crate::platform::{BoardInfo, Platform, Transport};
use crate::rthal::RtHal;
use crate::runtime::{Config, Parts, Runtime, Step};

/// GC heap of a simulated board: the Pico 2's (320 KiB since M4, ADR 0012).
pub const SIM_HEAP: usize = 320 * 1024;

#[derive(Default)]
struct Queue {
    buf: Mutex<VecDeque<u8>>,
    cv: Condvar,
}

impl Queue {
    fn push(&self, b: &[u8]) {
        let mut q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        q.extend(b.iter().copied());
        self.cv.notify_all();
    }

    fn pop(&self, out: &mut [u8]) -> usize {
        let mut q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let n = out.len().min(q.len());
        for (o, b) in out.iter_mut().zip(q.drain(..n)) {
            *o = b;
        }
        n
    }

    /// Waits until bytes are queued (true) or the timeout passes.
    fn wait(&self, timeout: Duration) -> bool {
        let q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        if !q.is_empty() {
            return true;
        }
        let (q, _) = self
            .cv
            .wait_timeout(q, timeout)
            .unwrap_or_else(|e| e.into_inner());
        !q.is_empty()
    }

    fn is_empty(&self) -> bool {
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Drops what is queued; returns how many bytes.
    fn clear(&self) -> usize {
        let mut q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let n = q.len();
        q.clear();
        n
    }
}

struct Loop {
    to_board: Queue,
    to_host: Queue,
    connected: AtomicBool,
    /// [`HostEnd::set_usb_like`].
    usb_like: AtomicBool,
    /// Bytes for the host that resets dropped (in USB-like mode).
    lost: AtomicU32,
}

/// The board's end of an in-process loopback.
pub struct BoardEnd(Arc<Loop>);
/// The host's end of an in-process loopback.
#[derive(Clone)]
pub struct HostEnd(Arc<Loop>);

/// A connected loopback pair.
pub fn loopback() -> (BoardEnd, HostEnd) {
    let l = Arc::new(Loop {
        to_board: Queue::default(),
        to_host: Queue::default(),
        connected: AtomicBool::new(true),
        usb_like: AtomicBool::new(false),
        lost: AtomicU32::new(0),
    });
    (BoardEnd(l.clone()), HostEnd(l))
}

impl HostEnd {
    /// Reads what the board sent, waiting up to `timeout` for the first
    /// byte.
    pub fn read_timeout(&self, buf: &mut [u8], timeout: Duration) -> usize {
        let n = self.0.to_host.pop(buf);
        if n > 0 {
            return n;
        }
        if self.0.to_host.wait(timeout) {
            self.0.to_host.pop(buf)
        } else {
            0
        }
    }

    /// Sends bytes to the board.
    pub fn write(&self, buf: &[u8]) {
        self.0.to_board.push(buf);
    }

    /// Opens or closes the port (USB CDC's DTR).
    pub fn set_connected(&self, on: bool) {
        self.0.connected.store(on, Ordering::SeqCst);
        self.0.to_board.push(&[]);
    }

    /// USB-like output (off by default): what the board wrote counts as
    /// sent ([`Transport::flushed`]) only once the host has read it, and a
    /// reset drops what the host had not read yet, as a USB IN endpoint
    /// that the host had not polled loses its packet at a reset.
    pub fn set_usb_like(&self, on: bool) {
        self.0.usb_like.store(on, Ordering::SeqCst);
    }

    /// Bytes for the host that resets dropped in USB-like mode.
    pub fn lost_at_reset(&self) -> u32 {
        self.0.lost.load(Ordering::SeqCst)
    }
}

enum Stream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.read(buf),
            Stream::Unix(s) => s.read(buf),
        }
    }

    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.write(buf),
            Stream::Unix(s) => s.write(buf),
        }
    }
}

enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener),
}

impl Listener {
    fn accept(&self) -> Option<Stream> {
        match self {
            Listener::Tcp(l) => l.accept().ok().map(|(s, _)| {
                let _ = s.set_nodelay(true);
                let _ = s.set_nonblocking(true);
                Stream::Tcp(s)
            }),
            Listener::Unix(l) => l.accept().ok().map(|(s, _)| {
                let _ = s.set_nonblocking(true);
                Stream::Unix(s)
            }),
        }
    }
}

/// A socket the host connects to (one client at a time), like QEMU's
/// `-serial tcp::PORT,server`.
pub struct SocketServer {
    listener: Listener,
    stream: Option<Stream>,
    pending: Vec<u8>,
}

impl SocketServer {
    /// Listens on a TCP address (`127.0.0.1:0` picks a port; see
    /// [`SocketServer::local_port`]).
    pub fn tcp(addr: &str) -> std::io::Result<SocketServer> {
        let l = TcpListener::bind(addr)?;
        l.set_nonblocking(true)?;
        Ok(SocketServer {
            listener: Listener::Tcp(l),
            stream: None,
            pending: Vec::new(),
        })
    }

    /// Listens on a Unix socket path.
    pub fn unix(path: &std::path::Path) -> std::io::Result<SocketServer> {
        let l = UnixListener::bind(path)?;
        l.set_nonblocking(true)?;
        Ok(SocketServer {
            listener: Listener::Unix(l),
            stream: None,
            pending: Vec::new(),
        })
    }

    /// The TCP port listened on.
    pub fn local_port(&self) -> Option<u16> {
        match &self.listener {
            Listener::Tcp(l) => l.local_addr().ok().map(|a| a.port()),
            Listener::Unix(_) => None,
        }
    }

    fn poll(&mut self) {
        if self.stream.is_none() {
            self.stream = self.listener.accept();
            self.pending.clear();
        }
        if let Some(s) = self.stream.as_mut() {
            let mut buf = [0u8; 512];
            match s.read(&mut buf) {
                Ok(0) => self.stream = None,
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.stream = None,
            }
        }
    }
}

/// The simulated board's transport.
pub enum SimTransport {
    /// An in-process loopback ([`loopback`]).
    Loop(BoardEnd),
    /// A TCP or Unix socket.
    Socket(SocketServer),
}

impl SimTransport {
    fn rx_ready(&mut self) -> bool {
        match self {
            SimTransport::Loop(b) => {
                !b.0.to_board
                    .buf
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty()
            }
            SimTransport::Socket(s) => {
                s.poll();
                !s.pending.is_empty()
            }
        }
    }

    fn wait_rx(&mut self, timeout: Duration) -> bool {
        match self {
            SimTransport::Loop(b) => b.0.to_board.wait(timeout),
            SimTransport::Socket(_) => {
                let end = Instant::now() + timeout;
                loop {
                    if self.rx_ready() {
                        return true;
                    }
                    if Instant::now() >= end {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

impl Transport for SimTransport {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        match self {
            SimTransport::Loop(b) => b.0.to_board.pop(buf),
            SimTransport::Socket(s) => {
                s.poll();
                let n = buf.len().min(s.pending.len());
                buf[..n].copy_from_slice(&s.pending[..n]);
                s.pending.drain(..n);
                n
            }
        }
    }

    fn write(&mut self, buf: &[u8]) -> usize {
        match self {
            SimTransport::Loop(b) => {
                b.0.to_host.push(buf);
                buf.len()
            }
            SimTransport::Socket(s) => match s.stream.as_mut() {
                None => buf.len(),
                Some(st) => match st.write(buf) {
                    Ok(n) => n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => 0,
                    Err(_) => {
                        s.stream = None;
                        buf.len()
                    }
                },
            },
        }
    }

    fn connected(&self) -> bool {
        match self {
            SimTransport::Loop(b) => b.0.connected.load(Ordering::SeqCst),
            SimTransport::Socket(s) => s.stream.is_some(),
        }
    }

    fn flushed(&mut self) -> bool {
        match self {
            SimTransport::Loop(b) if b.0.usb_like.load(Ordering::SeqCst) => {
                let done = b.0.to_host.is_empty();
                if !done {
                    // The runtime polls this in a loop: let the host run.
                    std::thread::yield_now();
                }
                done
            }
            _ => true,
        }
    }
}

impl SimTransport {
    /// The board resets: in USB-like mode, what the host has not read is
    /// lost ([`HostEnd::set_usb_like`]).
    fn on_reset(&mut self) {
        if let SimTransport::Loop(b) = self {
            if b.0.usb_like.load(Ordering::SeqCst) {
                let n = b.0.to_host.clear();
                b.0.lost.fetch_add(n as u32, Ordering::SeqCst);
            }
        }
    }
}

/// The simulated board's platform.
pub struct SimPlatform {
    start: Instant,
    resets: Arc<AtomicU32>,
    /// The board thread's stack: its top (an address near the thread's
    /// first frame) and its usable size.
    stack_top: usize,
}

/// The simulated board's thread stack. `stack_free` reports it minus
/// [`SIM_STACK_SLACK`], so the REPL's stack guard (ADR 0012) is exercised
/// on the host too: debug builds have far larger frames than the boards.
pub const SIM_STACK: usize = 8 * 1024 * 1024;
/// Stack below the reported limit kept for frames between two of the
/// compiler's polls in an unoptimised build.
pub const SIM_STACK_SLACK: usize = 256 * 1024;

impl Platform for SimPlatform {
    type Hal = FakeHal;
    type Transport = SimTransport;
    type Flash = SimFlash;

    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status {
        vm_core::run_loop(vm, hal, budget)
    }

    fn wait(
        &mut self,
        hal: &mut FakeHal,
        transport: &mut SimTransport,
        deadline: Option<u64>,
        wake_on_rx: bool,
    ) -> Wake {
        if wake_on_rx && transport.rx_ready() {
            return Wake::Event;
        }
        match hal.wait_for_event(deadline) {
            // Virtual time cannot help any more; real input still can.
            Wake::Exhausted if wake_on_rx => {
                if transport.wait_rx(Duration::from_millis(20)) {
                    Wake::Event
                } else {
                    Wake::Exhausted
                }
            }
            w => w,
        }
    }

    fn idle(&mut self, _hal: &mut FakeHal, transport: &mut SimTransport) {
        transport.wait_rx(Duration::from_millis(20));
    }

    fn program_start(&mut self, hal: &mut FakeHal) {
        *hal = FakeHal::new();
    }

    fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    /// Microseconds of a process-wide monotonic clock, as the boards time
    /// collections on their 1 MHz timer (`GC::trace` needs a clock).
    fn pause_clock(&self) -> Option<PauseClock> {
        fn now() -> u64 {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
        }
        Some(PauseClock::micros(now))
    }

    fn stack_free(&self) -> Option<usize> {
        let bottom = self.stack_top.saturating_sub(SIM_STACK - SIM_STACK_SLACK);
        Some(crate::heap::stack_here().saturating_sub(bottom))
    }

    fn stack_size(&self) -> Option<usize> {
        Some(SIM_STACK - SIM_STACK_SLACK)
    }


    fn reset(&mut self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }

    fn info(&self) -> BoardInfo {
        BoardInfo {
            name: "sim",
            firmware: env!("CARGO_PKG_VERSION"),
            identity: &SIM_BOARD,
            bootsel: BoardInfo::NO_BOOTLOADER,
        }
    }
}

/// The simulated board as programs see it (ADR 0014 D6): `hal-fake`'s.
static SIM_BOARD: vm_core::BoardIdentity = vm_core::BoardIdentity {
    name: hal_fake::BOARD_NAME,
    chip: hal_fake::BOARD_CHIP,
    pin: hal_fake::pin_named,
};

/// A fresh simulated flash for [`SIM`], with `prelude` (a blob from
/// `port_common::prelude::build`) written into its prelude region.
pub fn flash_with_prelude(prelude: Option<&[u8]>) -> SimFlash {
    let mut f = SimFlash::new(SIM.flash_size, SIM.sector, SIM.page);
    if let Some(p) = prelude {
        assert!(
            p.len() <= SIM.prelude.size as usize,
            "prelude blob too large"
        );
        f.load(SIM.prelude.offset, p);
    }
    f
}

/// Code to run on the board's thread between two runtime steps
/// ([`SimBoard::with_runtime`]).
type Call = Box<dyn FnOnce(&mut Runtime<SimPlatform>) + Send>;

/// A simulated board running in its own thread.
pub struct SimBoard {
    thread: Option<JoinHandle<(SimFlash, FakeHal)>>,
    stop: Arc<AtomicBool>,
    boots: Arc<AtomicU32>,
    calls: Arc<Mutex<VecDeque<Call>>>,
}

impl SimBoard {
    /// Powers up a board with `flash` (see [`flash_with_prelude`]) and the
    /// plan [`SIM`]. A `RESET` request reboots it (same flash, fresh HAL
    /// and RAM).
    pub fn spawn(flash: SimFlash, transport: SimTransport, config: Config) -> SimBoard {
        Self::spawn_with(flash, transport, config, SIM, FakeHal::new())
    }

    /// Like [`spawn`](Self::spawn) with a plan and an initial HAL (for event
    /// scripts).
    pub fn spawn_with(
        flash: SimFlash,
        transport: SimTransport,
        config: Config,
        plan: FlashPlan,
        hal: FakeHal,
    ) -> SimBoard {
        let stop = Arc::new(AtomicBool::new(false));
        let boots = Arc::new(AtomicU32::new(1));
        let calls: Arc<Mutex<VecDeque<Call>>> = Arc::default();
        let (s, b, c) = (stop.clone(), boots.clone(), calls.clone());
        let thread = std::thread::Builder::new()
            .name(std::string::String::from("sim-board"))
            .stack_size(SIM_STACK)
            .spawn(move || {
                let region: &'static mut [u8] = Box::leak(vec![0u8; SIM_HEAP].into_boxed_slice());
                let mut parts = Parts {
                    platform: SimPlatform {
                        start: Instant::now(),
                        resets: Arc::new(AtomicU32::new(0)),
                        stack_top: crate::heap::stack_here(),
                    },
                    hal,
                    transport,
                    flash,
                    gc_region: region,
                    plan,
                    config,
                };
                loop {
                    let mut rt = Runtime::new(parts);
                    loop {
                        if s.load(Ordering::SeqCst) {
                            let p = rt.into_parts();
                            return (p.flash, p.hal);
                        }
                        let call = c.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                        if let Some(f) = call {
                            f(&mut rt);
                        }
                        if rt.step() == Step::Reset {
                            break;
                        }
                    }
                    parts = rt.into_parts();
                    parts.transport.on_reset();
                    parts.hal = FakeHal::new();
                    b.fetch_add(1, Ordering::SeqCst);
                }
            })
            .expect("spawn the simulated board");
        SimBoard {
            thread: Some(thread),
            stop,
            boots,
            calls,
        }
    }

    /// Runs `f` on the board's thread between two runtime steps (as a
    /// port calls the runtime's entry points between steps: ADR 0017's
    /// `mr_run`) and returns its result. Waits at most one idle step
    /// (20 ms) for the board to get to it.
    ///
    /// # Panics
    ///
    /// If the board's thread panicked or was stopped first.
    pub fn with_runtime<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Runtime<SimPlatform>) -> R + Send + 'static,
    ) -> R {
        let (tx, rx) = std::sync::mpsc::channel();
        let call: Call = Box::new(move |rt| {
            let _ = tx.send(f(rt));
        });
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(call);
        rx.recv().expect("the simulated board ran the call")
    }

    /// How many times the board has booted.
    pub fn boots(&self) -> u32 {
        self.boots.load(Ordering::SeqCst)
    }

    /// Cuts the power (between two runtime steps) and returns the flash
    /// and the HAL (its pin log).
    pub fn power_off(mut self) -> (SimFlash, FakeHal) {
        self.stop.store(true, Ordering::SeqCst);
        let t = self.thread.take().expect("running");
        t.join().expect("the simulated board panicked")
    }
}

impl Drop for SimBoard {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.stop.store(true, Ordering::SeqCst);
            let _ = t.join();
        }
    }
}
