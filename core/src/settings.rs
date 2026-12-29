//! All settings, in one list for console and web server.

use std::{collections::BTreeMap, error::Error, fmt, net::Ipv4Addr, str::FromStr};

use crate::{
    audio::MicSettings,
    board::Chip,
    password,
    rtsp::RtspSettings,
    wifi::{Address, WifiConfig},
};

/// When a new value is used
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    AtOnce,
    /// After the command `wifi connect` or a restart
    WifiConnect,
    Restart,
}

/// Every value is stored as text and checked by `kind` before it is accepted.
#[derive(Debug, PartialEq, Eq)]
pub struct Setting {
    /// Also the key in flash, which allows at most 15 characters
    pub name: &'static str,
    pub description: &'static str,
    pub default: &'static str,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    WifiName,
    WifiPassword,
    /// Password of this device. Only its hash is stored.
    Password,
    DeviceName,
    OnOff,
    /// Whole number in this range
    Number {
        min: u32,
        max: u32,
    },
    /// One of these values
    Choice(&'static [&'static str]),
    /// Frequency in Hz in this range, or 0 for off
    Frequency {
        min: u32,
        max: u32,
    },
    /// IP address, may be empty
    Ip,
    /// IP address with network size such as `192.168.1.50/24`, may be empty
    IpWithNetwork,
}

pub static WIFI_SSID: Setting = Setting {
    name: "wifi.ssid",
    description: "Name of the Wi-Fi network",
    default: "",
    kind: Kind::WifiName,
};
pub static WIFI_PASSWORD: Setting = Setting {
    name: "wifi.password",
    description: "Password of the Wi-Fi network, empty for an open one",
    default: "",
    kind: Kind::WifiPassword,
};
pub static WIFI_HOSTNAME: Setting = Setting {
    name: "wifi.hostname",
    description: "Name of this device in the network",
    default: "espear",
    kind: Kind::DeviceName,
};
pub static WIFI_IP: Setting = Setting {
    name: "wifi.ip",
    description: "Fixed address such as 192.168.1.50/24, empty for automatic",
    default: "",
    kind: Kind::IpWithNetwork,
};
pub static WIFI_GATEWAY: Setting = Setting {
    name: "wifi.gateway",
    description: "Router, only used with a fixed address",
    default: "",
    kind: Kind::Ip,
};
pub static WIFI_DNS: Setting = Setting {
    name: "wifi.dns",
    description: "DNS server, only used with a fixed address",
    default: "",
    kind: Kind::Ip,
};

pub static MIC0_ENABLED: Setting = Setting {
    name: "mic0.enabled",
    description: "Microphone on or off, off means silence",
    default: "on",
    kind: Kind::OnOff,
};
pub static MIC0_SOURCE: Setting = Setting {
    name: "mic0.source",
    description: "mic for the microphone, tone for a test tone of 1 kHz",
    default: "mic",
    kind: Kind::Choice(&["mic", "tone"]),
};
pub static MIC0_GAIN: Setting = Setting {
    name: "mic0.gain",
    description: "Gain in dB, 0 to 60",
    default: "15",
    kind: Kind::Number { min: 0, max: 60 },
};
pub static MIC0_HIGHPASS: Setting = Setting {
    name: "mic0.highpass",
    description: "Removes everything below this frequency, 20 to 2000 Hz, 0 for off",
    default: "100",
    kind: Kind::Frequency { min: 20, max: 2000 },
};
pub static MIC0_LOWPASS: Setting = Setting {
    name: "mic0.lowpass",
    description: "Removes everything above this frequency, 1000 to 20000 Hz, 0 for off",
    default: "0",
    kind: Kind::Frequency {
        min: 1000,
        max: 20_000,
    },
};

