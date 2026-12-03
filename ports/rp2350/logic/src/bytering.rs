//! [`ByteRing`]: a fixed-size FIFO of bytes.
//!
//! The firmware keeps two of them (USB receive and transmit) in
//! `critical_section::Mutex<RefCell<..>>` statics: the USB tasks (an
//! interrupt executor) fill and drain one end, the board runtime (thread
//! mode) the other. The ring itself is plain data; the caller provides the
//! mutual exclusion.

/// A FIFO of at most `N` bytes.
pub struct ByteRing<const N: usize> {
    buf: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Default for ByteRing<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> ByteRing<N> {
    /// An empty ring.
    pub const fn new() -> Self {
        ByteRing {
            buf: [0; N],
            head: 0,
            len: 0,
        }
    }

    /// Bytes queued.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when nothing is queued.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Room left, in bytes.
    pub const fn free(&self) -> usize {
        N - self.len
    }

    /// Appends as much of `bytes` as fits; returns how many were taken.
    pub fn push(&mut self, bytes: &[u8]) -> usize {
        let n = bytes.len().min(self.free());
        for (i, &b) in bytes[..n].iter().enumerate() {
            let at = (self.head + self.len + i) % N;
            self.buf[at] = b;
        }
        self.len += n;
        n
    }

    /// Moves up to `out.len()` bytes to `out`, oldest first; returns how
    /// many.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.len);
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = self.buf[(self.head + i) % N];
        }
        self.head = (self.head + n) % N.max(1);
        self.len -= n;
        if self.len == 0 {
            self.head = 0;
        }
        n
    }

    /// Discards everything.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[test]
    fn fifo_order_across_the_wrap() {
        let mut r = ByteRing::<4>::new();
        assert_eq!(r.push(b"abc"), 3);
        let mut out = [0u8; 2];
        assert_eq!(r.pop(&mut out), 2);
        assert_eq!(&out, b"ab");
        // Wraps around the end of the buffer.
        assert_eq!(r.push(b"defgh"), 3);
        assert_eq!(r.len(), 4);
        assert_eq!(r.free(), 0);
        let mut all = [0u8; 8];
        let n = r.pop(&mut all);
        assert_eq!(&all[..n], b"cdef");
        assert!(r.is_empty());
    }

    #[test]
    fn full_ring_takes_nothing_and_clear_empties() {
        let mut r = ByteRing::<2>::new();
        assert_eq!(r.push(b"xy"), 2);
        assert_eq!(r.push(b"z"), 0);
        r.clear();
        assert_eq!(r.push(b"z"), 1);
        let mut out = [0u8; 1];
        assert_eq!(r.pop(&mut out), 1);
        assert_eq!(out[0], b'z');
    }

    #[test]
    fn long_stream_survives_many_wraps() {
        let mut r = ByteRing::<7>::new();
        let data: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        let mut got = Vec::new();
        let mut i = 0;
        while got.len() < data.len() {
            i += r.push(&data[i..(i + 5).min(data.len())]);
            let mut out = [0u8; 3];
            let n = r.pop(&mut out);
            got.extend_from_slice(&out[..n]);
        }
        assert_eq!(got, data);
    }
}
