//! The console drop policy (ADR 0018 D5), for a transport that cannot
//! sense whether a host reads and must never make the VM wait on it: the
//! ESP32s' USB-Serial-JTAG, whose TX FIFO (64 bytes) simply stops
//! accepting bytes when no host reads, and whose blocking write would then
//! spin forever.
//!
//! A [`TxDrain`] is the transport's TX ring plus the policy. The VM side
//! [`push`](TxDrain::push)es output and never waits; a task
//! [`drain`](TxDrain::drain)s the ring into the FIFO, telling it the time:
//!
//! * While the FIFO takes bytes, output flows; a full ring accepts fewer
//!   bytes (the runtime's console keeps the rest, as with any transport).
//! * If the FIFO accepts nothing for [`STALL_US`] while the ring holds
//!   data, the console enters **drop mode**: the ring is cleared, and new
//!   output is accepted, discarded and counted.
//! * Except in the first [`BOOT_GRACE_US`] after the first drain (boot):
//!   after a reset the board's USB device comes back before the host has
//!   reopened the port, so the banner and the autorun program's first
//!   lines wait in the ring (and the runtime's console, which waits while
//!   both are full) instead of being dropped. A host that opens the port
//!   in that time sees them all, as the Picos' and the C6's consoles show
//!   the banner when the host connects; with no host, output waits at
//!   most that long once, then the policy above applies (measured on a
//!   PaperS3: the host reopened its console about 1 s after the reset).
//! * In drop mode each drain offers the FIFO the notice line
//!   `[N bytes of output dropped: no host was reading]`. The first byte it
//!   accepts ends drop mode; the rest of the line goes into the ring ahead
//!   of new output.
//!
//! [`dropped`](TxDrain::dropped) is the total discarded since boot, which
//! the port reports as `INFO`'s `console-dropped`
//! ([`Transport::output_dropped`](crate::Transport::output_dropped)). A
//! tether frame cut by drop mode fails its CRC and is retried (ADR 0010),
//! never misread. On a transport that senses the host (the C6's DTR) the
//! line state gates output first, and this is the second line of defence.
//!
//! Pure logic over a caller-supplied clock: no interrupts, no locking (the
//! port wraps it in its critical section), tested on the host with
//! `hal-fake`'s virtual clock.

/// How long the FIFO may accept nothing, while output waits, before the
/// console enters drop mode (microseconds).
pub const STALL_US: u64 = 50_000;
/// How long after the first drain (boot) a stall never enters drop mode
/// (microseconds; see the module docs).
pub const BOOT_GRACE_US: u64 = 3_000_000;

/// Longest notice line: `[` + 10 digits + the text + `]\n`.
const NOTICE_MAX: usize = 64;

/// A TX ring of `N` bytes with the drop policy (see the module docs).
pub struct TxDrain<const N: usize> {
    buf: [u8; N],
    /// Index of the oldest byte.
    head: usize,
    /// Bytes in the ring.
    len: usize,
    /// When the FIFO last refused bytes it was offered after taking some
    /// (the start of the current stall), if it is refusing.
    stalled_since: Option<u64>,
    /// The time of the first drain: the boot grace runs from it.
    first_drain: Option<u64>,
    /// In drop mode.
    dropping: bool,
    /// Bytes discarded in the current drop episode.
    episode: u32,
    /// Bytes discarded since boot (ended episodes and the current one).
    total: u32,
}

impl<const N: usize> Default for TxDrain<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TxDrain<N> {
    /// An empty ring, not dropping.
    pub const fn new() -> Self {
        assert!(N > NOTICE_MAX, "the ring must hold the notice line");
        TxDrain {
            buf: [0; N],
            head: 0,
            len: 0,
            stalled_since: None,
            first_drain: None,
            dropping: false,
            episode: 0,
            total: 0,
        }
    }

    /// Queues output (the VM side); returns how many bytes were accepted.
    /// In drop mode every byte is accepted and discarded.
    pub fn push(&mut self, data: &[u8]) -> usize {
        if self.dropping {
            let n = u32::try_from(data.len()).unwrap_or(u32::MAX);
            self.episode = self.episode.saturating_add(n);
            self.total = self.total.saturating_add(n);
            return data.len();
        }
        let n = data.len().min(N - self.len);
        for &b in &data[..n] {
            let i = (self.head + self.len) % N;
            self.buf[i] = b;
            self.len += 1;
        }
        n
    }