pub static AUDIO_RATE: Setting = Setting {
    name: "audio.rate",
    description: "Samples per second: 16000, 32000, 44100 or 48000",
    default: "48000",
    kind: Kind::Choice(&["16000", "32000", "44100", "48000"]),
};
pub static AUDIO_BUFFER: Setting = Setting {
    name: "audio.buffer",
    description: "Audio kept for slow listeners in ms, 40 to 400, costs RAM",
    default: "200",
    kind: Kind::Number { min: 40, max: 400 },
};
pub static RTSP_PASSWORD: Setting = Setting {
    name: "rtsp.password",
    description: "Password of the stream, user name espear, empty for none",
    default: "",
    kind: Kind::Password,
};
pub static RTSP_PORT: Setting = Setting {
    name: "rtsp.port",
    description: "Port of the stream",
    default: "8554",
    kind: Kind::Number { min: 1, max: 65535 },
};
pub static RTSP_CLIENTS: Setting = Setting {
    name: "rtsp.clients",
    description: "Listeners at the same time, 1 to 4, each one costs RAM",
    default: "2",
    kind: Kind::Number { min: 1, max: 4 },
};

pub static WEB_PASSWORD: Setting = Setting {
    name: "web.password",
    description: "Password of the web interface, empty for none",
    default: "",
    kind: Kind::Password,
};
pub static WEB_PORT: Setting = Setting {
    name: "web.port",
    description: "Port of the web interface",
    default: "80",
    kind: Kind::Number { min: 1, max: 65535 },
};

pub static WEB_LIVE: Setting = Setting {
    name: "web.live",
    description: "Listening in the browser, on or off",
    default: "on",
    kind: Kind::OnOff,
};

/// The list that console and web server show.
pub static ALL: [&Setting; 19] = [
    &WIFI_SSID,
    &WIFI_PASSWORD,
    &WIFI_HOSTNAME,
    &WIFI_IP,
    &WIFI_GATEWAY,
    &WIFI_DNS,
    &MIC0_ENABLED,
    &MIC0_SOURCE,
    &MIC0_GAIN,
    &MIC0_HIGHPASS,
    &MIC0_LOWPASS,
    &AUDIO_RATE,
    &AUDIO_BUFFER,
    &RTSP_PASSWORD,
    &RTSP_PORT,
    &RTSP_CLIENTS,
    &WEB_PASSWORD,
    &WEB_PORT,
    &WEB_LIVE,
];

pub fn find(name: &str) -> Option<&'static Setting> {
    ALL.into_iter().find(|setting| setting.name == name)
}

impl Setting {
    /// The part before the point
    pub fn group(&self) -> &'static str {
        self.name.split('.').next().unwrap_or_default()
    }

    pub fn effect(&self) -> Effect {
        match self.group() {
            "wifi" => Effect::WifiConnect,
            "mic0" => Effect::AtOnce,
            _ if self.kind == Kind::Password || *self == WEB_LIVE => Effect::AtOnce,
            _ => Effect::Restart,
        }
    }

    /// Secret values are never shown.
    pub fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::WifiPassword | Kind::Password)
    }

    pub fn check(&self, value: &str) -> Result<(), InvalidValue> {
        // Only the normal form, so comparing with the default works.
        let number = || {
            let number = value.parse::<u32>().ok()?;
            (number.to_string() == value).then_some(number)
        };
        let range;
        let (ok, expected) = match self.kind {
            Kind::WifiName => (value.len() <= 32, "at most 32 bytes"),
            Kind::WifiPassword => (is_wifi_password(value), "8 to 63 characters, or empty"),
            Kind::Password => (
                value.is_empty() || (value.is_ascii() && (4..=63).contains(&value.len())),
                "4 to 63 characters without umlauts, or empty",
            ),
            Kind::DeviceName => (
                is_device_name(value),
                "1 to 30 letters, digits and hyphens, no hyphen at the ends",
            ),
            Kind::OnOff => (matches!(value, "on" | "off"), "on or off"),
            Kind::Number { min, max } => {
                range = format!("a number from {min} to {max}");
                (number().is_some_and(|n| (min..=max).contains(&n)), &*range)
            }
            Kind::Choice(values) => {
                range = values.join(", ");
                (values.contains(&value), &*range)
            }
            Kind::Frequency { min, max } => {
                range = format!("a frequency from {min} to {max}, or 0 for off");
                let ok = number().is_some_and(|n| n == 0 || (min..=max).contains(&n));
                (ok, &*range)
            }
            Kind::Ip => (
                value.is_empty() || value.parse::<Ipv4Addr>().is_ok_and(is_usable),
                "an address such as 192.168.1.1, or empty",
            ),
            Kind::IpWithNetwork => (
                value.is_empty() || value.parse::<IpWithNetwork>().is_ok(),
                "an address such as 192.168.1.50/24, or empty",
            ),
        };
        if ok && !value.contains(char::is_control) {
            Ok(())
        } else {
            Err(InvalidValue {
                name: self.name,
                expected: expected.to_owned(),
            })
        }
    }
}

