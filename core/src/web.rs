//! Logins of the web interface, and the settings as it gets them.

use std::{collections::VecDeque, time::Duration};

use serde_json::{json, Value};

use crate::{
    password,
    settings::{self, Effect, Kind, Settings},
};

const COOKIE: &str = "session";
/// The oldest login ends when there are more.
const SESSIONS: usize = 4;
/// Pause after a wrong password, against trying out many
const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct Sessions {
    tokens: VecDeque<String>,
    /// No login before this time since startup
    locked_until: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginError {
    WrongPassword,
    TooFast,
}

impl Sessions {
    /// Returns the value of the `Set-Cookie` header. `random` has to be random.
    pub fn login(
        &mut self,
        now: Duration,
        password: &str,
        stored: &str,
        random: [u8; 16],
    ) -> Result<String, LoginError> {
        if now < self.locked_until {
            return Err(LoginError::TooFast);
        }
        if !password::is_correct(password, stored) {
            self.locked_until = now + RETRY_DELAY;
            return Err(LoginError::WrongPassword);
        }
        let token = password::to_hex(&random);
        let cookie = format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict");
        if self.tokens.len() == SESSIONS {
            self.tokens.pop_front();
        }
        self.tokens.push_back(token);
        Ok(cookie)
    }

    /// `cookies` is the value of the `Cookie` header.
    pub fn is_logged_in(&self, cookies: Option<&str>) -> bool {
        token(cookies).is_some_and(|token| self.tokens.iter().any(|known| known == token))
    }

    pub fn logout(&mut self, cookies: Option<&str>) {
        if let Some(token) = token(cookies) {
            self.tokens.retain(|known| known != token);
        }
    }

    /// Everybody has to log in again.
    pub fn clear(&mut self) {
        self.tokens.clear();
    }
}

/// Browsers let every page open a WebSocket to every address, but tell where the
/// page comes from. Other programs send no origin.
pub fn is_own_page(origin: Option<&str>, host: Option<&str>) -> bool {
    match origin {
        Some(origin) => origin
            .strip_prefix("http://")
            .is_some_and(|page| Some(page) == host),
        None => true,
    }
}

fn token(cookies: Option<&str>) -> Option<&str> {
    cookies?
        .split(';')
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE).then_some(value))
}

/// All settings with everything a form needs. Secret values are left out.
pub fn settings(settings: &Settings) -> Value {
    let describe = |setting: &'static settings::Setting| {
        let value = settings.get(setting);
        let mut entry = json!({
            "name": setting.name,
            "description": setting.description,
            "effect": match setting.effect() {
                Effect::AtOnce => "now",
                Effect::WifiConnect => "wifi",
                Effect::Restart => "restart",
            },
        });
        if setting.is_secret() {
            entry["type"] = "secret".into();
            entry["set"] = (!value.is_empty()).into();
            return entry;
        }
        entry["value"] = value.into();
        entry["type"] = match setting.kind {
            Kind::OnOff => "switch",
            Kind::Number { min, max } => {
                entry["min"] = min.into();
                entry["max"] = max.into();
                "number"
            }
            Kind::Frequency { max, .. } => {
                entry["min"] = 0.into();
                entry["max"] = max.into();
                "number"
            }
            Kind::Choice(values) => {
                entry["choices"] = values.into();
                "choice"
            }
            _ => "text",
        }
        .into();
        entry
    };
    settings::ALL.into_iter().map(describe).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ALL, MIC0_GAIN, WEB_PASSWORD, WIFI_PASSWORD, WIFI_SSID};

    const NOW: Duration = Duration::from_secs(10);

    fn stored() -> String {
        password::hash("secret", [7; 8])
    }

    fn cookie(sessions: &mut Sessions, random: u8) -> String {
        let header = sessions.login(NOW, "secret", &stored(), [random; 16]);
        header.unwrap().split(';').next().unwrap().to_owned()
    }

    #[test]
    fn login_lasts_until_logout() {
        let mut sessions = Sessions::default();
        let cookie = cookie(&mut sessions, 1);
        let among_others = format!("a=b; {cookie}; c");
        assert!(sessions.is_logged_in(Some(&among_others)));
        sessions.logout(Some(&cookie));
        assert!(!sessions.is_logged_in(Some(&cookie)));
    }

    #[test]
    fn strangers_stay_out() {
        let mut sessions = Sessions::default();
        cookie(&mut sessions, 1);
        for cookies in [
            None,
            Some(""),
            Some("session="),
            Some("session=00"),
            Some("x"),
        ] {
            assert!(!sessions.is_logged_in(cookies), "{cookies:?}");
        }
    }

    #[test]
    fn wrong_password_costs_time() {
        let mut sessions = Sessions::default();
        let mut login = |now, password| sessions.login(now, password, &stored(), [0; 16]);
        assert_eq!(login(NOW, "wrong"), Err(LoginError::WrongPassword));
        assert_eq!(login(NOW, "secret"), Err(LoginError::TooFast));
        assert!(login(NOW + RETRY_DELAY, "secret").is_ok());
    }

    #[test]
    fn oldest_login_ends_first() {
        let mut sessions = Sessions::default();
        let cookies: Vec<_> = (0..=SESSIONS as u8)
            .map(|n| cookie(&mut sessions, n))
            .collect();
        assert!(!sessions.is_logged_in(Some(&cookies[0])));
        assert!(sessions.is_logged_in(Some(&cookies[1])));
        sessions.clear();
        assert!(!sessions.is_logged_in(Some(&cookies[1])));
    }

    #[test]
    fn foreign_pages_are_recognized() {
        let host = Some("192.168.1.50");
        assert!(is_own_page(Some("http://192.168.1.50"), host));
        assert!(is_own_page(None, host));
        for origin in ["http://example.com", "http://192.168.1.50:81", "null", ""] {
            assert!(!is_own_page(Some(origin), host), "{origin}");
            assert!(!is_own_page(Some(origin), None), "{origin}");
        }
    }

    #[test]
    fn settings_never_contain_secrets() {
        let mut values = Settings::default();
        values.set(&WIFI_SSID, "MyNetwork").unwrap();
        values.set(&WIFI_PASSWORD, "topsecret").unwrap();
        values.set(&WEB_PASSWORD, &stored()).unwrap();
        let list = settings(&values);
        assert_eq!(list.as_array().unwrap().len(), ALL.len());
        let text = list.to_string();
        assert!(text.contains("MyNetwork"));
        assert!(!text.contains("topsecret") && !text.contains(&stored()));
        let find = |name| {
            let all = list.as_array().unwrap();
            all.iter().find(|entry| entry["name"] == name).unwrap()
        };
        assert_eq!(find(WIFI_PASSWORD.name)["set"], true);
        assert_eq!(find(MIC0_GAIN.name)["max"], 60);
        assert_eq!(find(MIC0_GAIN.name)["effect"], "now");
    }
}