    /// Moves bytes from the ring into the FIFO (the drain task) at time
    /// `now_us`. `fifo` takes a slice and returns how many bytes it
    /// accepted (0 when full).
    pub fn drain(&mut self, now_us: u64, mut fifo: impl FnMut(&[u8]) -> usize) {
        let booted = *self.first_drain.get_or_insert(now_us);
        if self.dropping {
            let mut line = [0u8; NOTICE_MAX];
            let n = notice(self.episode, &mut line);
            let took = fifo(&line[..n]).min(n);
            if took == 0 {
                return;
            }
            // The host reads again: the rest of the notice goes first.
            self.dropping = false;
            self.episode = 0;
            self.stalled_since = None;
            self.head = 0;
            self.len = 0;
            self.push(&line[took..n]);
        }
        while self.len > 0 {
            let end = (self.head + self.len).min(N);
            let took = fifo(&self.buf[self.head..end]).min(end - self.head);
            if took == 0 {
                let since = *self.stalled_since.get_or_insert(now_us);
                if now_us.saturating_sub(since) >= STALL_US
                    && now_us.saturating_sub(booted) >= BOOT_GRACE_US
                {
                    self.enter_drop();
                }
                return;
            }
            self.stalled_since = None;
            self.head = (self.head + took) % N;
            self.len -= took;
        }
        self.head = 0;
        self.stalled_since = None;
    }

    fn enter_drop(&mut self) {
        let n = u32::try_from(self.len).unwrap_or(u32::MAX);
        self.episode = n;
        self.total = self.total.saturating_add(n);
        self.head = 0;
        self.len = 0;
        self.dropping = true;
    }

    /// Empties the ring without counting it as dropped: a transport that
    /// senses the host (the C6's DTR) discards output while no host has
    /// the port open, as the Picos' CDC does, and none of it is owed.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.stalled_since = None;
    }

    /// Bytes waiting in the ring.
    pub fn pending(&self) -> usize {
        self.len
    }

    /// Whether the console is in drop mode.
    pub fn dropping(&self) -> bool {
        self.dropping
    }

    /// Output bytes discarded since boot (`INFO`'s `console-dropped`).
    pub fn dropped(&self) -> u32 {
        self.total
    }
}

