//! The running device, shared by console and web server.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use anyhow::Result;
use esp_idf_svc::sys;
use espear_core::{
    reconnect::State,
    settings::{Setting, Settings, RTSP_PASSWORD, WEB_LIVE, WEB_PASSWORD},
    web::Sessions,
};
use rtsp_server::ServerHandle;

use crate::{
    live::Live,
    microphone::Microphone,
    rtsp, say,
    storage::Storage,
    wifi::{self, AccessPoint, Wifi},
};

/// Lets the web server send its answer first.
const ACTION_DELAY: Duration = Duration::from_millis(500);
pub const LIVE_OFF: &str = "Listening in the browser is switched off";
const ACTION_STACK: usize = 4 * 1024;

pub struct Device {
    storage: Mutex<Storage>,
    wifi: Mutex<Wifi>,
    pub mic: Microphone,
    pub live: Arc<Live>,
    /// `None` if the server could not start
    pub rtsp: Option<ServerHandle>,
    sessions: Mutex<Sessions>,
}

impl Device {
    pub fn new(
        storage: Storage,
        wifi: Wifi,
        mic: Microphone,
        live: Arc<Live>,
        rtsp: Option<ServerHandle>,
    ) -> Self {
        Self {
            storage: Mutex::new(storage),
            wifi: Mutex::new(wifi),
            mic,
            live,
            rtsp,
            sessions: Mutex::default(),
        }
    }

    pub fn with_settings<T>(&self, read: impl FnOnce(&Settings) -> T) -> T {
        read(lock(&self.storage).settings())
    }

    /// Stores the value and applies it if it takes effect at once.
    pub fn set(&self, setting: &'static Setting, value: &str) -> Result<()> {
        let mut storage = lock(&self.storage);
        storage.set(setting, value)?;
        let settings = storage.settings();
        if setting.group() == "mic0" {
            self.mic.update(settings.mic0());
        }
        if *setting == RTSP_PASSWORD {
            if let Some(server) = &self.rtsp {
                server.set_password(rtsp::password(&settings.rtsp()));
            }
        }
        if *setting == WEB_PASSWORD {
            self.sessions().clear();
            self.live.stop("The password was changed");
        }
        if *setting == WEB_LIVE && !settings.live() {
            self.live.stop(LIVE_OFF);
        }
        Ok(())
    }

    pub fn wifi(&self) -> MutexGuard<'_, Wifi> {
        lock(&self.wifi)
    }

    pub fn sessions(&self) -> MutexGuard<'_, Sessions> {
        lock(&self.sessions)
    }

    /// Returns false if no network is set.
    pub fn wifi_connect(&self) -> Result<bool> {
        let config = self.with_settings(Settings::wifi);
        self.wifi().connect(config.as_ref())?;
        Ok(config.is_some())
    }

    pub fn wifi_scan(&self) -> Result<Vec<AccessPoint>> {
        let wifi = self.wifi();
        if wifi.state() == State::Online {
            // Takes seconds, the web server must not wait for it.
            drop(wifi);
            return Ok(wifi::scan()?);
        }
        wifi.scan_offline()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs something that interrupts the network a moment later.
pub fn soon(action: impl FnOnce() + Send + 'static) -> Result<()> {
    crate::with_thread_name(c"action", 5, || {
        thread::Builder::new().stack_size(ACTION_STACK).spawn(|| {
            thread::sleep(ACTION_DELAY);
            action();
        })
    })??;
    Ok(())
}

pub fn restart() -> ! {
    say!("Restarting");
    // SAFETY: never returns, ESP-IDF shuts down the Wi-Fi first.
    unsafe { sys::esp_restart() }
}
