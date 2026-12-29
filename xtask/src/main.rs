//! Builds, flashes and emulates the firmware for a board from `boards/`.

mod board;
mod chip;
mod listener;

use std::{
    env, fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use serde::Deserialize;
use serde_json::json;

use crate::{board::Board, chip::Chip};

#[derive(Parser)]
#[command(name = "cargo xtask", about = "Builds and flashes ESPear")]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Check all board files
    Check,
    /// Build the firmware
    Build(BoardArg),
    /// Run clippy on the firmware, warnings are errors
    Clippy(BoardArg),
    /// Build, flash and open the serial console
    Flash {
        #[command(flatten)]
        board: BoardArg,
        /// Serial port, for example /dev/ttyUSB0
        #[arg(long)]
        port: Option<String>,
    },
    /// Build and run in the emulator esp-emu
    Emulate {
        #[command(flatten)]
        board: BoardArg,
        /// Succeed as soon as the console shows this text, fail if it never does
        #[arg(long, requires = "timeout")]
        exit_on: Option<String>,
        /// Stop after this time, for example 60s
        #[arg(long)]
        timeout: Option<String>,
        /// More options for esp-emu
        #[arg(last = true)]
        extra: Vec<String>,
    },
    /// Measure a test tone at the microphone in the emulator, enter the Wi-Fi on
    /// the console, restart, and check stream and web interface once the device is online on
    /// its own
    EmulatorTest(BoardArg),
    /// Build the files for flashing in the browser, see tools/flasher-site.py
    FlasherImage(BoardArg),
}

#[derive(Args)]
struct BoardArg {
    /// Name of a file in boards/, without .toml
    #[arg(long)]
    board: String,
    /// Use the RAM measurement instead of the firmware, needs wifi-credentials.json
    #[arg(long)]
    ram_check: bool,
}

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask has no parent directory")?;
    let boards = root.join("boards");
    let load = |arg: &BoardArg| -> Result<Firmware> {
        Ok(Firmware {
            root,
            board: Board::load(&boards, &arg.board)?,
            ram_check: arg.ram_check,
        })
    };

    match Cli::parse().task {
        Task::Check => {
            for name in board::names(&boards)? {
                Board::load(&boards, &name)?;
                println!("{name}: ok");
            }
            Ok(())
        }
        Task::Build(board) => {
            let elf = load(&board)?.build()?;
            println!("{}", elf.display());
            Ok(())
        }
        Task::Clippy(board) => load(&board)?.cargo("clippy", &["--", "-D", "warnings"], None),
        Task::Flash { board, port } => load(&board)?.flash(port.as_deref()),
        Task::Emulate {
            board,
            exit_on,
            timeout,
            extra,
        } => load(&board)?.emulate(exit_on.as_deref(), timeout.as_deref(), &extra),
        Task::EmulatorTest(board) => load(&board)?.emulator_test(),
        Task::FlasherImage(board) => load(&board)?.flasher_image(),
    }
}

/// Access point of esp-emu
const EMULATOR_WIFI: (&str, &str) = ("myssid", "mypassword");

/// What the console shows, and what the test then types. Every step waits for
/// the one before. esp-emu repeats this after a restart, so the first text must
/// only appear without a Wi-Fi.
const EMULATOR_TEST: [(&str, &str); 5] = [
    ("No Wi-Fi set", "mic level\\r"),
    // Test tone of -20 dB plus the default gain of 15 dB. The space ends `mic level`.
    ("dB, peak  -5 dB", " set wifi.ssid myssid\\r"),
    ("wifi.ssid = myssid", "set wifi.password\\r"),
    ("New value", "mypassword\\r"),
    ("wifi.password = (hidden)", "reboot\\r"),
];

/// Usually needs less than 30 seconds.
const EMULATOR_TEST_TIME: Duration = Duration::from_secs(90);

/// Offsets from `firmware/partitions.csv`
const SETTINGS_OFFSET: usize = 0x9000;
const APP_OFFSET: usize = 0x10000;

struct Firmware<'a> {
    root: &'a Path,
    board: Board,
    ram_check: bool,
}

