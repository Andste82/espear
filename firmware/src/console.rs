//! Carries out the commands entered on UART0.

use std::{ffi::CStr, ptr, time::Duration};

use anyhow::Result;
use esp_idf_svc::sys;
use espear_core::{
    command::{self, Command},
    reconnect::State,
    settings::{self, Setting},
};
use rtsp_server::ServerHandle;

use crate::{
    internal_ram,
    microphone::Microphone,
    rtsp, say,
    storage::{self, Storage},
    terminal,
    wifi::Wifi,
    BOARD,
};

const LEVEL_INTERVAL: Duration = Duration::from_millis(200);

pub struct Console {
    pub storage: Storage,
    pub wifi: Wifi,
    pub mic: Microphone,
    /// `None` if the server could not start
    pub rtsp: Option<ServerHandle>,
}

impl Console {
    /// Never returns.
    pub fn run(mut self) -> ! {
        loop {
            let Some(line) = terminal::read_line("> ", false) else {
                continue;
            };
            if !command::contains_secret(&line) {
                terminal::remember(line.trim());
            }
            match command::parse(&line) {
                Ok(None) => {}
                Ok(Some(command)) => {
                    if let Err(error) = self.execute(command) {
                        say!("Error: {error:#}");
                    }
                }
                Err(error) => say!("Error: {error}"),
            }
        }
    }

    fn execute(&mut self, command: Command<'_>) -> Result<()> {
        match command {
            Command::Help => terminal::print(format_args!("{}", command::HELP)),
            Command::Show => {
                for setting in settings::ALL {
                    self.show(setting);
                }
            }
            Command::Get(setting) => self.show(setting),
            Command::Set(setting, value) => self.set(setting, value)?,
            Command::WifiScan => self.wifi_scan()?,
            Command::WifiStatus => self.wifi_status(),
            Command::WifiConnect => {
                let config = self.storage.settings().wifi();
                self.wifi.connect(config.as_ref())?;
                if config.is_none() {
                    say!("No network set, use: set wifi.ssid <name>");
                }
            }
            Command::MicList => {
                for mic in BOARD.mics {
                    say!(
                        "{}: {:?}, {:?} channel, pins bclk {}, ws {}, data {}",
                        mic.name,
                        mic.kind,
                        mic.channel,
                        mic.bclk,
                        mic.ws,
                        mic.data
                    );
                }
            }
            Command::MicLevel => {
                say!("Press any key to stop");
                self.mic.take_level();
                terminal::show_live(LEVEL_INTERVAL, || {
                    format!("{}: {}", self.mic.name(), self.mic.take_level())
                });
            }
            Command::RtspStatus => self.rtsp_status(),
            Command::Memory => memory(),
            Command::Log(level) => {
                terminal::set_log_level(level);
                say!("Logging: {level}, until the next restart");
            }
            Command::Reboot => restart(),
            Command::FactoryReset => {
                say!("This deletes all settings, including the Wi-Fi password.");
                match terminal::read_line("Type yes to continue: ", false) {
                    Some(answer) if answer.trim() == "yes" => {
                        storage::erase()?;
                        restart();
                    }
                    _ => say!("Nothing deleted"),
                }
            }
        }
        Ok(())
    }

    fn show(&self, setting: &Setting) {
        let value = self.storage.settings().display(setting);
        say!("{:<14} {value:<20} {}", setting.name, setting.description);
    }

    fn set(&mut self, setting: &'static Setting, value: Option<&str>) -> Result<()> {
        let entered;
        let value = match value {
            Some(value) => value,
            None => match terminal::read_line("New value, input is hidden: ", true) {
                Some(line) if !line.is_empty() => {
                    entered = line;
                    &entered
                }
                _ => {
                    say!("Nothing changed, \"\" empties the setting");
                    return Ok(());
                }
            },
        };
        self.storage.set(setting, value)?;
        let settings = self.storage.settings();
        let used_at_once = setting.group() == "mic0" || *setting == settings::RTSP_PASSWORD;
        let hint = match setting.group() {
            _ if used_at_once => "",
            "wifi" => ", used after: wifi connect",
            _ => ", used after: reboot",
        };
        say!("{} = {}{hint}", setting.name, settings.display(setting));
        if setting.group() == "mic0" {
            self.mic.update(settings.mic0());
        }
        if let (Some(server), true) = (&self.rtsp, *setting == settings::RTSP_PASSWORD) {
            server.set_password(rtsp::password(&settings.rtsp()));
        }
        Ok(())
    }

    fn wifi_scan(&self) -> Result<()> {
        say!("Searching ...");
        let found = self.wifi.scan()?;
        for access_point in &found {
            say!(
                "{:>4} dBm  channel {:>3}  {}  {}",
                access_point.signal,
                access_point.channel,
                if access_point.open {
                    "open  "
                } else {
                    "secure"
                },
                match &*access_point.ssid {
                    "" => "(hidden name)",
                    // Another device chose the name, it must not control the terminal.
                    ssid if ssid.contains(char::is_control) => "(unprintable name)",
                    ssid => ssid,
                }
            );
        }
        say!("{} networks", found.len());
        Ok(())
    }

    fn wifi_status(&self) {
        match self.wifi.state() {
            State::Off => say!("Off, no network set"),
            State::Waiting => say!("Offline, waiting for the next attempt"),
            State::Connecting => say!("Connecting"),
            State::Online => say!("Online"),
        }
        if let Some(access_point) = self.wifi.access_point() {
            say!(
                "Network: {}, {} dBm, channel {}",
                self.storage.settings().get(&settings::WIFI_SSID),
                access_point.signal,
                access_point.channel
            );
        }
        if let Some(ip) = self.wifi.ip() {
            say!("Address: {ip}");
        }
    }

    fn rtsp_status(&self) {
        let Some(server) = &self.rtsp else {
            say!("Not running, see the messages after the last restart");
            return;
        };
        let port = server.address().port();
        let host = match self.wifi.ip() {
            Some(ip) => ip.to_string(),
            None => "<offline>".to_owned(),
        };
        for stream in server.status() {
            say!(
                "rtsp://{host}:{port}{}  listeners: {}, lost packets: {}",
                stream.path,
                stream.clients,
                stream.dropped_packets
            );
        }
        if self.storage.settings().rtsp().password_hash.is_some() {
            say!("Password set, user name {}", rtsp::USER);
        } else {
            say!("No password, everybody in the network can listen");
        }
    }
}

fn memory() {
    say!("{}", internal_ram());
    // SAFETY: the array has room for `len` tasks. The names stay valid, except
    // for a task that ends right now, whose memory is still readable.
    let mut tasks = unsafe {
        let len = sys::uxTaskGetNumberOfTasks() + 4;
        let mut tasks = vec![sys::TaskStatus_t::default(); len as usize];
        let count = sys::uxTaskGetSystemState(tasks.as_mut_ptr(), len, ptr::null_mut());
        tasks.truncate(count as usize);
        tasks
    };
    tasks.sort_by_key(|task| task.usStackHighWaterMark);
    say!("Stack never used, in bytes:");
    for task in tasks {
        // SAFETY: see above.
        let name = unsafe { CStr::from_ptr(task.pcTaskName) };
        say!(
            "{:>7}  {}",
            task.usStackHighWaterMark,
            name.to_string_lossy()
        );
    }
}

fn restart() -> ! {
    say!("Restarting");
    // SAFETY: never returns, ESP-IDF shuts down the Wi-Fi first.
    unsafe { sys::esp_restart() }
}
