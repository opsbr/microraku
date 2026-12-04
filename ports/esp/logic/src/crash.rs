//! The crash record of the ESP boards (ADR 0018 D10): the shared safe-boot
//! record (`port_common::safeboot`, one word) and a check word beside it,
//! in a `#[ram(unstable(rtc_fast, persistent))]` static, which survives
//! the resets a crash causes ("All reset levels (except Chip Reset)
//! maintain the data stored in internal memory", S3 TRM v1.8 §7.1.1; tier
//! 2 confirms it per chip) but holds whatever the SRAM powered up with
//! after a power-on. esp-hal asks for a checksum on such data; the RTC/LP
//! store registers are all claimed by the ROM or ESP-IDF, so none is used.
//!
//! A pair whose check word does not match reads as no record (a cold
//! boot), which `port_common::safeboot::parse` treats like any value that
//! is not ours.

/// Mixed into the check word, so all-zero or all-one RAM never passes.
const SALT: u32 = 0x5AFE_B007;

/// The check word of `record`.
pub const fn check_of(record: u32) -> u32 {
    !record ^ SALT
}

/// The two words to store for `record`.
pub const fn encode(record: u32) -> [u32; 2] {
    [record, check_of(record)]
}

/// The record the two words hold, or 0 (not ours) when the check word does
/// not match.
pub const fn decode(words: [u32; 2]) -> u32 {
    if words[1] == check_of(words[0]) {
        words[0]
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use port_common::safeboot::{self, Cause};

    #[test]
    fn round_trip_and_garbage() {
        for cause in [
            Cause::Panic,
            Cause::Fault,
            Cause::Overflow,
            Cause::Requested,
        ] {
            for crashes in [0, 1, 3] {
                let r = safeboot::record(cause, crashes);
                assert_eq!(decode(encode(r)), r);
                assert_eq!(safeboot::parse(decode(encode(r))), (cause, crashes));
            }
        }
        // Power-on SRAM patterns are no record.
        for w in [[0, 0], [u32::MAX, u32::MAX], [0xDEAD_BEEF, 0x1234_5678]] {
            assert_eq!(decode(w), 0);
            assert_eq!(safeboot::parse(decode(w)), (Cause::None, 0));
        }
        // A record whose check word was not updated with it is no record.
        let r = safeboot::record(Cause::Panic, 2);
        assert_eq!(decode([r, check_of(r ^ 1)]), 0);
    }
}
