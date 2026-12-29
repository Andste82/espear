//! Keeps the device connected to the Wi-Fi, see `espear_core::reconnect`.
//!
//! Runs entirely in the event and timer tasks of ESP-IDF, without a thread.

use std::{
    ffi::CString,
    net::Ipv4Addr,
    ptr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use esp_idf_svc::{
    eventloop::{EspSubscription, EspSystemEventLoop, System},
    hal::modem::Modem,
    handle::RawHandle,
    netif::IpEvent,
    sys::{self, esp, EspError},
    timer::{EspTaskTimerService, EspTimer},
    wifi::{
        AuthMethod, ClientConfiguration, Configuration, EspWifi, ScanMethod, ScanSortMethod,
        WifiEvent,
    },
};
use espear_core::{
    reconnect::{Action, Event, Reconnect, State},
    wifi::{Address, WifiConfig},
};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(2);

pub struct Wifi {
    // Dropped first, so no event arrives while the driver shuts down.
    _wifi_events: EspSubscription<'static, System>,
    _ip_events: EspSubscription<'static, System>,
    connection: Arc<Connection>,
    driver: EspWifi<'static>,
    /// Whether a network is set
    enabled: bool,
}

struct Connection(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    reconnect: Reconnect,
    /// Set before the first event
    timer: Option<EspTimer<'static>>,
}

/// The access point the device is connected to, or one found by a scan.
pub struct AccessPoint {
    pub ssid: String,
    /// In dBm, closer to 0 is stronger
    pub signal: i8,
    pub channel: u8,
    pub open: bool,
}

impl Wifi {
    /// Starts connecting and returns immediately. From then on the device
    /// connects again after every interruption. Without a network it only
    /// starts the Wi-Fi, which is enough for `scan`.
    pub fn start(modem: Modem<'static>, config: Option<&WifiConfig>) -> Result<Self> {
        let events = EspSystemEventLoop::take()?;
        // Without flash storage: the settings already have the credentials.
        let mut driver = EspWifi::new(modem, events.clone(), None)?;
        configure(&mut driver, config)?;

        let connection = Arc::new(Connection(Mutex::default()));
        let target = Arc::downgrade(&connection);
        let timer = EspTaskTimerService::new()?.timer(move || {
            if let Some(connection) = target.upgrade() {
                connection.handle(Event::Timer);
            }
        })?;
        connection.lock().timer = Some(timer);

        let target = Arc::clone(&connection);
        let wifi_events = events.subscribe::<WifiEvent, _>(move |event| {
            if let WifiEvent::StaDisconnected(details) = event {
                target.disconnected(details.reason());
            }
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
        let wifi = Self {
            _wifi_events: wifi_events,
            _ip_events: ip_events,
            connection,
            driver,
            enabled: config.is_some(),
        };
        wifi.resume();
        Ok(wifi)
    }

    /// Leaves the current network and connects with the new settings.
    pub fn connect(&mut self, config: Option<&WifiConfig>) -> Result<()> {
        self.pause()?;
        self.enabled = false;
        configure(&mut self.driver, config)?;
        self.enabled = config.is_some();
        self.resume();
        Ok(())
    }

    /// Ends the connection and all attempts to connect.
    fn pause(&self) -> Result<()> {
        self.connection.handle(Event::Stop);
        let mut waited = Duration::ZERO;
        while self.driver.is_connected()? {
            if waited >= DISCONNECT_TIMEOUT {
                bail!("the Wi-Fi does not disconnect");
            }
            thread::sleep(POLL_INTERVAL);
            waited += POLL_INTERVAL;
        }
        Ok(())
    }

    fn resume(&self) {
        if self.enabled {
            self.connection.handle(Event::Start);
        }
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

    /// `None` while the device is not connected.
    pub fn access_point(&self) -> Option<AccessPoint> {
        let mut record = sys::wifi_ap_record_t::default();
        // SAFETY: `record` is valid, fails with an error code if not connected.
        esp!(unsafe { sys::esp_wifi_sta_get_ap_info(&mut record) }).ok()?;
        Some(AccessPoint::from(&record))
    }

    /// Finds networks, the strongest first. Takes some seconds, in which the
    /// audio can have gaps.
    pub fn scan(&self) -> Result<Vec<AccessPoint>> {
        // The chip cannot scan while it tries to connect.
        let interrupted = self.state() != State::Online;
        if interrupted {
            self.pause()?;
        }
        let result = scan();
        if interrupted {
            self.resume();
        }
        Ok(result?)
    }
}

fn configure(driver: &mut EspWifi<'static>, config: Option<&WifiConfig>) -> Result<()> {
    let Some(config) = config else {
        driver.set_configuration(&Configuration::Client(ClientConfiguration::default()))?;
        return Ok(());
    };
    driver.set_configuration(&Configuration::Client(ClientConfiguration {
        ssid: (&*config.ssid)
            .try_into()
            .ok()
            .context("Wi-Fi name is too long")?,
        password: (&*config.password)
            .try_into()
            .ok()
            .context("Wi-Fi password is too long")?,
        // The weakest accepted method, WPA3 is used if available.
        auth_method: if config.password.is_empty() {
            AuthMethod::None
        } else {
            AuthMethod::WPA2Personal
        },
        // With several access points of the same name, take the strongest.
        scan_method: ScanMethod::CompleteScan(ScanSortMethod::Signal),
        ..Default::default()
    }))?;

    let netif = driver.sta_netif().handle();
    let hostname = CString::new(&*config.hostname)?;
    // SAFETY: the interface exists as long as `driver`, ESP-IDF copies the name.
    esp!(unsafe { sys::esp_netif_set_hostname(netif, hostname.as_ptr()) })?;
    set_address(netif, config.address)?;
    Ok(())
}

fn set_address(netif: *mut sys::esp_netif_t, address: Address) -> Result<(), EspError> {
    const ALREADY_STARTED: i32 = sys::ESP_ERR_ESP_NETIF_DHCP_ALREADY_STARTED;
    const ALREADY_STOPPED: i32 = sys::ESP_ERR_ESP_NETIF_DHCP_ALREADY_STOPPED;

    // SAFETY: the caller passes an existing interface, ESP-IDF copies all values.
    unsafe {
        match address {
            Address::Automatic => match sys::esp_netif_dhcpc_start(netif) {
                ALREADY_STARTED => Ok(()),
                result => esp!(result),
            },
            Address::Fixed {
                ip,
                prefix,
                gateway,
                dns,
            } => {
                match sys::esp_netif_dhcpc_stop(netif) {
                    ALREADY_STOPPED => {}
                    result => esp!(result)?,
                }
                let info = sys::esp_netif_ip_info_t {
                    ip: raw_ip(ip),
                    netmask: raw_ip(Ipv4Addr::from(!(u32::MAX >> prefix))),
                    gw: raw_ip(gateway.unwrap_or(Ipv4Addr::UNSPECIFIED)),
                };
                esp!(sys::esp_netif_set_ip_info(netif, &info))?;
                if let Some(dns) = dns {
                    // The address type 0 is IPv4.
                    let mut info = sys::esp_netif_dns_info_t::default();
                    info.ip.u_addr.ip4 = raw_ip(dns);
                    esp!(sys::esp_netif_set_dns_info(
                        netif,
                        sys::esp_netif_dns_type_t_ESP_NETIF_DNS_MAIN,
                        &mut info
                    ))?;
                }
                Ok(())
            }
        }
    }
}

/// In network byte order
fn raw_ip(ip: Ipv4Addr) -> sys::esp_ip4_addr_t {
    sys::esp_ip4_addr_t {
        addr: u32::from_ne_bytes(ip.octets()),
    }
}

fn explain(reason: u16) -> String {
    let known = match u32::from(reason) {
        sys::wifi_err_reason_t_WIFI_REASON_NO_AP_FOUND => "network not found",
        sys::wifi_err_reason_t_WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_HANDSHAKE_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_AUTH_FAIL => "the password is probably wrong",
        sys::wifi_err_reason_t_WIFI_REASON_BEACON_TIMEOUT => "signal lost",
        _ => return format!("reason {reason}"),
    };
    format!("{known} (reason {reason})")
}

fn scan() -> Result<Vec<AccessPoint>, EspError> {
    let mut found = Vec::new();
    let mut record = sys::wifi_ap_record_t::default();
    // SAFETY: plain calls with valid pointers. Reading one record at a time
    // frees it, the last call reports that none is left.
    unsafe {
        esp!(sys::esp_wifi_scan_start(ptr::null(), true))?;
        while sys::esp_wifi_scan_get_ap_record(&mut record) == sys::ESP_OK {
            found.push(AccessPoint::from(&record));
        }
    }
    Ok(found)
}

impl From<&sys::wifi_ap_record_t> for AccessPoint {
    fn from(record: &sys::wifi_ap_record_t) -> Self {
        let ssid = record.ssid.split(|&byte| byte == 0).next();
        Self {
            ssid: String::from_utf8_lossy(ssid.unwrap_or_default()).into_owned(),
            signal: record.rssi,
            channel: record.primary,
            open: record.authmode == sys::wifi_auth_mode_t_WIFI_AUTH_OPEN,
        }
    }
}

impl Connection {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn disconnected(&self, reason: u16) {
        // Expected after the device itself has disconnected.
        if matches!(
            self.lock().reconnect.state(),
            State::Connecting | State::Online
        ) {
            log::warn!("Wi-Fi: not connected, {}", explain(reason));
        }
        self.handle(Event::Disconnected);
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
                Action::Disconnect => {
                    // SAFETY: as above.
                    unsafe { sys::esp_wifi_disconnect() };
                    timer.cancel().map(|_| ())
                }
            };
            if let Err(error) = result {
                log::error!("Wi-Fi: timer failed: {error}");
            }
        }
    }
}