impl Firmware<'_> {
    /// Every board has its own directory, so switching boards does not rebuild ESP-IDF.
    fn target_dir(&self) -> PathBuf {
        self.root.join("target/boards").join(&self.board.name)
    }

    fn output_dir(&self) -> PathBuf {
        self.target_dir()
            .join(self.board.chip.target())
            .join("release")
    }

    fn cargo(&self, subcommand: &str, extra: &[&str], wifi: Option<(&str, &str)>) -> Result<()> {
        ensure!(
            env::var_os("IDF_PATH").is_some(),
            "ESP-IDF is not active, use the dev container or run its export script first"
        );
        let target_dir = self.target_dir();
        fs::create_dir_all(&target_dir)?;
        let board_rs = target_dir.join("board.rs");
        let board_sdkconfig = target_dir.join("sdkconfig.board");
        write_if_changed(&board_rs, &self.board.rust_source())?;
        write_if_changed(&board_sdkconfig, &self.board.sdkconfig())?;

        let mut sdkconfigs = self
            .root
            .join("firmware/sdkconfig.defaults")
            .into_os_string();
        sdkconfigs.push(";");
        sdkconfigs.push(&board_sdkconfig);

        let chip = self.board.chip;
        let mut command = Command::new("rustup");
        command
            .args(["run", chip.toolchain(), "cargo", subcommand])
            .args(["--package", "espear-firmware", "--release"])
            .args(["--target", chip.target()])
            .arg("--target-dir")
            .arg(&target_dir)
            .arg("-Zbuild-std=std,panic_abort")
            .args(extra)
            .current_dir(self.root)
            .env("MCU", chip.name())
            .env("ESPEAR_BOARD_RS", &board_rs)
            .env("ESP_IDF_SDKCONFIG_DEFAULTS", sdkconfigs)
            .env("ESP_IDF_SYS_ROOT_CRATE", "espear-firmware")
            .env("ESP_IDF_TOOLS_INSTALL_DIR", "fromenv")
            .env("CARGO_WORKSPACE_DIR", self.root);
        if let Some((ssid, password)) = wifi {
            command
                .env("ESPEAR_WIFI_SSID", ssid)
                .env("ESPEAR_WIFI_PASSWORD", password);
        }
        run(&mut command)
    }

    /// Builds for a real board.
    fn build(&self) -> Result<PathBuf> {
        if self.ram_check {
            let wifi = WifiCredentials::load(&self.root.join("wifi-credentials.json"))?;
            self.build_with((&wifi.ssid, &wifi.password))
        } else {
            self.build_with(EMULATOR_WIFI)
        }
    }

    /// The credentials only matter for the RAM check.
    fn build_with(&self, wifi: (&str, &str)) -> Result<PathBuf> {
        let (program, wifi) = if self.ram_check {
            ("ram-check", Some(wifi))
        } else {
            ("espear", None)
        };
        self.cargo("build", &["--bin", program], wifi)?;
        Ok(self.output_dir().join(program))
    }

    /// espflash with chip, flash size and the bootloader of this build
    fn espflash(&self, subcommand: &str) -> Command {
        let output = self.output_dir();
        let mut command = Command::new("espflash");
        command
            .args([subcommand, "--skip-update-check"])
            .args(["--chip", self.board.chip.name()])
            .args(["--flash-size", &format!("{}mb", self.board.flash_mb)])
            .arg("--bootloader")
            .arg(output.join("bootloader.bin"))
            .arg("--partition-table")
            .arg(self.root.join("firmware/partitions.csv"));
        command
    }

    fn flash(&self, port: Option<&str>) -> Result<()> {
        let elf = self.build()?;
        let mut command = self.espflash("flash");
        if let Some(port) = port {
            command.args(["--port", port]);
        }
        run(command.arg("--monitor").arg(elf))
    }

    /// Builds, and returns the path of an image of the whole flash.
    fn image(&self) -> Result<PathBuf> {
        let elf = self.build_with(EMULATOR_WIFI)?;
        let image = self.target_dir().join("flash.bin");
        run(self
            .espflash("save-image")
            .arg("--merge")
            .arg(elf)
            .arg(&image))?;
        Ok(image)
    }

    /// Writes the image in two parts and a description to `target/flasher`.
    /// The settings lie between the parts, so flashing keeps them.
    fn flasher_image(&self) -> Result<()> {
        ensure!(!self.ram_check, "the RAM check contains Wi-Fi credentials");
        let image = fs::read(self.image()?)?;
        ensure!(image.len() > APP_OFFSET, "the image contains no app");
        let output = self.root.join("target/flasher");
        fs::create_dir_all(&output)?;

        let name = &self.board.name;
        let mut parts = Vec::new();
        for (part, offset, data) in [
            ("boot", 0, &image[..SETTINGS_OFFSET]),
            ("app", APP_OFFSET, &image[APP_OFFSET..]),
        ] {
            let file = format!("{name}-{part}.bin");
            let data = without_empty_end(data);
            ensure!(!data.is_empty(), "{file} is empty");
            fs::write(output.join(&file), data)?;
            println!("{file}: {} KB at {offset:#x}", data.len() / 1024);
            parts.push(json!({ "file": file, "offset": offset }));
        }
        let description = json!({
            "board": name,
            "chip": self.board.chip.esptool_name(),
            "flash_mb": self.board.flash_mb,
            "psram_mb": self.board.psram_mb,
            "mics": self.board.mics,
            "parts": parts,
        });
        fs::write(
            output.join(format!("{name}.json")),
            serde_json::to_string_pretty(&description)?,
        )?;
        Ok(())
    }

    /// Builds, and returns the emulator with the finished image.
    fn emulator(&self) -> Result<Command> {
        let image = self.image()?;
        let mut command = Command::new("esp-emu");
        command
            .args(["--chip", self.board.chip.name()])
            .arg("--firmware")
            .arg(&image);
        if self.board.psram_mb > 0 {
            command.args(["--psram-size", &format!("{}M", self.board.psram_mb)]);
        }
        Ok(command)
    }

    fn emulator_test(&self) -> Result<()> {
        ensure!(!self.ram_check, "the RAM check has no console");
        let tone = self.target_dir().join("tone.wav");
        fs::create_dir_all(self.target_dir())?;
        fs::write(&tone, test_tone())?;

        let mut command = self.emulator()?;
        command.arg("--i2s-wav-in").arg(&tone);
        command.args(["--timeout", &format!("{}s", EMULATOR_TEST_TIME.as_secs())]);
        // Makes stream and web interface of the device available on this computer.
        let [stream, web] = free_addresses()?;
        let forward = format!("user,hostfwd=tcp:{stream}-:8554,hostfwd=tcp:{web}-:80");
        command.args(["--net", &forward]);
        for (shown, typed) in EMULATOR_TEST {
            command.args(["--inject-on", shown, "--inject", typed]);
        }
        if self.board.chip == Chip::Esp32 {
            // Its bootloader uses I2S for random numbers. The emulator then
            // expects the tone in that format and refuses it.
            command.args(["--skip-rom", "--skip-bootloader"]);
        }
        let mut emulator = command.spawn().context("cannot start esp-emu")?;
        let result = self
            .play_test_tone(stream, &mut emulator)
            .and_then(|()| check_web_interface(web));
        // Fails if it has already ended.
        let _ = emulator.kill();
        emulator.wait()?;
        println!();
        result
    }

    /// The device can only be reached after the restart, because the test never
    /// enters `wifi connect`.
    fn play_test_tone(&self, address: SocketAddr, emulator: &mut Child) -> Result<()> {
        const PACKETS: usize = 100;
        let samples = loop {
            match listener::listen(address, "/mic0", PACKETS) {
                Ok(samples) => break samples,
                Err(error) => ensure!(
                    emulator.try_wait()?.is_none(),
                    "cannot play the stream: {error:#}"
                ),
            }
            thread::sleep(Duration::from_secs(1));
        };
        ensure!(
            samples.len() == PACKETS * 480,
            "expected packets of 10 ms at 48 kHz"
        );
        check_test_tone("stream", &samples)
    }

    fn emulate(
        &self,
        exit_on: Option<&str>,
        timeout: Option<&str>,
        extra: &[String],
    ) -> Result<()> {
        let mut command = self.emulator()?;
        if let Some(timeout) = timeout {
            command.args(["--timeout", timeout]);
        }
        command.args(extra);
        match exit_on {
            Some(text) => run_until(command.args(["--exit-on", text]), text),
            None => run(&mut command),
        }
    }
}

