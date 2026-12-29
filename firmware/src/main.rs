use std::{sync::Arc, thread, time::Duration};

use anyhow::{Context, Result};
use esp_idf_svc::{hal::peripherals::Peripherals, sys};
use espear_firmware::{
    console::Console,
    device::Device,
    internal_ram,
    live::Live,
    microphone::{Inmp441, Microphone},
    psram_size, rtsp,
    storage::Storage,
    terminal, web,
    wifi::Wifi,
    with_thread_name, BOARD,
};

const CONSOLE_STACK: usize = 6 * 1024;
const CONSOLE_PRIORITY: u8 = 5;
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
    let settings = storage.settings();
    let sample_rate = settings.sample_rate();
    let (stream, input) = rtsp::stream(sample_rate, &settings.rtsp());
    let driver = Inmp441::new(peripherals.i2s0, mic, sample_rate)?;
    let path = format!("/{}", mic.name);
    let live = Arc::new(Live::new(sample_rate));
    let browser = Arc::clone(&live);
    let mic = Microphone::start(mic.name, driver, settings.mic0(), move |samples| {
        input.write(samples);
        browser.write(samples);
    })?;
    let wifi = Wifi::start(peripherals.modem, config.as_ref())?;
    // A wrong setting must not keep the console from starting.
    let rtsp = rtsp::start(&path, stream, &storage.settings().rtsp())
        .inspect_err(|error| log::error!("RTSP: cannot start: {error:#}"))
        .ok();
    if config.is_none() {
        log::warn!("No Wi-Fi set, enter: set wifi.ssid <name>, set wifi.password, wifi connect");
    }
    let device = Arc::new(Device::new(storage, wifi, mic, live, rtsp));
    // Runs until the variable goes out of scope, which never happens.
    let _web = web::start(&device)
        .inspect_err(|error| log::error!("Web server: cannot start: {error:#}"))
        .ok();
    with_thread_name(c"console", CONSOLE_PRIORITY, || {
        thread::Builder::new()
            .stack_size(CONSOLE_STACK)
            .spawn(|| Console(device).run())
    })??;
    log::info!("{}", internal_ram());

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
