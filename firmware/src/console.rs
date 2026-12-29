//! Carries out the commands entered on UART0.

use std::{ffi::CStr, ptr, sync::Arc, time::Duration};

use anyhow::Result;
use esp_idf_svc::sys;
use espear_core::{
    command::{self, Command},
    reconnect::State,
    settings::{self, Effect, Setting},
};

use crate::{
    device::{restart, Device},
    internal_ram,
    microphone::Reader,
    rtsp, say, storage, terminal, BOARD,
};

const LEVEL_INTERVAL: Duration = Duration::from_millis(200);

pub struct Console(pub Arc<Device>);

impl Console {
    /// Never returns.
    pub fn run(self) -> ! {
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

    fn execute(&self, command: Command<'_>) -> Result<()> {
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
                if !self.0.wifi_connect()? {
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
                let mic = &self.0.mic;
                if self.0.with_settings(|settings| settings.mic0().test_tone) {
                    say!("This is the test tone, not the microphone: mic0.source = tone");
                }
                mic.take_level(Reader::Console);
                terminal::show_live(LEVEL_INTERVAL, || {
                    format!("{}: {}", mic.name(), mic.take_level(Reader::Console))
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
        self.0.with_settings(|settings| {
            let value = settings.display(setting);
            say!("{:<14} {value:<20} {}", setting.name, setting.description);
        });
    }

    fn set(&self, setting: &'static Setting, value: Option<&str>) -> Result<()> {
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
        self.0.set(setting, value)?;
        let hint = match setting.effect() {
            Effect::AtOnce => "",
            Effect::WifiConnect => ", used after: wifi connect",
            Effect::Restart => ", used after: reboot",
        };
        self.0.with_settings(|settings| {
            say!("{} = {}{hint}", setting.name, settings.display(setting));
        });
        Ok(())
    }

    fn wifi_scan(&self) -> Result<()> {
        say!("Searching ...");
        let found = self.0.wifi_scan()?;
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
        let wifi = self.0.wifi();
        match wifi.state() {
            State::Off => say!("Off, no network set"),
            State::Waiting => say!("Offline, waiting for the next attempt"),
            State::Connecting => say!("Connecting"),
            State::Online => say!("Online"),
        }
        if let Some(access_point) = wifi.access_point() {
            say!(
                "Network: {}, {} dBm, channel {}",
                self.0
                    .with_settings(|settings| settings.get(&settings::WIFI_SSID).to_owned()),
                access_point.signal,
                access_point.channel
            );
        }
        if let Some(ip) = wifi.ip() {
            say!("Address: {ip}");
        }
    }

    fn rtsp_status(&self) {
        let Some(server) = &self.0.rtsp else {
            say!("Not running, see the messages after the last restart");
            return;
        };
        let port = server.address().port();
        let host = match self.0.wifi().ip() {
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
        let password = self
            .0
            .with_settings(|settings| settings.rtsp().password_hash);
        if password.is_some() {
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
