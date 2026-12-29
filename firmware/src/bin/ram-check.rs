//! Measures the RAM budget of `docs/plan.md`: Wi-Fi, web server, I2S and all
//! audio buffers at once, with two RTSP listeners and one browser.
//! `tools/ram-check-load.py` plays the listeners.

use std::{
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use esp_idf_svc::{
    hal::{
        gpio::AnyIOPin,
        i2s::{config, I2sDriver, I2sRx},
        modem::Modem,
        peripherals::Peripherals,
    },
    http::{
        server::{ws::EspHttpWsDetachedSender, Configuration as HttpConfig, EspHttpServer},
        Method,
    },
    io::Write as _,
    log::EspLogger,
    nvs::EspDefaultNvsPartition,
    sys::{self, esp, EspError},
    ws::FrameType,
};
use espear_core::settings::{Settings, WIFI_PASSWORD, WIFI_SSID};
use espear_firmware::{internal_ram, wifi::Wifi, BOARD};
use rtsp_server::{AudioFormat, AudioInput, RtspServer, ServerConfig, ServerHandle, Stream};

const SAMPLE_RATE: usize = 48_000;
const SAMPLES_PER_MS: usize = SAMPLE_RATE / 1000;

// Sizes from the RAM budget of the plan.
const RTSP_BUFFER_MS: usize = 200;
const LIVE_BUFFER_MS: usize = 100;
const I2S_BUFFER_MS: usize = 40;
const RTSP_CLIENTS: usize = 2;
const WEB_STACK: usize = 8 * 1024;
const CONSOLE_STACK: usize = 4 * 1024;
const CONSOLE_LINE: usize = 1024;
const SETTINGS: usize = 5 * 1024;
const AUDIO_STACK: usize = 4 * 1024;
/// Not in the plan: sending live audio must not block the audio thread.
const LIVE_STACK: usize = 4 * 1024;

const PACKET_MS: usize = 10;
const PACKET: usize = PACKET_MS * SAMPLES_PER_MS;
const REPORT_INTERVAL: Duration = Duration::from_secs(5);
/// How long all listeners have to stream at the same time.
const LOAD_TIME: Duration = Duration::from_secs(60);

static LIVE_AUDIO: Ring<{ LIVE_BUFFER_MS * SAMPLES_PER_MS }> = Ring::new();
static BROWSER: Mutex<Option<EspHttpWsDetachedSender>> = Mutex::new(None);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static LOST_SAMPLES: AtomicUsize = AtomicUsize::new(0);

static AUDIO_RESERVE: AtomicU32 = AtomicU32::new(u32::MAX);
static WEB_RESERVE: AtomicU32 = AtomicU32::new(u32::MAX);
static LIVE_RESERVE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Audio of the last `N` samples for any number of readers.
struct Ring<const N: usize>(Mutex<RingState<N>>);

struct RingState<const N: usize> {
    samples: [i16; N],
    written: u64,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Self(Mutex::new(RingState {
            samples: [0; N],
            written: 0,
        }))
    }

    fn end(&self) -> u64 {
        self.0.lock().unwrap().written
    }

    fn write(&self, input: &[i16]) {
        let mut state = self.0.lock().unwrap();
        for &sample in input {
            let index = (state.written % N as u64) as usize;
            state.samples[index] = sample;
            state.written += 1;
        }
    }

    /// Fills `out` from `position` on. Returns false if there is not enough yet.
    fn read(&self, position: &mut u64, out: &mut [i16]) -> bool {
        let state = self.0.lock().unwrap();
        let oldest = state.written.saturating_sub(N as u64);
        if *position < oldest {
            LOST_SAMPLES.fetch_add((oldest - *position) as usize, Relaxed);
            *position = oldest;
        }
        if state.written - *position < out.len() as u64 {
            return false;
        }
        for sample in out {
            *sample = state.samples[(*position % N as u64) as usize];
            *position += 1;
        }
        true
    }
}

