use std::{thread, time::Duration};

use anyhow::{Context, Result};
use esp_idf_svc::{
    hal::{peripherals::Peripherals, task::thread::ThreadSpawnConfiguration},
    sys,
};
use espear_firmware::{
    console::Console,
    internal_ram,
    microphone::{Inmp441, Microphone},
    psram_size,
    storage::Storage,
    terminal,
    wifi::Wifi,
    BOARD,
};

const SAMPLE_RATE: u32 = 48_000;
const CONSOLE_STACK: usize = 6 * 1024;
const RAM_CHECK_INTERVAL: Duration = Duration::from_secs(10);

fn main() -> Result<()> {
    sys::link_patches();
    terminal::start()?;

    log::info!(
        "ESPear {} on board {} ({:?})",
        env!("CARGO_PKG_VERSION"),
        BOARD.name,
        BOARD.chip
    );
    match BOARD.check_psram(psram_size()) {
        Ok(()) => log::info!("PSRAM: {} MB usable", BOARD.usable_psram() >> 20),
        Err(mismatch) => log::warn!("PSRAM: {mismatch}"),
    }

    let storage = Storage::load()?;
    let config = storage.settings().wifi();
    let peripherals = Peripherals::take()?;
    let mic = BOARD.mics.first().context("the board has no microphone")?;
    let driver = Inmp441::new(peripherals.i2s0, mic, SAMPLE_RATE)?;
    let mic = Microphone::start(mic.name, driver, storage.settings().mic0())?;
    let wifi = Wifi::start(peripherals.modem, config.as_ref())?;
    if config.is_none() {
        log::warn!("No Wi-Fi set, enter: set wifi.ssid <name>, set wifi.password, wifi connect");
    }
    log::info!("{}", internal_ram());

    // The name that `mem` shows, the one of Rust does not reach ESP-IDF.
    ThreadSpawnConfiguration {
        name: Some(c"console"),
        ..Default::default()
    }
    .set()?;
    thread::Builder::new()
        .stack_size(CONSOLE_STACK)
        .spawn(|| Console { storage, wifi, mic }.run())?;

    // The emulator test waits for this line.
    log::info!("ESPear ready, enter help for all commands");

    let mut was_ok = true;
    loop {
        let memory = internal_ram();
        let ok = memory.meets_target();
        if was_ok && !ok {
            log::warn!("{memory}, below target");
        }
        was_ok = ok;
        thread::sleep(RAM_CHECK_INTERVAL);
    }
}
