//! Reads and checks board files, generates what the firmware build needs from them.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::Path,
};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

use crate::chip::{Chip, PsramMode};

const FLASH_SIZES: [u32; 6] = [2, 4, 8, 16, 32, 64];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    #[serde(skip)]
    pub name: String,
    pub chip: Chip,
    #[serde(rename = "flash", deserialize_with = "megabytes")]
    pub flash_mb: u32,
    /// 0 without PSRAM
    #[serde(rename = "psram", deserialize_with = "megabytes_or_none")]
    pub psram_mb: u32,
    psram_mode: Option<PsramMode>,
    #[serde(default, rename = "mic")]
    pub mics: Vec<Mic>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mic {
    name: String,
    #[serde(rename = "type")]
    kind: MicType,
    #[serde(default)]
    channel: Channel,
    bclk: u8,
    ws: u8,
    data: u8,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum MicType {
    Inmp441,
    Ics43434,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Channel {
    #[default]
    Left,
    Right,
}

fn parse_megabytes(text: &str) -> Option<u32> {
    text.strip_suffix("MB")?.trim_end().parse().ok()
}

fn megabytes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let text = String::deserialize(deserializer)?;
    parse_megabytes(&text)
        .ok_or_else(|| serde::de::Error::custom(format!("expected a size like \"8MB\": {text:?}")))
}

fn megabytes_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text == "none" {
        return Ok(0);
    }
    parse_megabytes(&text).filter(|&mb| mb > 0).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "expected \"none\" or a size like \"8MB\": {text:?}"
        ))
    })
}

