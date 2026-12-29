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
};
use espear_core::{
    audio::{Level, MicDriver, MicError, MicSettings, Processing},
    board::{Channel, Mic, MicType},
};

use crate::with_thread_name;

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
    /// One for each `Reader`
    levels: Mutex<[Level; 2]>,
}

/// Console and web server read the level independently of each other.
#[derive(Clone, Copy)]
pub enum Reader {
    Console,
    Web,
}

impl Microphone {
    /// `output` gets the finished samples and must not wait.
    pub fn start(
        name: &'static str,
        driver: impl MicDriver + 'static,
        settings: MicSettings,
        output: impl FnMut(&[i16]) + Send + 'static,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            new_settings: Mutex::new(None),
            levels: Mutex::default(),
        });
        let target = Arc::clone(&shared);
        with_thread_name(c"audio", PRIORITY, || {
            thread::Builder::new()
                .stack_size(STACK)
                .spawn(move || record(name, driver, settings, output, &target))
        })??;
        Ok(Self { name, shared })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Takes effect at once.
    pub fn update(&self, settings: MicSettings) {
        *lock(&self.shared.new_settings) = Some(settings);
    }

    /// Level since the last call of the same reader
    pub fn take_level(&self, reader: Reader) -> Level {
        mem::take(&mut lock(&self.shared.levels)[reader as usize])
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(
    name: &str,
    mut driver: impl MicDriver,
    settings: MicSettings,
    mut output: impl FnMut(&[i16]),
    shared: &Shared,
) {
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
        let (raw, finished) = (&mut raw[..count], &mut finished[..count]);
        processing.replace_input(raw);
        processing.process(raw, finished);
        output(finished);
        let mut level = Level::default();
        level.add(raw, finished);
        for total in lock(&shared.levels).iter_mut() {
            total.merge(&level);
        }
    }
}

/// Microphones with standard I2S that send 24 bits at the upper end of a 32-bit
/// slot, which are all of `MicType` so far
pub struct I2sMic {
    i2s: I2sDriver<'static, I2sRx>,
    sample_rate: u32,
}

impl I2sMic {
    pub fn new(i2s: impl I2s + 'static, mic: &Mic, sample_rate: u32) -> Result<Self> {
        let buffers = config::Config::default()
            .dma_buffer_count(BUFFER_MS / BLOCK_MS)
            .frames_per_buffer(sample_rate * BLOCK_MS / 1000);
        let slot = match mic.channel {
            Channel::Left => config::StdSlotMask::Left,
            Channel::Right => config::StdSlotMask::Right,
        };
        let format = match mic.kind {
            MicType::Inmp441 | MicType::Ics43434 => config::StdSlotConfig::philips_slot_default(
                config::DataBitWidth::Bits32,
                config::SlotMode::Mono,
            ),
        };
        let config = config::StdConfig::new(
            buffers,
            config::StdClkConfig::from_sample_rate_hz(sample_rate),
            format.slot_mode_mask(config::SlotMode::Mono, slot),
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

impl MicDriver for I2sMic {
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