fn is_wifi_password(value: &str) -> bool {
    let is_key = value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit());
    value.is_empty() || (value.is_ascii() && (8..=63).contains(&value.len())) || is_key
}

fn is_device_name(value: &str) -> bool {
    (1..=30).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

fn is_usable(ip: Ipv4Addr) -> bool {
    !(ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_broadcast())
}

struct IpWithNetwork {
    ip: Ipv4Addr,
    prefix: u8,
}

impl FromStr for IpWithNetwork {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (ip, prefix) = text.split_once('/').ok_or(())?;
        let ip = ip.parse().map_err(|_| ())?;
        let prefix = prefix.parse().map_err(|_| ())?;
        if !is_usable(ip) || !(1..=30).contains(&prefix) {
            return Err(());
        }
        // The first and last address of a network belong to no device.
        let host_bits = u32::MAX >> prefix;
        let host = u32::from(ip) & host_bits;
        if host == 0 || host == host_bits {
            return Err(());
        }
        Ok(Self { ip, prefix })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidValue {
    name: &'static str,
    expected: String,
}

impl fmt::Display for InvalidValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} needs {}", self.name, self.expected)
    }
}

impl Error for InvalidValue {}

/// Current values. Holds only those that differ from the default.
#[derive(Debug, Default)]
pub struct Settings {
    values: BTreeMap<&'static str, String>,
    chip: Option<Chip>,
}

impl Settings {
    /// With the defaults for this chip
    pub fn new(chip: Chip) -> Self {
        Self {
            chip: Some(chip),
            ..Self::default()
        }
    }