/// Names end up in file names, generated code and RTSP addresses.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Board {
    pub fn load(boards: &Path, name: &str) -> Result<Self> {
        ensure!(
            is_valid_name(name),
            "invalid board name {name:?}, give the file name without .toml"
        );
        let path = boards.join(format!("{name}.toml"));
        let text = fs::read_to_string(&path).with_context(|| {
            format!(
                "cannot read {}, available boards: {}",
                path.display(),
                names(boards).unwrap_or_default().join(", ")
            )
        })?;
        Self::parse(name, &text).with_context(|| format!("problem in {}", path.display()))
    }

    fn parse(name: &str, text: &str) -> Result<Self> {
        let mut board: Board = toml::from_str(text)?;
        board.name = name.to_owned();
        board.check()?;
        Ok(board)
    }

    fn check(&self) -> Result<()> {
        let chip = self.chip.name();
        ensure!(
            FLASH_SIZES.contains(&self.flash_mb),
            "flash size {} MB is not possible, choose one of {FLASH_SIZES:?}",
            self.flash_mb
        );

        let sizes = self.chip.psram_sizes();
        match (self.psram_mb, self.psram_mode) {
            (0, None) => {}
            (0, Some(_)) => bail!("psram_mode is set, but psram is \"none\""),
            _ if sizes.is_empty() => bail!("{chip} does not support PSRAM, set psram = \"none\""),
            (mb, _) if !sizes.contains(&mb) => {
                bail!("{chip} does not support {mb} MB of PSRAM, choose one of {sizes:?}")
            }
            (_, None) => bail!("psram_mode is missing, set it to \"quad\" or \"octal\""),
            (_, Some(mode)) => ensure!(
                self.chip.supports_psram_mode(mode),
                "{chip} does not support {mode:?} PSRAM"
            ),
        }

        self.check_mics()
    }

    fn check_mics(&self) -> Result<()> {
        let mut names = HashSet::new();
        // Microphones with the same clock pins share an I2S unit and its data line.
        let mut units: HashMap<(u8, u8), u8> = HashMap::new();
        let mut slots = HashSet::new();

        for mic in &self.mics {
            let name = &mic.name;
            ensure!(is_valid_name(name), "invalid microphone name {name:?}");
            ensure!(names.insert(name), "two microphones are called {name}");
            for (role, pin, output) in [
                ("bclk", mic.bclk, true),
                ("ws", mic.ws, true),
                ("data", mic.data, false),
            ] {
                if let Some(problem) = self.chip.pin_problem(pin, output, self.psram_mode) {
                    bail!("{name}: {role} pin {pin} {problem}");
                }
            }
            let clocks = (mic.bclk, mic.ws);
            let data = *units.entry(clocks).or_insert(mic.data);
            ensure!(
                data == mic.data,
                "{name}: microphones on the same bclk and ws must share the data pin"
            );
            ensure!(
                slots.insert((clocks, mic.channel)),
                "{name}: the {:?} channel of this data pin is already taken, set channel",
                mic.channel
            );
        }

        let available = self.chip.i2s_units();
        ensure!(
            units.len() <= available,
            "the microphones need {} I2S units, {} has {available}",
            units.len(),
            self.chip.name()
        );
        let mut pins = HashSet::new();
        for ((bclk, ws), data) in units {
            for pin in [bclk, ws, data] {
                ensure!(pins.insert(pin), "pin {pin} is used twice");
            }
        }
        Ok(())
    }

    /// ESP-IDF settings, added to `firmware/sdkconfig.defaults`.
    pub fn sdkconfig(&self) -> String {
        let mut out = format!("CONFIG_ESPTOOLPY_FLASHSIZE_{}MB=y\n", self.flash_mb);
        if let Some(mode) = self.psram_mode {
            out += "CONFIG_SPIRAM=y\n";
            out += match mode {
                PsramMode::Quad => "CONFIG_SPIRAM_MODE_QUAD=y\n",
                PsramMode::Octal => "CONFIG_SPIRAM_MODE_OCT=y\n",
            };
            // The firmware reports missing PSRAM itself instead of failing to boot.
            out += "CONFIG_SPIRAM_IGNORE_NOTFOUND=y\n";
        }
        out
    }

    /// Rust expression of type `espear_core::board::Board`, included by the firmware.
    pub fn rust_source(&self) -> String {
        let mut out = format!(
            "{{ use espear_core::board::*; Board {{ name: {:?}, chip: Chip::{}, psram_mb: {}, mics: &[\n",
            self.name,
            self.chip.core_variant(),
            self.psram_mb
        );
        for mic in &self.mics {
            writeln!(
                out,
                "Mic {{ name: {:?}, kind: MicType::{:?}, channel: Channel::{:?}, bclk: {}, ws: {}, data: {} }},",
                mic.name, mic.kind, mic.channel, mic.bclk, mic.ws, mic.data
            )
            .expect("writing to a string cannot fail");
        }
        out + "] } }\n"
    }
}

