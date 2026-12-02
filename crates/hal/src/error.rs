//! The HAL error type.

/// Why a HAL call failed.
///
/// Errors are plain codes so they stay cheap on the board; the VM turns them
/// into Raku exceptions using [`HalError::as_str`] for the message.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum HalError {
    /// The peripheral or operation does not exist on this board.
    Unsupported,
    /// The pin number is out of range for this board.
    InvalidPin,
    /// The pin is not configured in a mode that allows this operation (for
    /// example writing an input pin).
    WrongMode,
    /// The timer id is out of range (see [`Timers::timer_slots`](crate::Timers::timer_slots)).
    InvalidTimer,
    /// The UART index is out of range.
    InvalidUart,
    /// The requested setting (baud rate, period, ...) cannot be honoured.
    InvalidConfig,
    /// The MMIO address is not mapped or not in the board's allow-list.
    BadAddress,
    /// The MMIO address is not 4-byte aligned.
    Misaligned,
    /// The register does not allow this access (writing a read-only register
    /// or reading a write-only one).
    AccessDenied,
}

impl HalError {
    /// A short, static, human-readable description, used for exception
    /// messages without pulling in `core::fmt`.
    pub const fn as_str(self) -> &'static str {
        match self {
            HalError::Unsupported => "operation not supported by this board",
            HalError::InvalidPin => "invalid pin number",
            HalError::WrongMode => "pin is not configured for this operation",
            HalError::InvalidTimer => "invalid timer id",
            HalError::InvalidUart => "invalid UART index",
            HalError::InvalidConfig => "unsupported configuration",
            HalError::BadAddress => "MMIO address not mapped",
            HalError::Misaligned => "MMIO address not 4-byte aligned",
            HalError::AccessDenied => "register access not permitted",
        }
    }
}

/// Only linked into binaries that format a `HalError` (host tools, tests).
impl core::fmt::Display for HalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_a_message() {
        let all = [
            HalError::Unsupported,
            HalError::InvalidPin,
            HalError::WrongMode,
            HalError::InvalidTimer,
            HalError::InvalidUart,
            HalError::InvalidConfig,
            HalError::BadAddress,
            HalError::Misaligned,
            HalError::AccessDenied,
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(!a.as_str().is_empty());
            for b in &all[i + 1..] {
                assert_ne!(a.as_str(), b.as_str());
            }
        }
    }
}