/// Cuts off erased flash, in whole sectors.
fn without_empty_end(data: &[u8]) -> &[u8] {
    const SECTOR: usize = 4096;
    let used = data.iter().rposition(|&byte| byte != 0xff);
    let len = used.map_or(0, |last| (last + 1).next_multiple_of(SECTOR));
    &data[..len.min(data.len())]
}

/// Two addresses of this computer that are not in use at the moment
fn free_addresses() -> io::Result<[SocketAddr; 2]> {
    let bind = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
    // Both open at the same time, so they differ.
    let sockets = [bind()?, bind()?];
    Ok([sockets[0].local_addr()?, sockets[1].local_addr()?])
}

fn check_test_tone(source: &str, samples: &[i16]) -> Result<()> {
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    println!(
        "\n{source}: received {} samples, peak {peak}",
        samples.len()
    );
    // -5 dB, see `EMULATOR_TEST`
    ensure!(
        (18_200..18_700).contains(&peak),
        "{source}: the tone has the wrong level"
    );
    Ok(())
}

fn check_web_interface(address: SocketAddr) -> Result<()> {
    for (path, expected) in [
        ("/", "Content-Encoding: gzip"),
        ("/api/status", r#""path":"/mic0""#),
        ("/api/settings", r#""name":"mic0.gain""#),
    ] {
        let mut stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n")?;
        // The device keeps the connection open, so there is no end to wait for.
        let mut answer = Vec::new();
        while !String::from_utf8_lossy(&answer).contains(expected) {
            let mut buffer = [0; 4096];
            let len = stream.read(&mut buffer).unwrap_or(0);
            ensure!(len > 0, "{path} does not contain {expected}");
            answer.extend_from_slice(&buffer[..len]);
        }
        println!("web interface: {path} works");
    }
    check_test_tone("live audio", &listener::listen_live(address, 24_000)?)
}

/// WAV file in the format of the microphone: 1 kHz with a peak of -20 dB,
/// 48 kHz, 32 bits, on the left channel like the microphones in `boards/`
fn test_tone() -> Vec<u8> {
    const RATE: u32 = 48_000;
    const SECONDS: u32 = 60;
    /// Of both channels
    const BYTES: u32 = 8;
    let len = RATE * SECONDS * BYTES;
    let mut wav = Vec::with_capacity(44 + len as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + len).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    // Uncompressed, two channels
    wav.extend([1, 0, 2, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * BYTES).to_le_bytes());
    // Bytes of both channels, bits of one
    wav.extend([8, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend(len.to_le_bytes());
    for n in 0..RATE * SECONDS {
        let phase = std::f64::consts::TAU * f64::from(n % 48) / 48.0;
        let left = (phase.sin() * 0.1 * f64::from(i32::MAX)) as i32;
        wav.extend(left.to_le_bytes());
        wav.extend(0_i32.to_le_bytes());
    }
    wav
}

/// `wifi-credentials.json`, ignored by git
#[derive(Deserialize)]
struct WifiCredentials {
    #[serde(rename = "SSID")]
    ssid: String,
    #[serde(rename = "Password")]
    password: String,
}

impl WifiCredentials {
    fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| {
            format!(
                "cannot read {}, it needs {{\"SSID\": \"...\", \"Password\": \"...\"}}",
                path.display()
            )
        })?;
        serde_json::from_str(&text).with_context(|| format!("problem in {}", path.display()))
    }
}

/// Keeps the time stamp of unchanged files, so cargo does not rebuild.
fn write_if_changed(path: &Path, content: &str) -> Result<()> {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    fs::write(path, content).with_context(|| format!("cannot write {}", path.display()))
}

fn run(command: &mut Command) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .status()
        .with_context(|| format!("cannot start {program}, is it installed?"))?;
    ensure!(status.success(), "{program} failed: {status}");
    Ok(())
}

/// Runs the emulator and fails if its output never contains `text`. The exit
/// code does not tell, because esp-emu also reports success after a timeout.
fn run_until(command: &mut Command, text: &str) -> Result<()> {
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start esp-emu, is it installed?")?;
    let output = child.stdout.take().context("esp-emu has no output")?;
    let found = copy_and_search(output, io::stdout().lock(), text)?;
    let status = child.wait()?;
    ensure!(status.success(), "esp-emu failed: {status}");
    ensure!(found, "the console never showed {text:?}");
    Ok(())
}

/// Copies everything and tells whether `text` was in it.
fn copy_and_search(mut from: impl Read, mut to: impl Write, text: &str) -> io::Result<bool> {
    let text = text.as_bytes();
    let mut found = text.is_empty();
    let mut buffer = [0; 4096];
    // Unsearched end of the previous chunk, the text may continue in the next one.
    let mut tail = Vec::new();
    loop {
        let len = from.read(&mut buffer)?;
        if len == 0 {
            return Ok(found);
        }
        to.write_all(&buffer[..len])?;
        to.flush()?;
        if !found {
            tail.extend_from_slice(&buffer[..len]);
            found = tail.windows(text.len()).any(|window| window == text);
            let keep = tail.len().min(text.len() - 1);
            tail.drain(..tail.len() - keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_found_across_chunks() {
        let output = b"boot: ESPear ".chain(&b"ready\n"[..]);
        let mut copy = Vec::new();
        assert!(copy_and_search(output, &mut copy, "ESPear ready").unwrap());
        assert_eq!(copy, b"boot: ESPear ready\n");
    }

    #[test]
    fn empty_end_is_cut_off() {
        let mut data = vec![0xff; 3 * 4096];
        assert!(without_empty_end(&data).is_empty());
        data[4096] = 0;
        assert_eq!(without_empty_end(&data).len(), 2 * 4096);
        data[3 * 4096 - 1] = 0;
        assert_eq!(without_empty_end(&data).len(), 3 * 4096);
    }

    #[test]
    fn offsets_match_the_partition_table() {
        let table = include_str!("../../firmware/partitions.csv");
        let offset = |name: &str| {
            let line = table.lines().find(|line| line.starts_with(name)).unwrap();
            let offset = line.split(',').nth(3).unwrap().trim();
            usize::from_str_radix(offset.strip_prefix("0x").unwrap(), 16).unwrap()
        };
        assert_eq!(offset("nvs,"), SETTINGS_OFFSET);
        assert_eq!(offset("factory,"), APP_OFFSET);
    }

    #[test]
    fn missing_text_is_noticed() {
        assert!(!copy_and_search(&b"ESPear read"[..], io::sink(), "ESPear ready").unwrap());
    }
}