/// Names of all board files, sorted.
pub fn names(boards: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let entries =
        fs::read_dir(boards).with_context(|| format!("cannot read {}", boards.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            if let Some(stem) = path.file_stem() {
                names.push(stem.to_string_lossy().into_owned());
            }
        }
    }
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S3: &str = "chip = 'esp32s3'\nflash = '8MB'\npsram = '8MB'\npsram_mode = 'octal'\n";
    const ESP32: &str = "chip = 'esp32'\nflash = '4MB'\npsram = 'none'\n";
    const C6: &str = "chip = 'esp32c6'\nflash = '8MB'\npsram = 'none'\n";

    fn mic(name: &str, channel: &str, bclk: u8, ws: u8, data: u8) -> String {
        format!(
            "[[mic]]\nname = '{name}'\ntype = 'inmp441'\nchannel = '{channel}'\nbclk = {bclk}\nws = {ws}\ndata = {data}\n"
        )
    }

    #[track_caller]
    fn assert_rejected(text: &str, message: &str) {
        let error = format!("{:#}", Board::parse("test", text).unwrap_err());
        assert!(error.contains(message), "unexpected message: {error}");
    }

    #[test]
    fn all_board_files_are_valid() {
        let boards = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards");
        let names = names(&boards).unwrap();
        assert!(!names.is_empty());
        for name in names {
            Board::load(&boards, &name).unwrap();
        }
    }

    #[test]
    fn impossible_psram_is_rejected() {
        assert_rejected(
            "chip = 'esp32c6'\nflash = '8MB'\npsram = '8MB'\npsram_mode = 'quad'",
            "esp32c6 does not support PSRAM",
        );
        assert_rejected(
            "chip = 'esp32'\nflash = '4MB'\npsram = '4MB'\npsram_mode = 'octal'",
            "esp32 does not support Octal PSRAM",
        );
        assert_rejected(
            "chip = 'esp32'\nflash = '4MB'\npsram = '16MB'\npsram_mode = 'quad'",
            "does not support 16 MB",
        );
        assert_rejected(
            "chip = 'esp32s3'\nflash = '8MB'\npsram = '8MB'",
            "psram_mode is missing",
        );
    }

    #[test]
    fn typos_are_rejected() {
        assert_rejected(&S3.replace("8MB", "8"), "expected a size");
        assert_rejected(&S3.replace("8MB", "7MB"), "7 MB is not possible");
        assert_rejected(&format!("{S3}psramm = 1"), "unknown field");
        assert!(Board::load(Path::new("."), "../Cargo").is_err());
    }

    #[test]
    fn unusable_pins_are_rejected() {
        let one =
            |board: &str, bclk, ws, data| board.to_owned() + &mic("m", "left", bclk, ws, data);
        assert_rejected(&one(ESP32, 6, 25, 33), "bclk pin 6 is used by the flash");
        assert_rejected(&one(ESP32, 34, 25, 33), "bclk pin 34 is input only");
        assert_rejected(&one(ESP32, 26, 1, 33), "ws pin 1 is used by the console");
        assert_rejected(&one(S3, 4, 5, 35), "data pin 35 is used by the PSRAM");
        assert_rejected(&one(C6, 4, 5, 31), "data pin 31 does not exist");
        assert_rejected(&one(C6, 4, 4, 5), "pin 4 is used twice");
        Board::parse("test", &one(ESP32, 26, 25, 34)).unwrap();
    }

    #[test]
    fn microphones_share_i2s_units() {
        let left = mic("mic0", "left", 4, 5, 6);
        let right = mic("mic1", "right", 4, 5, 6);
        let other = mic("mic2", "left", 18, 19, 20);
        Board::parse("test", &format!("{C6}{left}{right}")).unwrap();
        Board::parse("test", &format!("{S3}{left}{right}{other}")).unwrap();
        assert_rejected(&format!("{C6}{left}{other}"), "need 2 I2S units");
        assert_rejected(
            &format!("{C6}{left}{}", mic("mic1", "left", 4, 5, 6)),
            "Left channel of this data pin is already taken",
        );
        assert_rejected(
            &format!("{C6}{left}{}", mic("mic1", "right", 4, 5, 7)),
            "must share the data pin",
        );
        assert_rejected(&format!("{C6}{left}{left}"), "are called mic0");
    }

    #[test]
    fn every_microphone_type_reaches_the_firmware() {
        for (name, variant) in [("inmp441", "Inmp441"), ("ics43434", "Ics43434")] {
            let mic = mic("mic0", "left", 26, 25, 33).replace("inmp441", name);
            let board = Board::parse("test", &format!("{ESP32}{mic}")).unwrap();
            let expected = format!("kind: MicType::{variant},");
            assert!(board.rust_source().contains(&expected), "{name}");
        }
    }

    #[test]
    fn sdkconfig_follows_the_board() {
        assert_eq!(
            Board::parse("test", ESP32).unwrap().sdkconfig(),
            "CONFIG_ESPTOOLPY_FLASHSIZE_4MB=y\n"
        );
        let s3 = Board::parse("test", S3).unwrap().sdkconfig();
        assert!(s3.contains("CONFIG_SPIRAM=y\nCONFIG_SPIRAM_MODE_OCT=y\n"));
    }
}
