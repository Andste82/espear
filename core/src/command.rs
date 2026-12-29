//! Commands of the console.

use std::{error::Error, fmt};

use log::LevelFilter;

use crate::settings::{self, Setting};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    Help,
    Show,
    Get(&'static Setting),
    /// Without a value, the console asks for it with hidden input.
    Set(&'static Setting, Option<&'a str>),
    WifiScan,
    WifiStatus,
    WifiConnect,
    MicList,
    MicLevel,
    RtspStatus,
    Memory,
    Log(LevelFilter),
    Reboot,
    FactoryReset,
}

pub const HELP: &str = "\
help                 Show all commands
show                 Show all settings
get <name>           Show one setting
set <name> <value>   Change a setting, \"\" empties it
set wifi.password    Enter the password without showing it
wifi scan            Find networks
wifi status          Show connection and IP address
wifi connect         Connect with the current settings
mic list             Show microphones
mic level            Show the live level until a key is pressed
rtsp status          Show address, listeners and lost packets
mem                  Show free RAM and unused stack
log <level>          Set logging to off, error, warn, info, debug or trace
reboot               Restart
factory-reset        Delete all settings and restart
";

#[derive(Debug, PartialEq, Eq)]
pub enum CommandError<'a> {
    Unknown(&'a str),
    UnknownSetting(&'a str),
    Usage(&'static str),
}

impl fmt::Display for CommandError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(line) => write!(f, "unknown command {line:?}, try help"),
            Self::UnknownSetting(name) => write!(f, "unknown setting {name:?}, try show"),
            Self::Usage(usage) => write!(f, "usage: {usage}"),
        }
    }
}

impl Error for CommandError<'_> {}

/// `Ok(None)` for an empty line
pub fn parse(line: &str) -> Result<Option<Command<'_>>, CommandError<'_>> {
    let line = line.trim();
    let (command, rest) = split_word(line);
    let setting = |name| settings::find(name).ok_or(CommandError::UnknownSetting(name));
    let command =
        match (command, rest) {
            ("", _) => return Ok(None),
            ("help", "") => Command::Help,
            ("show", "") => Command::Show,
            ("get", "") => return Err(CommandError::Usage("get <name>")),
            ("get", name) => Command::Get(setting(name)?),
            ("set", rest) => {
                const USAGE: CommandError = CommandError::Usage("set <name> <value>");
                let (name, value) = split_word(rest);
                if name.is_empty() {
                    return Err(USAGE);
                }
                let setting = setting(name)?;
                if value.is_empty() && !setting.is_secret() {
                    return Err(USAGE);
                }
                Command::Set(setting, (!value.is_empty()).then(|| unquote(value)))
            }
            ("wifi", "scan") => Command::WifiScan,
            ("wifi", "status") => Command::WifiStatus,
            ("wifi", "connect") => Command::WifiConnect,
            ("wifi", _) => return Err(CommandError::Usage("wifi scan | status | connect")),
            ("mic", "list") => Command::MicList,
            ("mic", "level") => Command::MicLevel,
            ("mic", _) => return Err(CommandError::Usage("mic list | level")),
            ("rtsp", "status") => Command::RtspStatus,
            ("rtsp", _) => return Err(CommandError::Usage("rtsp status")),
            ("mem", "") => Command::Memory,
            ("log", level) => Command::Log(level.parse().map_err(|_| {
                CommandError::Usage("log off | error | warn | info | debug | trace")
            })?),
            ("reboot", "") => Command::Reboot,
            ("factory-reset", "") => Command::FactoryReset,
            _ => return Err(CommandError::Unknown(line)),
        };
    Ok(Some(command))
}

fn split_word(text: &str) -> (&str, &str) {
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (word, rest.trim_start())
}

/// Quotes allow empty values and spaces at the ends.
fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
}

/// Such lines do not belong in the history, where the next user could see them.
pub fn contains_secret(line: &str) -> bool {
    matches!(parse(line), Ok(Some(Command::Set(setting, Some(_)))) if setting.is_secret())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{WIFI_PASSWORD, WIFI_SSID};

    #[test]
    fn every_command_in_the_help_works() {
        for line in HELP.lines() {
            let usage = line.split("  ").next().unwrap();
            let example = usage
                .replace("<name>", "wifi.ssid")
                .replace("<value>", "x")
                .replace("<level>", "warn");
            assert!(matches!(parse(&example), Ok(Some(_))), "{example}");
        }
    }

    #[test]
    fn values_keep_their_spaces() {
        let value = |line| match parse(line) {
            Ok(Some(Command::Set(_, value))) => value,
            other => panic!("{other:?}"),
        };
        assert_eq!(value("set wifi.ssid My  Network "), Some("My  Network"));
        assert_eq!(value("  set  wifi.ssid  \" x \""), Some(" x "));
        assert_eq!(value("set wifi.ssid \"\""), Some(""));
        assert_eq!(value("set wifi.ssid \""), Some("\""));
        assert_eq!(value("set wifi.password"), None);
    }

    #[test]
    fn mistakes_are_explained() {
        assert_eq!(parse(" "), Ok(None));
        assert_eq!(parse("foo bar"), Err(CommandError::Unknown("foo bar")));
        assert_eq!(parse("get x"), Err(CommandError::UnknownSetting("x")));
        for line in [
            "get",
            "set",
            "set wifi.ssid",
            "wifi",
            "mic x",
            "log",
            "log x",
        ] {
            assert!(matches!(parse(line), Err(CommandError::Usage(_))), "{line}");
        }
    }

    #[test]
    fn only_lines_with_a_password_are_secret() {
        assert!(contains_secret("set wifi.password 12345678"));
        assert!(!contains_secret("set wifi.password"));
        assert!(!contains_secret("set wifi.ssid x"));
        assert_eq!(
            parse("get wifi.password"),
            Ok(Some(Command::Get(&WIFI_PASSWORD)))
        );
        assert_eq!(parse("get wifi.ssid"), Ok(Some(Command::Get(&WIFI_SSID))));
    }
}
