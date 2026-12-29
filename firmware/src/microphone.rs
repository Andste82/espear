//! Reads the microphone in its own thread, which is the only place that does.

use std::{
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use anyhow::Result;
use esp_idf_svc::hal::{
    delay::TickType,
    gpio::AnyIOPin,
    i2s::{config, I2s, I2sDriver, I2sRx},
    task::thread::ThreadSpawnConfiguration,
};
use espear_core::{
    audio::{Level, MicDriver, MicError, MicSettings, Processing},
    board::{Channel, Mic},
};

/// The chip collects this much while the thread is busy.
const BUFFER_MS: u32 = 40;
/// Processed at once
const BLOCK_MS: u32 = 10;
const READ_TIMEOUT: TickType = TickType::new_millis(1000);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const STACK: usize = 4 * 1024;
/// Above console and web server, below the Wi-Fi
const PRIORITY: u8 = 15;

pub struct Microphone {
    name: &'static str,
    shared: Arc<Shared>,
}

struct Shared {
    /// Set until the thread has taken them over
    new_settings: Mutex<Option<MicSettings>>,
    level: Mutex<Level>,
}

impl Microphone {
    pub fn start(
        name: &'static str,
        driver: impl MicDriver + 'static,
        settings: MicSettings,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            new_settings: Mutex::new(None),
            level: Mutex::default(),
        });
        let target = Arc::clone(&shared);
        let normal = ThreadSpawnConfiguration::default();
        ThreadSpawnConfiguration {
            name: Some(c"audio"),
            priority: PRIORITY,
            ..Default::default()
        }
        .set()?;
        let thread = thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || record(name, driver, settings, &target));
        normal.set()?;
        thread?;
        Ok(Self { name, shared })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Takes effect at once.
    pub fn update(&self, settings: MicSettings) {
        *lock(&self.shared.new_settings) = Some(settings);
    }

    /// Level since the last call
    pub fn take_level(&self) -> Level {
        mem::take(&mut *lock(&self.shared.level))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(name: &str, mut driver: impl MicDriver, settings: MicSettings, shared: &Shared) {
    let sample_rate = driver.sample_rate();
    let block = (sample_rate * BLOCK_MS / 1000) as usize;
    let mut raw = vec![0; block];
    let mut finished = vec![0; block];
    let mut processing = Processing::new(sample_rate, settings);
    loop {
        let count = match driver.read(&mut raw) {
            Ok(count) => count,
            Err(error) => {
                log::error!("{name}: {error}");
                thread::sleep(RETRY_DELAY);
                continue;
            }
        };
        if let Some(settings) = lock(&shared.new_settings).take() {
            processing.update(settings);
        }
        let (raw, finished) = (&raw[..count], &mut finished[..count]);
        processing.process(raw, finished);
        lock(&shared.level).add(raw, finished);
    }
}

/// INMP441: 24 bits at the upper end of a 32-bit slot, standard I2S
pub struct Inmp441 {
    i2s: I2sDriver<'static, I2sRx>,
    sample_rate: u32,
}

impl Inmp441 {
    pub fn new(i2s: impl I2s + 'static, mic: &Mic, sample_rate: u32) -> Result<Self> {
        let buffers = config::Config::default()
            .dma_buffer_count(BUFFER_MS / BLOCK_MS)
            .frames_per_buffer(sample_rate * BLOCK_MS / 1000);
        let slot = match mic.channel {
            Channel::Left => config::StdSlotMask::Left,
            Channel::Right => config::StdSlotMask::Right,
        };
        let config = config::StdConfig::new(
            buffers,
            config::StdClkConfig::from_sample_rate_hz(sample_rate),
            config::StdSlotConfig::philips_slot_default(
                config::DataBitWidth::Bits32,
                config::SlotMode::Mono,
            )
            .slot_mode_mask(config::SlotMode::Mono, slot),
            config::StdGpioConfig::default(),
        );
        // SAFETY: nothing else uses the microphone pins, xtask checks them for conflicts.
        let (bclk, data, ws) = unsafe {
            (
                AnyIOPin::steal(mic.bclk),
                AnyIOPin::steal(mic.data),
                AnyIOPin::steal(mic.ws),
            )
        };
        let mut i2s = I2sDriver::new_std_rx(i2s, &config, bclk, data, AnyIOPin::none(), ws)?;
        i2s.rx_enable()?;
        Ok(Self { i2s, sample_rate })
    }
}

impl MicDriver for Inmp441 {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn read(&mut self, samples: &mut [i32]) -> Result<usize, MicError> {
        // SAFETY: i32 has no padding and accepts every byte pattern.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast(), size_of_val(samples))
        };
        let count = self
            .i2s
            .read(bytes, READ_TIMEOUT.0)
            .map_err(|error| MicError(format!("cannot read the microphone: {error}")))?;
        Ok(count / size_of::<i32>())
    }
}
