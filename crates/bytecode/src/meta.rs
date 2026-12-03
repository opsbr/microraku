//! Image metadata globals: `DEFINE`-only globals with reserved `?` names
//! that take no name-map entry and that every verifier since format 1.1
//! accepts (ADR 0013: `?dist`, `?use`, `?src`, `?mod`). ADR 0014 D7 adds
//! two, read here:
//!
//! * `?abi <build id> <prelude CRC>` (eight lowercase hex digits each):
//!   the builtins (the VM build id) and the prelude a program image was
//!   compiled against. For messages only: the VM never refuses an image
//!   for it (linking decides), but a failed link and a board's banner for
//!   an installed program name both halves.
//! * `?mmio <chip>`: the chip whose registers an image's `MMIOREAD` /
//!   `MMIOWRITE` instructions were compiled for (`rp2350`, `rp2040`); a VM
//!   on another chip refuses the image at load.

use alloc::string::String;

use crate::image::{global, ImageView};

/// The `?abi ` prefix.
pub const ABI: &str = "?abi ";
/// The `?mmio ` prefix.
pub const MMIO: &str = "?mmio ";

/// What an image was compiled against (`?abi`), or what a VM provides.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Abi {
    /// The VM build id (CRC over the builtins' global names).
    pub build_id: u32,
    /// The CRC of the prelude blob's images (as `HELLO` reports it).
    pub prelude_crc: u32,
}

impl Abi {
    /// The text after `?abi `: `"5c491a8e 77aa0e13"`.
    pub fn text(&self) -> String {
        let mut s = String::new();
        push_hex32(&mut s, self.build_id);
        s.push(' ');
        push_hex32(&mut s, self.prelude_crc);
        s
    }

    /// Parses [`text`](Self::text) (exactly two 8-digit hex words).
    pub fn parse(t: &str) -> Option<Abi> {
        let (a, b) = t.split_once(' ')?;
        Some(Abi {
            build_id: hex32(a)?,
            prelude_crc: hex32(b)?,
        })
    }

    /// Which halves differ from `other`, as a phrase: `"other builtins"`,
    /// `"another prelude"`, `"other builtins and another prelude"`, or
    /// `None` when both match.
    pub fn differs(&self, other: &Abi) -> Option<&'static str> {
        match (
            self.build_id != other.build_id,
            self.prelude_crc != other.prelude_crc,
        ) {
            (false, false) => None,
            (true, false) => Some("other builtins"),
            (false, true) => Some("another prelude"),
            (true, true) => Some("other builtins and another prelude"),
        }
    }
}

/// The text of the first `DEFINE`-only metadata global `prefix...`. Cheap
/// enough for every image load: flags first, then a byte prefix, and only
/// a match is looked at as text.
pub fn find<'a>(view: &ImageView<'a>, prefix: &str) -> Option<&'a str> {
    (0..view.global_count()).find_map(|i| {
        if view.global_flags(i) != global::DEFINE {
            return None;
        }
        let rest = view.global_name_bytes(i).strip_prefix(prefix.as_bytes())?;
        // Verified UTF-8, and the prefix is ASCII.
        core::str::from_utf8(rest).ok()
    })
}

/// The image's `?abi`, if it has a well-formed one.
pub fn abi(view: &ImageView<'_>) -> Option<Abi> {
    find(view, ABI).and_then(Abi::parse)
}

/// The chip of the image's `?mmio`, if it has one.
pub fn mmio_chip<'a>(view: &ImageView<'a>) -> Option<&'a str> {
    find(view, MMIO)
}

/// Appends `n` as eight lowercase hex digits (`{:08x}` without
/// `core::fmt`).
pub fn push_hex32(s: &mut String, n: u32) {
    for i in (0..8).rev() {
        let d = (n >> (i * 4)) & 0xF;
        s.push(char::from_digit(d, 16).unwrap_or('0'));
    }
}

fn hex32(t: &str) -> Option<u32> {
    if t.len() != 8 {
        return None;
    }
    // Lowercase only, as `push_hex32` writes them (no `from_str_radix`:
    // its generic code costs flash on every board).
    t.bytes().try_fold(0u32, |n, b| {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            _ => return None,
        };
        Some(n << 4 | u32::from(d))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ImageBuilder;

    #[test]
    fn abi_text_round_trips_and_names_what_differs() {
        let a = Abi {
            build_id: 0x5c49_1a8e,
            prelude_crc: 0x77aa_0e13,
        };
        assert_eq!(a.text(), "5c491a8e 77aa0e13");
        assert_eq!(Abi::parse(&a.text()), Some(a));
        assert_eq!(Abi::parse("5c491a8e"), None);
        assert_eq!(Abi::parse("5c491a8e 77aa0e1"), None);
        assert_eq!(Abi::parse("5c491a8g 77aa0e13"), None);
        let b = Abi { build_id: 1, ..a };
        assert_eq!(a.differs(&a), None);
        assert_eq!(a.differs(&b), Some("other builtins"));
        let c = Abi {
            prelude_crc: 1,
            ..a
        };
        assert_eq!(a.differs(&c), Some("another prelude"));
        assert_eq!(b.differs(&c), Some("other builtins and another prelude"));
    }

    #[test]
    fn metadata_is_read_from_define_only_globals() {
        let mut b = ImageBuilder::new();
        assert!(b.add_global("&say", 0).is_ok());
        // An exported `?mmio` would be an ordinary name, not metadata.
        assert!(b
            .add_global("?mmio rp2040", global::DEFINE | global::EXPORT)
            .is_ok());
        assert!(b
            .add_global("?abi 0000002a 00000007", global::DEFINE)
            .is_ok());
        assert!(b.add_global("?mmio rp2350", global::DEFINE).is_ok());
        let img = b.finish().ok().expect("image");
        let view = crate::Image::from_bytes(&img).ok().expect("view");
        assert_eq!(
            abi(&view),
            Some(Abi {
                build_id: 42,
                prelude_crc: 7
            })
        );
        assert_eq!(mmio_chip(&view), Some("rp2350"));
        let img = ImageBuilder::new().finish().ok().expect("image");
        let view = crate::Image::from_bytes(&img).ok().expect("view");
        assert_eq!(abi(&view), None);
        assert_eq!(mmio_chip(&view), None);
    }
}