    pub fn default_of(&self, setting: &Setting) -> &'static str {
        match self.chip {
            // Its Wi-Fi often pauses for about 0.3 seconds.
            Some(Chip::Esp32C6) if *setting == AUDIO_BUFFER => "400",
            _ => setting.default,
        }
    }

    pub fn get(&self, setting: &Setting) -> &str {
        self.values
            .get(setting.name)
            .map_or(self.default_of(setting), String::as_str)
    }

    pub fn set(&mut self, setting: &'static Setting, value: &str) -> Result<(), InvalidValue> {
        setting.check(value)?;
        if value == self.default_of(setting) {
            self.values.remove(setting.name);
        } else {
            self.values.insert(setting.name, value.to_owned());
        }
        Ok(())
    }

    /// The value as people may see it.
    pub fn display(&self, setting: &Setting) -> &str {
        match self.get(setting) {
            "" => "(empty)",
            _ if setting.is_secret() => "(hidden)",
            value => value,
        }
    }

    /// `set` accepts only valid numbers.
    pub fn number(&self, setting: &Setting) -> u32 {
        self.get(setting).parse().unwrap_or(0)
    }

    /// In Hz
    pub fn sample_rate(&self) -> u32 {
        self.number(&AUDIO_RATE)
    }

    pub fn rtsp(&self) -> RtspSettings {
        let hash = self.get(&RTSP_PASSWORD);
        RtspSettings {
            port: self.number(&RTSP_PORT) as u16,
            clients: self.number(&RTSP_CLIENTS) as usize,
            buffer_ms: self.number(&AUDIO_BUFFER) as u16,
            // A damaged hash must lock the stream instead of opening it.
            password_hash: (!hash.is_empty()).then(|| password::from_hex(hash).unwrap_or_default()),
        }
    }

    pub fn mic0(&self) -> MicSettings {
        let frequency = |setting| Some(self.number(setting)).filter(|&hz| hz > 0);
        MicSettings {
            enabled: self.get(&MIC0_ENABLED) == "on",
            test_tone: self.get(&MIC0_SOURCE) == "tone",
            gain_db: self.number(&MIC0_GAIN),
            highpass: frequency(&MIC0_HIGHPASS),
            lowpass: frequency(&MIC0_LOWPASS),
        }
    }

    pub fn live(&self) -> bool {
        self.get(&WEB_LIVE) == "on"
    }

    /// `None` as long as no network is set
    pub fn wifi(&self) -> Option<WifiConfig> {
        let ssid = self.get(&WIFI_SSID);
        if ssid.is_empty() {
            return None;
        }
        let optional_ip = |setting| self.get(setting).parse::<Ipv4Addr>().ok();
        Some(WifiConfig {
            ssid: ssid.to_owned(),
            password: self.get(&WIFI_PASSWORD).to_owned(),
            hostname: self.get(&WIFI_HOSTNAME).to_owned(),
            address: match self.get(&WIFI_IP).parse::<IpWithNetwork>() {
                Ok(IpWithNetwork { ip, prefix }) => Address::Fixed {
                    ip,
                    prefix,
                    gateway: optional_ip(&WIFI_GATEWAY),
                    dns: optional_ip(&WIFI_DNS),
                },
                Err(()) => Address::Automatic,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_consistent() {
        for setting in ALL {
            assert_eq!(find(setting.name), Some(setting));
            assert!(setting.name.len() <= 15, "{} is too long", setting.name);
            assert_eq!(setting.check(setting.default), Ok(()));
        }
    }

    #[test]
    fn values_are_checked() {
        let cases: [(&Setting, &[&str], &[&str]); 11] = [
            (&AUDIO_RATE, &["16000", "48000"], &["", "8000", "48 000"]),
            (&RTSP_PORT, &["1", "65535"], &["0", "65536"]),
            (&RTSP_PASSWORD, &["", "1234"], &["123", "pässword"]),
            (&MIC0_ENABLED, &["on", "off"], &["", "1", "On"]),
            (
                &MIC0_GAIN,
                &["0", "60"],
                &["", "61", "-1", "+5", "05", "1.5", "5 dB"],
            ),
            (
                &MIC0_HIGHPASS,
                &["0", "20", "2000"],
                &["", "19", "2001", "1e3"],
            ),
            (
                &WIFI_SSID,
                &["", "My Network", "Küche"],
                &["123456789012345678901234567890123", "a\nb"],
            ),
            (
                &WIFI_PASSWORD,
                &["", "12345678", &"f".repeat(64)],
                &["1234567", &"g".repeat(64), &"f".repeat(65), "pässword"],
            ),
            (
                &WIFI_HOSTNAME,
                &["mic-1"],
                &["", "-mic", "mic-", "my mic", &"a".repeat(31)],
            ),
            (
                &WIFI_IP,
                &["", "192.168.1.50/24", "10.0.0.255/16"],
                &[
                    "192.168.1.50",
                    "192.168.1.0/24",
                    "192.168.1.255/24",
                    "192.168.1.50/0",
                    "192.168.1.50/31",
                    "0.0.0.0/24",
                    "x/24",
                ],
            ),
            (
                &WIFI_GATEWAY,
                &["", "192.168.1.1"],
                &["192.168.1", "0.0.0.0", "192.168.1.1/24"],
            ),
        ];
        for (setting, good, bad) in cases {
            for value in good {
                assert_eq!(setting.check(value), Ok(()), "{value:?}");
            }
            for value in bad {
                assert!(setting.check(value).is_err(), "{value:?}");
            }
        }
    }

    #[test]
    fn rejected_value_changes_nothing() {
        let mut settings = Settings::default();
        settings.set(&WIFI_HOSTNAME, "mic").unwrap();
        settings.set(&WIFI_HOSTNAME, "my mic").unwrap_err();
        assert_eq!(settings.get(&WIFI_HOSTNAME), "mic");
        settings.set(&WIFI_HOSTNAME, "espear").unwrap();
        assert_eq!(settings.get(&WIFI_HOSTNAME), "espear");
    }

    #[test]
    fn secrets_are_never_displayed() {
        let mut settings = Settings::default();
        assert_eq!(settings.display(&WIFI_PASSWORD), "(empty)");
        settings.set(&WIFI_PASSWORD, "topsecret").unwrap();
        assert_eq!(settings.display(&WIFI_PASSWORD), "(hidden)");
    }

    #[test]
    fn the_c6_has_a_larger_audio_buffer() {
        assert_eq!(Settings::new(Chip::Esp32).rtsp().buffer_ms, 200);
        let mut settings = Settings::new(Chip::Esp32C6);
        assert_eq!(settings.rtsp().buffer_ms, 400);
        assert_eq!(AUDIO_BUFFER.check(settings.get(&AUDIO_BUFFER)), Ok(()));
        settings.set(&AUDIO_BUFFER, "200").unwrap();
        assert_eq!(settings.rtsp().buffer_ms, 200);
        settings.set(&AUDIO_BUFFER, "400").unwrap();
        assert_eq!(settings.rtsp().buffer_ms, 400);
    }

    #[test]
    fn rtsp_follows_the_settings() {
        let mut settings = Settings::default();
        let mut expected = RtspSettings {
            port: 8554,
            clients: 2,
            buffer_ms: 200,
            password_hash: None,
        };
        assert_eq!(settings.rtsp(), expected);
        let hash = [0xab; 16];
        let text = password::to_hex(&hash);
        settings.set(&RTSP_PASSWORD, &text).unwrap();
        expected.password_hash = Some(hash);
        assert_eq!(settings.rtsp(), expected);
        assert_eq!(settings.display(&RTSP_PASSWORD), "(hidden)");
        // Never open by mistake
        settings.set(&RTSP_PASSWORD, "damaged").unwrap();
        assert!(settings.rtsp().password_hash.is_some());
    }

    #[test]
    fn microphone_follows_the_settings() {
        let mut settings = Settings::default();
        let mut expected = MicSettings {
            enabled: true,
            test_tone: false,
            gain_db: 15,
            highpass: Some(100),
            lowpass: None,
        };
        assert_eq!(settings.mic0(), expected);
        settings.set(&MIC0_HIGHPASS, "0").unwrap();
        settings.set(&MIC0_LOWPASS, "8000").unwrap();
        settings.set(&MIC0_ENABLED, "off").unwrap();
        settings.set(&MIC0_SOURCE, "tone").unwrap();
        expected.enabled = false;
        expected.test_tone = true;
        expected.highpass = None;
        expected.lowpass = Some(8000);
        assert_eq!(settings.mic0(), expected);
    }

    #[test]
    fn wifi_config_follows_the_settings() {
        let mut settings = Settings::default();
        assert_eq!(settings.wifi(), None);
        settings.set(&WIFI_SSID, "net").unwrap();
        settings.set(&WIFI_GATEWAY, "192.168.1.1").unwrap();
        let config = settings.wifi().unwrap();
        assert_eq!((&*config.ssid, &*config.hostname), ("net", "espear"));
        assert_eq!(config.address, Address::Automatic);

        settings.set(&WIFI_IP, "192.168.1.50/24").unwrap();
        assert_eq!(
            settings.wifi().unwrap().address,
            Address::Fixed {
                ip: Ipv4Addr::new(192, 168, 1, 50),
                prefix: 24,
                gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
                dns: None,
            }
        );
    }
}