fn main() -> Result<()> {
    sys::link_patches();
    EspLogger::initialize_default();
    log::info!("RAM check on board {}", BOARD.name);
    log::info!("at startup: {}", internal_ram());

    let peripherals = Peripherals::take()?;
    // The Wi-Fi keeps its calibration there.
    let _flash = EspDefaultNvsPartition::take()?;
    let _wifi = connect_wifi(peripherals.modem)?;
    log::info!("with Wi-Fi: {}", internal_ram());

    let mic = BOARD.mics.first().context("the board has no microphone")?;
    let mut i2s = {
        let channel = config::Config::default()
            .dma_buffer_count((I2S_BUFFER_MS / PACKET_MS) as u32)
            .frames_per_buffer(PACKET as u32);
        let config = config::StdConfig::new(
            channel,
            config::StdClkConfig::from_sample_rate_hz(SAMPLE_RATE as u32),
            config::StdSlotConfig::philips_slot_default(
                config::DataBitWidth::Bits32,
                config::SlotMode::Mono,
            ),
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
        I2sDriver::new_std_rx(peripherals.i2s0, &config, bclk, data, AnyIOPin::none(), ws)?
    };
    let format = AudioFormat {
        sample_rate: SAMPLE_RATE as u32,
        channels: 1,
    };
    let (stream, rtsp_input) = Stream::new()
        .packet_ms(PACKET_MS as u8)
        .buffer_ms(RTSP_BUFFER_MS as u16)
        .audio_input(format);
    let mut rtsp = RtspServer::new(ServerConfig {
        max_clients: RTSP_CLIENTS,
        ..Default::default()
    });
    rtsp.add("/mic0", stream)?;
    let rtsp = rtsp.start()?;

    i2s.rx_enable()?;
    spawn("audio", AUDIO_STACK, move || {
        read_audio(&mut i2s, &rtsp_input)
    })?;

    let _server = start_web_server()?;
    spawn("live", LIVE_STACK, send_live_audio)?;

    // Console and settings do not exist yet, only their memory is taken.
    let line = vec![0_u8; CONSOLE_LINE];
    spawn("console", CONSOLE_STACK, move || {
        let _line = line;
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    })?;
    let _settings = vec![0_u8; SETTINGS];

    log::info!("everything started: {}", internal_ram());
    log::info!("RAM check waits for listeners");
    report(&rtsp)
}

fn spawn(name: &str, stack: usize, run: impl FnOnce() + Send + 'static) -> Result<()> {
    thread::Builder::new()
        .name(name.into())
        .stack_size(stack)
        .spawn(run)
        .with_context(|| format!("cannot start thread {name}"))?;
    Ok(())
}

/// Remembers how many bytes of its stack the calling thread never used.
fn note_stack_reserve(reserve: &AtomicU32) {
    // SAFETY: a null handle stands for the calling task.
    let free = unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
    reserve.store(free, Relaxed);
}

fn connect_wifi(modem: Modem<'static>) -> Result<Wifi> {
    let ssid = option_env!("ESPEAR_WIFI_SSID").unwrap_or_default();
    let password = option_env!("ESPEAR_WIFI_PASSWORD").unwrap_or_default();
    ensure!(!ssid.is_empty(), "built without Wi-Fi credentials");
    let mut settings = Settings::default();
    settings.set(&WIFI_SSID, ssid)?;
    settings.set(&WIFI_PASSWORD, password)?;
    let wifi = Wifi::start(modem, settings.wifi().as_ref())?;
    loop {
        if let Some(ip) = wifi.ip() {
            log::info!("RAM check address: {ip}");
            return Ok(wifi);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn read_audio(i2s: &mut I2sDriver<'_, I2sRx>, rtsp: &AudioInput) {
    // On the heap, together they would take most of the stack.
    let mut raw = vec![0_u8; PACKET * 4];
    let mut pcm = vec![0_i16; PACKET];
    loop {
        match i2s.read(&mut raw, sys::TickType_t::MAX) {
            Ok(len) => {
                let samples = len / 4;
                for (out, bytes) in pcm.iter_mut().zip(raw.as_chunks::<4>().0) {
                    *out = i16::from_le_bytes([bytes[2], bytes[3]]);
                }
                rtsp.write(&pcm[..samples]);
                LIVE_AUDIO.write(&pcm[..samples]);
            }
            Err(error) => log::error!("I2S: {error}"),
        }
        note_stack_reserve(&AUDIO_RESERVE);
    }
}

fn as_bytes(pcm: &[i16]) -> &[u8] {
    // SAFETY: i16 has no padding and every byte is valid as u8.
    unsafe { std::slice::from_raw_parts(pcm.as_ptr().cast(), size_of_val(pcm)) }
}

fn start_web_server() -> Result<EspHttpServer<'static>> {
    let mut server = EspHttpServer::new(&HttpConfig {
        stack_size: WEB_STACK,
        ..Default::default()
    })?;
    server.fn_handler("/", Method::Get, |request| -> Result<()> {
        note_stack_reserve(&WEB_RESERVE);
        let text = format!("{}\n", internal_ram());
        request.into_ok_response()?.write_all(text.as_bytes())?;
        Ok(())
    })?;
    // Interrupts the Wi-Fi to test that the device comes back.
    server.fn_handler("/disconnect", Method::Get, |request| -> Result<()> {
        request.into_ok_response()?.write_all(b"disconnecting\n")?;
        // Time for the answer to arrive.
        thread::sleep(Duration::from_millis(300));
        // SAFETY: Wi-Fi is started.
        esp!(unsafe { sys::esp_wifi_disconnect() })?;
        Ok(())
    })?;
    server.ws_handler("/live", None, |socket| -> Result<(), EspError> {
        note_stack_reserve(&WEB_RESERVE);
        if socket.is_new() {
            *BROWSER.lock().unwrap() = Some(socket.create_detached_sender()?);
        } else if !socket.is_closed() {
            // Nothing is expected from the browser.
            socket.recv(&mut [0; 128])?;
        }
        Ok(())
    })?;
    Ok(server)
}

fn send_live_audio() {
    let mut pcm = [0_i16; PACKET];
    let mut position = LIVE_AUDIO.end();
    loop {
        // Taken out while sending: the web server must be able to lock it.
        let browser = BROWSER.lock().unwrap().clone();
        let Some(mut browser) = browser else {
            position = LIVE_AUDIO.end();
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        if !LIVE_AUDIO.read(&mut position, &mut pcm) {
            thread::sleep(Duration::from_millis(PACKET_MS as u64 / 2));
            continue;
        }
        if browser.is_closed()
            || browser
                .send(FrameType::Binary(false), as_bytes(&pcm))
                .is_err()
        {
            let mut current = BROWSER.lock().unwrap();
            if current
                .as_ref()
                .is_some_and(|c| c.session() == browser.session())
            {
                *current = None;
            }
        } else {
            LIVE_BYTES.fetch_add(PACKET * 2, Relaxed);
        }
        note_stack_reserve(&LIVE_RESERVE);
    }
}

fn report(rtsp: &ServerHandle) -> Result<()> {
    let mut full_load_since = None;
    let mut finished = false;
    loop {
        let start = Instant::now();
        thread::sleep(REPORT_INTERVAL);
        let rate = |bytes: &AtomicUsize| {
            bytes.swap(0, Relaxed) as u128 / start.elapsed().as_millis().max(1)
        };
        let (rtsp_clients, dropped) = rtsp
            .status()
            .next()
            .map_or((0, 0), |stream| (stream.clients, stream.dropped_packets));
        let browser = BROWSER.lock().unwrap().is_some();
        let memory = internal_ram();
        log::info!("{memory}");
        log::info!(
            "RTSP: {rtsp_clients} clients, {dropped} packets lost, browser: {}, {} KB/s, {} samples lost",
            usize::from(browser),
            rate(&LIVE_BYTES),
            LOST_SAMPLES.swap(0, Relaxed),
        );
        log::info!(
            "unused stack: audio {}, web {}, live {}",
            AUDIO_RESERVE.load(Relaxed),
            WEB_RESERVE.load(Relaxed),
            LIVE_RESERVE.load(Relaxed),
        );

        if (rtsp_clients as usize) < RTSP_CLIENTS || !browser {
            full_load_since = None;
            continue;
        }
        let since = *full_load_since.get_or_insert_with(Instant::now);
        if !finished && since.elapsed() >= LOAD_TIME {
            finished = true;
            if memory.meets_target() {
                log::info!("RAM check passed: {memory}");
            } else {
                log::warn!("RAM check failed, below target: {memory}");
            }
        }
    }
}