/// Writes `[N bytes of output dropped: no host was reading]\n` into `out`;
/// returns its length.
fn notice(n: u32, out: &mut [u8; NOTICE_MAX]) -> usize {
    const TAIL: &[u8] = b" bytes of output dropped: no host was reading]\n";
    let mut digits = [0u8; 10];
    let mut d = 0;
    let mut v = n;
    loop {
        digits[d] = b'0' + (v % 10) as u8;
        d += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out[0] = b'[';
    let mut i = 1;
    while d > 0 {
        d -= 1;
        out[i] = digits[d];
        i += 1;
    }
    out[i..i + TAIL.len()].copy_from_slice(TAIL);
    i + TAIL.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use hal::Clock;

    /// A FIFO of 64 bytes that a host empties only when told to.
    struct Fifo {
        room: usize,
        got: Vec<u8>,
    }

    impl Fifo {
        fn new() -> Fifo {
            Fifo {
                room: 64,
                got: Vec::new(),
            }
        }
        fn take(&mut self, b: &[u8]) -> usize {
            let n = b.len().min(self.room);
            self.room -= n;
            self.got.extend_from_slice(&b[..n]);
            n
        }
        /// The host reads everything.
        fn read(&mut self) {
            self.room = 64;
        }
    }

    fn drain_with<const N: usize>(t: &mut TxDrain<N>, clock: &hal_fake::FakeHal, f: &mut Fifo) {
        t.drain(clock.now_us(), |b| f.take(b));
    }

    /// Boots the drain (its first drain) and lets the boot grace pass.
    fn past_the_boot_grace<const N: usize>(
        t: &mut TxDrain<N>,
        clock: &mut hal_fake::FakeHal,
        f: &mut Fifo,
    ) {
        drain_with(t, clock, f);
        clock.advance_by(BOOT_GRACE_US);
    }

    /// After a reset no host reads yet: for the boot grace the output
    /// waits (a full ring takes no more), then a host that opens the port
    /// gets all of it; past the grace a stall drops as usual.
    #[test]
    fn output_waits_for_a_host_after_boot() {
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<128>::new();
        let mut f = Fifo::new();
        f.room = 0; // the host has not opened the port
        let banner: Vec<u8> = (0..200u32).map(|i| b'a' + (i % 26) as u8).collect();
        let took = t.push(&banner);
        assert_eq!(took, 128, "a full ring accepts fewer bytes");
        for _ in 0..29 {
            drain_with(&mut t, &clock, &mut f);
            clock.advance_by(100_000);
        }
        assert!(!t.dropping(), "2.9 s after boot: still waiting");
        assert_eq!(t.dropped(), 0);
        // The host opens the port: everything comes out in order.
        while t.pending() > 0 {
            f.read();
            drain_with(&mut t, &clock, &mut f);
        }
        assert_eq!(t.push(&banner[took..]), 200 - took);
        while t.pending() > 0 {
            f.read();
            drain_with(&mut t, &clock, &mut f);
        }
        assert_eq!(f.got, banner);
        // No host at boot at all: past the grace, a stall drops.
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<128>::new();
        let mut f = Fifo::new();
        f.room = 0;
        t.push(b"lost");
        drain_with(&mut t, &clock, &mut f);
        clock.advance_by(BOOT_GRACE_US - 1);
        drain_with(&mut t, &clock, &mut f);
        assert!(!t.dropping());
        clock.advance_by(1);
        drain_with(&mut t, &clock, &mut f);
        assert!(t.dropping());
        assert_eq!(t.dropped(), 4);
    }

    #[test]
    fn output_flows_while_a_host_reads() {
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<1024>::new();
        let mut f = Fifo::new();
        let text: Vec<u8> = (0..300u32).map(|i| b'a' + (i % 26) as u8).collect();
        assert_eq!(t.push(&text), 300);
        while t.pending() > 0 {
            drain_with(&mut t, &clock, &mut f);
            f.read();
            clock.advance_by(1_000);
        }
        assert_eq!(f.got, text);
        assert_eq!((t.dropping(), t.dropped()), (false, 0));
    }

    #[test]
    fn a_full_ring_accepts_fewer_bytes() {
        let mut t = TxDrain::<128>::new();
        assert_eq!(t.push(&[b'x'; 100]), 100);
        assert_eq!(t.push(&[b'y'; 100]), 28);
        assert_eq!(t.pending(), 128);
    }

    /// No host reads: after 50 ms of a refusing FIFO the ring is dropped,
    /// new output is counted, and the first byte the FIFO takes again ends
    /// drop mode with the notice line.
    #[test]
    fn a_stalled_fifo_enters_and_leaves_drop_mode() {
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<1024>::new();
        let mut f = Fifo::new();
        past_the_boot_grace(&mut t, &mut clock, &mut f);
        t.push(&[b'a'; 200]);
        drain_with(&mut t, &clock, &mut f); // 64 bytes in the FIFO, then full
        assert_eq!((f.got.len(), t.pending()), (64, 136));
        clock.advance_by(STALL_US - 1);
        drain_with(&mut t, &clock, &mut f);
        assert!(!t.dropping(), "49.999 ms is not a stall yet");
        clock.advance_by(1);
        drain_with(&mut t, &clock, &mut f);
        assert!(t.dropping());
        assert_eq!((t.pending(), t.dropped()), (0, 136));
        // The VM never waits: everything is accepted and counted.
        assert_eq!(t.push(&[b'b'; 5000]), 5000);
        assert_eq!(t.dropped(), 5136);
        clock.advance_by(1_000_000);
        drain_with(&mut t, &clock, &mut f);
        assert!(t.dropping(), "still no reader");
        // A host reads again.
        f.read();
        f.got.clear();
        drain_with(&mut t, &clock, &mut f);
        assert!(!t.dropping());
        assert_eq!(
            f.got,
            b"[5136 bytes of output dropped: no host was reading]\n"
        );
        t.push(b"next\n");
        drain_with(&mut t, &clock, &mut f);
        assert!(f.got.ends_with(b"reading]\nnext\n"));
        assert_eq!(t.dropped(), 5136, "the total stays for INFO");
    }

    /// A FIFO that takes part of the notice: the rest is sent first, then
    /// new output; a slow host that keeps taking bytes never stalls.
    #[test]
    fn partial_notice_and_slow_hosts() {
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<1024>::new();
        let mut f = Fifo::new();
        past_the_boot_grace(&mut t, &mut clock, &mut f);
        f.room = 0;
        t.push(b"lost");
        drain_with(&mut t, &clock, &mut f);
        clock.advance_by(STALL_US);
        drain_with(&mut t, &clock, &mut f);
        assert!(t.dropping());
        f.room = 10;
        drain_with(&mut t, &clock, &mut f);
        assert!(!t.dropping());
        assert_eq!(f.got, b"[4 bytes o");
        t.push(b"new\n");
        for _ in 0..10 {
            f.room += 8; // 8 bytes every 40 ms: slow, but reading
            clock.advance_by(40_000);
            drain_with(&mut t, &clock, &mut f);
        }
        assert_eq!(
            f.got,
            b"[4 bytes of output dropped: no host was reading]\nnew\n"
        );
        assert!(!t.dropping());
        assert_eq!(t.dropped(), 4);
    }

    #[test]
    fn notices_count_up_to_the_largest_number() {
        let mut line = [0u8; NOTICE_MAX];
        let n = notice(0, &mut line);
        assert_eq!(
            &line[..n],
            b"[0 bytes of output dropped: no host was reading]\n"
        );
        let n = notice(u32::MAX, &mut line);
        assert_eq!(
            &line[..n],
            b"[4294967295 bytes of output dropped: no host was reading]\n"
        );
    }

    /// The ring wraps: bytes keep their order across the end of the buffer.
    #[test]
    fn the_ring_wraps() {
        let mut clock = hal_fake::FakeHal::new();
        let mut t = TxDrain::<100>::new();
        let mut f = Fifo::new();
        let mut want = Vec::new();
        for round in 0..20u8 {
            let chunk = [b'A' + round; 37];
            assert_eq!(t.push(&chunk), 37);
            want.extend_from_slice(&chunk);
            drain_with(&mut t, &clock, &mut f);
            f.read();
            clock.advance_by(1_000);
        }
        while t.pending() > 0 {
            drain_with(&mut t, &clock, &mut f);
            f.read();
        }
        assert_eq!(f.got, want);
    }
}
