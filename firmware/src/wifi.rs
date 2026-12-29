//! Keeps the device connected to the Wi-Fi, see `espear_core::reconnect`.
//!
//! Runs entirely in the event and timer tasks of ESP-IDF, without a thread.

use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use anyhow::{Context, Result};
use esp_idf_svc::{
    eventloop::{EspSubscription, EspSystemEventLoop, System},
    hal::modem::Modem,
    netif::IpEvent,
    nvs::EspDefaultNvsPartition,
    sys::{self, esp},
    timer::{EspTaskTimerService, EspTimer},
    wifi::{
        AuthMethod, ClientConfiguration, Configuration, EspWifi, ScanMethod, ScanSortMethod,
        WifiEvent,
    },
};
use espear_core::reconnect::{Action, Event, Reconnect, State};

pub struct Wifi {
    // Dropped first, so no event arrives while the driver shuts down.
    _wifi_events: EspSubscription<'static, System>,
    _ip_events: EspSubscription<'static, System>,
    connection: Arc<Connection>,
    driver: EspWifi<'static>,
}

struct Connection(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    reconnect: Reconnect,
    /// Set before the first event
    timer: Option<EspTimer<'static>>,
}

impl Wifi {
    /// Starts connecting and returns immediately. From then on the device
    /// connects again after every interruption.
    pub fn start(modem: Modem<'static>, ssid: &str, password: &str) -> Result<Self> {
        let events = EspSystemEventLoop::take()?;
        let nvs = EspDefaultNvsPartition::take()?;
        let mut driver = EspWifi::new(modem, events.clone(), Some(nvs))?;
        driver.set_configuration(&Configuration::Client(ClientConfiguration {
            ssid: ssid.try_into().ok().context("Wi-Fi name is too long")?,
            password: password
                .try_into()
                .ok()
                .context("Wi-Fi password is too long")?,
            // The weakest accepted method, WPA3 is used if available.
            auth_method: if password.is_empty() {
                AuthMethod::None
            } else {
                AuthMethod::WPA2Personal
            },
            // With several access points of the same name, take the strongest.
            scan_method: ScanMethod::CompleteScan(ScanSortMethod::Signal),
            ..Default::default()
        }))?;

        let connection = Arc::new(Connection(Mutex::default()));
        let target = Arc::downgrade(&connection);
        let timer = EspTaskTimerService::new()?.timer(move || {
            if let Some(connection) = target.upgrade() {
                connection.handle(Event::Timer);
            }
        })?;
        connection.lock().timer = Some(timer);

        let target = Arc::clone(&connection);
        let wifi_events = events.subscribe::<WifiEvent, _>(move |event| match event {
            WifiEvent::StaStarted => target.handle(Event::Started),
            WifiEvent::StaDisconnected(details) => {
                log::warn!("Wi-Fi: not connected, reason {}", details.reason());
                target.handle(Event::Disconnected);
            }
            _ => {}
        })?;
        let target = Arc::clone(&connection);
        let ip_events = events.subscribe::<IpEvent, _>(move |event| match event {
            IpEvent::DhcpIpAssigned(_) => target.handle(Event::GotIp),
            IpEvent::DhcpIpDeassigned(_) => target.handle(Event::LostIp),
            _ => {}
        })?;

        driver.start()?;
        // Power saving would delay the audio.
        // SAFETY: Wi-Fi is started.
        esp!(unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_NONE) })?;
        Ok(Self {
            _wifi_events: wifi_events,
            _ip_events: ip_events,
            connection,
            driver,
        })
    }

    pub fn state(&self) -> State {
        self.connection.lock().reconnect.state()
    }

    /// Address of the device while it is online.
    pub fn ip(&self) -> Option<Ipv4Addr> {
        if self.state() != State::Online {
            return None;
        }
        let info = self.driver.sta_netif().get_ip_info().ok()?;
        Some(info.ip)
    }
}

impl Connection {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn handle(&self, event: Event) {
        // Held until the action is done, the event and timer tasks must not mix.
        let mut inner = self.lock();
        let Inner { reconnect, timer } = &mut *inner;
        let Some(timer) = timer else {
            return;
        };
        let mut next = Some(event);
        while let Some(event) = next.take() {
            let Some(action) = reconnect.handle(event) else {
                break;
            };
            let result = match action {
                Action::Connect { timeout } => {
                    log::info!("Wi-Fi: connecting");
                    // SAFETY: fails with an error code if Wi-Fi is not started.
                    if let Err(error) = esp!(unsafe { sys::esp_wifi_connect() }) {
                        log::warn!("Wi-Fi: cannot connect: {error}");
                        next = Some(Event::Disconnected);
                    }
                    timer.after(timeout)
                }
                Action::Wait { delay } => {
                    log::info!("Wi-Fi: next attempt in {} s", delay.as_secs());
                    // Fails if there is nothing to disconnect, which is fine.
                    // SAFETY: as above.
                    unsafe { sys::esp_wifi_disconnect() };
                    timer.after(delay)
                }
                Action::AwaitIp { timeout } => {
                    log::warn!("Wi-Fi: lost the IP address");
                    timer.after(timeout)
                }
                Action::StopTimer => {
                    log::info!("Wi-Fi: online");
                    timer.cancel().map(|_| ())
                }
            };
            if let Err(error) = result {
                log::error!("Wi-Fi: timer failed: {error}");
            }
        }
    }
}
