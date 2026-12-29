use std::{thread, time::Duration};

use esp_idf_svc::{log::EspLogger, sys};
use espear_firmware::{internal_ram, psram_size, BOARD};

const REPORT_INTERVAL: Duration = Duration::from_secs(10);

fn main() {
    sys::link_patches();
    EspLogger::initialize_default();

    log::info!(
        "ESPear {} on board {} ({:?})",
        env!("CARGO_PKG_VERSION"),
        BOARD.name,
        BOARD.chip
    );
    for mic in BOARD.mics {
        log::info!("{mic:?}");
    }
    match BOARD.check_psram(psram_size()) {
        Ok(()) => log::info!("PSRAM: {} MB usable", BOARD.usable_psram() >> 20),
        Err(mismatch) => log::warn!("PSRAM: {mismatch}"),
    }

    // The emulator run in CI waits for this line.
    log::info!("ESPear ready");

    loop {
        let memory = internal_ram();
        if memory.meets_target() {
            log::info!("{memory}");
        } else {
            log::warn!("{memory}, below target");
        }
        thread::sleep(REPORT_INTERVAL);
    }
}
