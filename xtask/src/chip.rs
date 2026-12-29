//! What the build has to know about each chip.
//! Pin numbers come from `soc_caps.h`, `spi_pins.h` and `uart_pins.h` of ESP-IDF 6.1.1.

use std::ops::RangeInclusive;

use serde::Deserialize;

/// Nightly for the RISC-V chips, the same as in `.devcontainer/Dockerfile`.
pub const RISCV_TOOLCHAIN: &str = "nightly-2026-10-19";
/// Xtensa toolchain as installed by `espup`.
pub const XTENSA_TOOLCHAIN: &str = "esp";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chip {
    Esp32,
    Esp32s3,
    Esp32c5,
    Esp32c6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PsramMode {
    Quad,
    Octal,
}

impl Chip {
    /// Name for ESP-IDF, espflash and the emulator
    pub fn name(self) -> &'static str {
        match self {
            Chip::Esp32 => "esp32",
            Chip::Esp32s3 => "esp32s3",
            Chip::Esp32c5 => "esp32c5",
            Chip::Esp32c6 => "esp32c6",
        }
    }

    /// Name that esptool shows for the connected chip
    pub fn esptool_name(self) -> &'static str {
        match self {
            Chip::Esp32 => "ESP32",
            Chip::Esp32s3 => "ESP32-S3",
            Chip::Esp32c5 => "ESP32-C5",
            Chip::Esp32c6 => "ESP32-C6",
        }
    }

    /// Variant of `espear_core::board::Chip`
    pub fn core_variant(self) -> &'static str {
        match self {
            Chip::Esp32 => "Esp32",
            Chip::Esp32s3 => "Esp32S3",
            Chip::Esp32c5 => "Esp32C5",
            Chip::Esp32c6 => "Esp32C6",
        }
    }

    pub fn target(self) -> &'static str {
        match self {
            Chip::Esp32 => "xtensa-esp32-espidf",
            Chip::Esp32s3 => "xtensa-esp32s3-espidf",
            Chip::Esp32c5 | Chip::Esp32c6 => "riscv32imac-esp-espidf",
        }
    }

    pub fn toolchain(self) -> &'static str {
        match self {
            Chip::Esp32 | Chip::Esp32s3 => XTENSA_TOOLCHAIN,
            Chip::Esp32c5 | Chip::Esp32c6 => RISCV_TOOLCHAIN,
        }
    }

    pub fn i2s_units(self) -> usize {
        match self {
            Chip::Esp32 | Chip::Esp32s3 => 2,
            Chip::Esp32c5 | Chip::Esp32c6 => 1,
        }
    }

    /// PSRAM sizes in MB that exist for the chip
    pub fn psram_sizes(self) -> &'static [u32] {
        match self {
            Chip::Esp32 => &[2, 4, 8],
            Chip::Esp32s3 | Chip::Esp32c5 => &[2, 4, 8, 16, 32],
            Chip::Esp32c6 => &[],
        }
    }

    pub fn supports_psram_mode(self, mode: PsramMode) -> bool {
        match mode {
            PsramMode::Quad => self != Chip::Esp32c6,
            PsramMode::Octal => self == Chip::Esp32s3,
        }
    }

    fn has_pin(self, pin: u8) -> bool {
        match self {
            Chip::Esp32 => pin <= 39 && !matches!(pin, 20 | 24 | 28..=31),
            Chip::Esp32s3 => pin <= 48 && !matches!(pin, 22..=25),
            Chip::Esp32c5 => pin <= 28,
            Chip::Esp32c6 => pin <= 30,
        }
    }

    fn flash_pins(self) -> RangeInclusive<u8> {
        match self {
            Chip::Esp32 => 6..=11,
            Chip::Esp32s3 => 26..=32,
            Chip::Esp32c5 => 16..=22,
            Chip::Esp32c6 => 24..=30,
        }
    }

    fn psram_pins(self, mode: PsramMode) -> &'static [u8] {
        match (self, mode) {
            (Chip::Esp32, _) => &[16, 17],
            (Chip::Esp32s3, PsramMode::Quad) => &[26],
            (Chip::Esp32s3, PsramMode::Octal) => &[33, 34, 35, 36, 37],
            (Chip::Esp32c5, _) => &[15],
            (Chip::Esp32c6, _) => &[],
        }
    }

    /// UART0, used by the console
    fn console_pins(self) -> [u8; 2] {
        match self {
            Chip::Esp32 => [1, 3],
            Chip::Esp32s3 => [43, 44],
            Chip::Esp32c5 => [11, 12],
            Chip::Esp32c6 => [16, 17],
        }
    }

    /// Why a microphone cannot use the pin, `None` if it can.
    pub fn pin_problem(
        self,
        pin: u8,
        output: bool,
        psram: Option<PsramMode>,
    ) -> Option<&'static str> {
        if !self.has_pin(pin) {
            Some("does not exist on this chip")
        } else if self.flash_pins().contains(&pin) {
            Some("is used by the flash")
        } else if psram.is_some_and(|mode| self.psram_pins(mode).contains(&pin)) {
            Some("is used by the PSRAM")
        } else if self.console_pins().contains(&pin) {
            Some("is used by the console")
        } else if output && self == Chip::Esp32 && pin >= 34 {
            Some("is input only")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nightly_matches_the_dev_container() {
        let dockerfile = include_str!("../../.devcontainer/Dockerfile");
        assert!(dockerfile.contains(&format!("ARG RUST_NIGHTLY={RISCV_TOOLCHAIN}\n")));
    }

    #[test]
    fn stable_matches_the_dev_container() {
        let dockerfile = include_str!("../../.devcontainer/Dockerfile");
        let version = dockerfile
            .lines()
            .find_map(|line| line.strip_prefix("ARG RUST_VERSION="))
            .unwrap();
        let toolchain = include_str!("../../rust-toolchain.toml");
        assert!(toolchain.contains(&format!("channel = \"{version}\"\n")));
    }
}
