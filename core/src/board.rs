//! Description of the circuit board. `xtask` generates it from `boards/*.toml`.

use std::fmt;

const MB: u32 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Esp32,
    Esp32S3,
    Esp32C5,
    Esp32C6,
}

/// The slot a microphone sends in, set by its L/R pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicType {
    Inmp441,
    Ics43434,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mic {
    pub name: &'static str,
    pub kind: MicType,
    pub channel: Channel,
    pub bclk: u8,
    pub ws: u8,
    pub data: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Board {
    pub name: &'static str,
    pub chip: Chip,
    /// 0 without PSRAM
    pub psram_mb: u32,
    pub mics: &'static [Mic],
}

impl Board {
    /// PSRAM the chip can address directly, in bytes. The classic ESP32 maps
    /// at most 4 MB, even if the module has more.
    pub fn usable_psram(&self) -> u32 {
        let mb = match self.chip {
            Chip::Esp32 => self.psram_mb.min(4),
            _ => self.psram_mb,
        };
        mb * MB
    }

    /// Compares the PSRAM found at startup with the board file.
    ///
    /// A board file without PSRAM builds a firmware without PSRAM support, so
    /// PSRAM that is present but not listed cannot be noticed.
    pub fn check_psram(&self, found: u32) -> Result<(), PsramMismatch> {
        let expected = self.usable_psram();
        if found == expected {
            Ok(())
        } else {
            Err(PsramMismatch { expected, found })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsramMismatch {
    pub expected: u32,
    pub found: u32,
}

impl fmt::Display for PsramMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "board file promises {} MB of usable PSRAM, found {} MB",
            self.expected / MB,
            self.found / MB
        )
    }
}

impl std::error::Error for PsramMismatch {}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(chip: Chip, psram_mb: u32) -> Board {
        Board {
            name: "test",
            chip,
            psram_mb,
            mics: &[],
        }
    }

    #[test]
    fn matching_psram_is_accepted() {
        assert_eq!(board(Chip::Esp32S3, 8).check_psram(8 * MB), Ok(()));
        assert_eq!(board(Chip::Esp32C6, 0).check_psram(0), Ok(()));
    }

    #[test]
    fn classic_esp32_uses_at_most_4_mb() {
        assert_eq!(board(Chip::Esp32, 8).check_psram(4 * MB), Ok(()));
        assert_eq!(board(Chip::Esp32, 2).check_psram(2 * MB), Ok(()));
    }

    #[test]
    fn missing_psram_is_reported() {
        let error = board(Chip::Esp32S3, 8).check_psram(0).unwrap_err();
        assert_eq!(
            error.to_string(),
            "board file promises 8 MB of usable PSRAM, found 0 MB"
        );
    }
}
