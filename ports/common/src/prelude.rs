//! The prelude blob: the prelude's bytecode images, compiled on the host
//! and written into the prelude region of the program partition together
//! with the firmware ([`crate::layout::FlashPlan::prelude`]).
//!
//! `docs/design.md` ("Builtins (prelude)"): "for the board, the build step
//! compiles it on the host and bakes it into the program partition". The
//! blob is our own format, like every image (so any tool that can write
//! flash can put it there), and its header lets the board refuse a
//! missing, corrupt or mismatched prelude with a clear message instead of
//! starting a VM that would fail on the first `say`:
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | magic `MRPL` |
//! | 4 | blob format (1) |
//! | 8 | bytecode image format of the images (`major << 16 \| minor`) |
//! | 12 | VM build id the prelude was compiled against ([`crate::proto::build_id`]) |
//! | 16 | image count |
//! | 20 | payload length |
//! | 24 | payload CRC-32 |
//! | 28 | header CRC-32 (bytes 0..28) |
//!
//! The payload follows at offset 32: per image a 16-byte entry header
//! (`len:u32`, 12 zero bytes) and the image, padded to 16 bytes, so every
//! image starts 16-byte aligned and runs in place. The board still passes
//! every image through the bytecode verifier when it loads it.

use alloc::vec::Vec;

use crate::crc32::crc32;

/// Blob magic.
pub const MAGIC: [u8; 4] = *b"MRPL";
/// Blob format version.
pub const FORMAT: u32 = 1;
/// Header bytes.
pub const HEADER_LEN: usize = 32;
const ENTRY_LEN: usize = 16;

/// Why the prelude region holds no usable blob.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub enum PreludeError {
    /// No blob: the region is erased or holds something else.
    Missing,
    /// A blob of another format version.
    Format(u32),
    /// A damaged blob (the reason).
    Corrupt(&'static str),
}

impl PreludeError {
    /// A message for the console.
    pub fn as_str(&self) -> &'static str {
        match self {
            PreludeError::Missing => "no prelude in flash",
            PreludeError::Format(_) => "the prelude blob has an unknown format version",
            PreludeError::Corrupt(why) => why,
        }
    }
}

/// A parsed, checksum-verified blob.
#[derive(Clone, Copy)]
pub struct PreludeBlob<'a> {
    /// Bytecode image format of the images.
    pub image_version: u32,
    /// VM build id the images were compiled against.
    pub build_id: u32,
    /// Number of images.
    pub count: u32,
    /// CRC-32 of the payload (identifies this prelude build).
    pub crc: u32,
    payload: &'a [u8],
}

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl<'a> PreludeBlob<'a> {
    /// Finds and checks the blob at the start of `region`.
    pub fn parse(region: &'a [u8]) -> Result<PreludeBlob<'a>, PreludeError> {
        if region.len() < HEADER_LEN || region[..4] != MAGIC {
            return Err(PreludeError::Missing);
        }
        if crc32(&region[..28]) != word(region, 28) {
            return Err(PreludeError::Corrupt("the prelude header is corrupt"));
        }
        let format = word(region, 4);
        if format != FORMAT {
            return Err(PreludeError::Format(format));
        }
        let len = word(region, 20) as usize;
        let payload = region
            .get(HEADER_LEN..HEADER_LEN.saturating_add(len))
            .ok_or(PreludeError::Corrupt(
                "the prelude is longer than its region",
            ))?;
        let crc = word(region, 24);
        if crc32(payload) != crc {
            return Err(PreludeError::Corrupt(
                "the prelude images are corrupt (CRC mismatch)",
            ));
        }
        let blob = PreludeBlob {
            image_version: word(region, 8),
            build_id: word(region, 12),
            count: word(region, 16),
            crc,
            payload,
        };
        let mut n = 0u32;
        for img in blob.images() {
            img?;
            n += 1;
        }
        if n != blob.count {
            return Err(PreludeError::Corrupt("the prelude image count is wrong"));
        }
        Ok(blob)
    }

    /// The images, in load order (bounds-checked; not yet verified).
    pub fn images(&self) -> Images<'a> {
        Images { rest: self.payload }
    }

    /// Total blob size in bytes.
    pub fn size(&self) -> usize {
        HEADER_LEN + self.payload.len()
    }
}

/// Iterator over the images of a [`PreludeBlob`].
pub struct Images<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Images<'a> {
    type Item = Result<&'a [u8], PreludeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let bad = Err(PreludeError::Corrupt(
            "a prelude image entry is out of bounds",
        ));
        if self.rest.len() < ENTRY_LEN {
            self.rest = &[];
            return Some(bad);
        }
        let len = word(self.rest, 0) as usize;
        let padded = len.div_ceil(16).saturating_mul(16);
        let Some(img) = self.rest.get(ENTRY_LEN..ENTRY_LEN + len) else {
            self.rest = &[];
            return Some(bad);
        };
        self.rest = self.rest.get(ENTRY_LEN + padded..).unwrap_or(&[]);
        Some(Ok(img))
    }
}

/// Builds a blob (host side: `microraku --compile-prelude --blob`).
pub fn build(images: &[&[u8]], image_version: u32, build_id: u32) -> Vec<u8> {
    let mut payload = Vec::new();
    for img in images {
        payload.extend_from_slice(&(img.len() as u32).to_le_bytes());
        payload.resize(payload.len() + ENTRY_LEN - 4, 0);
        payload.extend_from_slice(img);
        payload.resize(payload.len().div_ceil(16) * 16, 0);
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&FORMAT.to_le_bytes());
    out.extend_from_slice(&image_version.to_le_bytes());
    out.extend_from_slice(&build_id.to_le_bytes());
    out.extend_from_slice(&(images.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(&payload).to_le_bytes());
    let hcrc = crc32(&out);
    out.extend_from_slice(&hcrc.to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn round_trip_alignment_and_errors() {
        let a = [1u8; 17];
        let b = [2u8; 32];
        let blob = build(&[&a, &b], 0x0001_0001, 77);
        let mut region = blob.clone();
        region.resize(4096, 0xFF);
        let p = PreludeBlob::parse(&region).unwrap();
        assert_eq!((p.image_version, p.build_id, p.count), (0x0001_0001, 77, 2));
        let imgs: Vec<&[u8]> = p.images().map(|i| i.unwrap()).collect();
        assert_eq!(imgs, vec![&a[..], &b[..]]);
        for i in &imgs {
            assert_eq!((i.as_ptr() as usize - region.as_ptr() as usize) % 16, 0);
        }
        assert_eq!(p.size(), blob.len());

        assert_eq!(
            PreludeBlob::parse(&[0xFF; 64]).err(),
            Some(PreludeError::Missing)
        );
        assert_eq!(
            PreludeBlob::parse(&blob[..10]).err(),
            Some(PreludeError::Missing)
        );
        for i in 4..blob.len() {
            let mut c = region.clone();
            c[i] ^= 4;
            assert!(PreludeBlob::parse(&c).is_err(), "flip at {i}");
        }
        assert!(PreludeBlob::parse(&blob[..blob.len() - 1]).is_err());
    }
}
