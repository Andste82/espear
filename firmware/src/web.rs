//! Web server with the page from `web/` and its interface under `/api`.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use anyhow::Result;
use esp_idf_svc::{
    http::{
        server::{
            ws::EspHttpWsConnection, Configuration, EspHttpConnection, EspHttpServer, Request,
        },
        Method,
    },
    io::Write,
    sys::{self, EspError},
};
use espear_core::{
    settings::{self, WEB_PASSWORD, WEB_PORT, WIFI_SSID},
    web::{self, LoginError},
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    device::{self, Device},
    internal_ram, live,
    microphone::Reader,
    BOARD,
};

/// Compressed by `build.rs`
static PAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.html.gz"));
const STACK: usize = 8 * 1024;
const LONGEST_BODY: usize = 1024;
/// Browsers send this header to other addresses only with permission, which
/// this server never gives. So no foreign page can change anything.
const OWN_PAGE_HEADER: &str = "X-ESPear";

type HttpRequest<'a, 'b> = Request<&'a mut EspHttpConnection<'b>>;

/// Answer to a request, a status code and a value sent as JSON
struct Answer {
    status: u16,
    body: Value,
    cookie: Option<String>,
}

impl Answer {
    fn ok(body: Value) -> Self {
        Self {
            status: 200,
            body,
            cookie: None,
        }
    }

    fn error(status: u16, message: impl ToString) -> Self {
        Self {
            status,
            body: json!({ "error": message.to_string() }),
            cookie: None,
        }
    }
}

#[derive(Deserialize)]
struct Change {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Login {
    password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Action {
    Restart,
    WifiConnect,
}

/// Runs as long as the returned server exists.
pub fn start(device: &Arc<Device>) -> Result<EspHttpServer<'static>> {
    let port = device.with_settings(|settings| settings.number(&WEB_PORT) as u16);
    // Otherwise every closed browser window causes a warning.
    // SAFETY: the tag is a valid string.
    unsafe { sys::esp_log_level_set(c"httpd_txrx".as_ptr(), sys::esp_log_level_t_ESP_LOG_ERROR) };
    let mut server = EspHttpServer::new(&Configuration {
        http_port: port,
        stack_size: STACK,
        ..Default::default()
    })?;
    server.fn_handler("/", Method::Get, |request| -> Result<()> {
        let headers = [
            ("Content-Type", "text/html; charset=utf-8"),
            ("Content-Encoding", "gzip"),
            ("Cache-Control", "no-cache"),
            ("X-Frame-Options", "DENY"),
        ];
        request
            .into_response(200, None, &headers)?
            .write_all(PAGE)?;
        Ok(())
    })?;
    // Everybody may ask whether a login is needed.
    let target = Arc::clone(device);
    server.fn_handler("/api/login", Method::Get, move |request| {
        let answer = json!({
            "needed": has_password(&target) && !is_logged_in(&target, &request),
            "password": has_password(&target),
        });
        send(request, Answer::ok(answer))
    })?;
    let target = Arc::clone(device);
    server.fn_handler("/api/login", Method::Post, move |mut request| {
        let answer = match body(&mut request) {
            Ok(login) => log_in(&target, login),
            Err(refusal) => refusal,
        };
        send(request, answer)
    })?;
    let target = Arc::clone(device);
    server.fn_handler("/api/logout", Method::Post, move |request| {
        target.sessions().logout(request.header("Cookie"));
        send(request, Answer::ok(Value::Null))
    })?;

    protected(
        &mut server,
        "/api/status",
        Method::Get,
        device,
        |device, _| Answer::ok(status(device)),
    )?;
    protected(
        &mut server,
        "/api/settings",
        Method::Get,
        device,
        |device, _| Answer::ok(device.with_settings(web::settings)),
    )?;
    protected(
        &mut server,
        "/api/settings",
        Method::Post,
        device,
        |device, request| {
            body(request).map_or_else(|refusal| refusal, |change| set(device, change))
        },
    )?;
    protected(
        &mut server,
        "/api/action",
        Method::Post,
        device,
        |device, request| {
            body(request).map_or_else(|refusal| refusal, |action| run(device, action))
        },
    )?;
    let target = Arc::clone(device);
    server.ws_handler("/live", None, move |socket| -> Result<(), EspError> {
        if socket.is_new() {
            if let Err(reason) = listen(&target, socket) {
                live::refuse(socket, reason)?;
            }
        } else if !socket.is_closed() {
            // The page never sends anything.
            live::close(socket);
        }
        Ok(())
    })?;
    Ok(server)
}

fn listen(device: &Device, socket: &EspHttpWsConnection) -> Result<(), &'static str> {
    let header = |name| live::header(socket, name);
    if !web::is_own_page(header(c"Origin").as_deref(), header(c"Host").as_deref()) {
        return Err("Not allowed for other pages");
    }
    let logged_in = || device.sessions().is_logged_in(header(c"Cookie").as_deref());
    if has_password(device) && !logged_in() {
        return Err("Login needed");
    }
    if !device.with_settings(|settings| settings.live()) {
        return Err(device::LIVE_OFF);
    }
    device.live.start(socket)
}

/// Adds a handler that needs a login if a password is set.
fn protected(
    server: &mut EspHttpServer<'static>,
    path: &str,
    method: Method,
    device: &Arc<Device>,
    handler: impl Fn(&Arc<Device>, &mut HttpRequest<'_, '_>) -> Answer + Send + 'static,
) -> Result<()> {
    let device = Arc::clone(device);
    server.fn_handler(path, method, move |mut request| {
        let answer = if has_password(&device) && !is_logged_in(&device, &request) {
            Answer::error(401, "login needed")
        } else {
            handler(&device, &mut request)
        };
        send(request, answer)
    })?;
    Ok(())
}

fn has_password(device: &Device) -> bool {
    device.with_settings(|settings| !settings.get(&WEB_PASSWORD).is_empty())
}

fn is_logged_in(device: &Device, request: &HttpRequest<'_, '_>) -> bool {
    device.sessions().is_logged_in(request.header("Cookie"))
}

/// Reads a request that wants to change something.
fn body<T: for<'a> Deserialize<'a>>(request: &mut HttpRequest<'_, '_>) -> Result<T, Answer> {
    if request.header(OWN_PAGE_HEADER).is_none() {
        return Err(Answer::error(
            403,
            format!("needs the header {OWN_PAGE_HEADER}"),
        ));
    }
    let mut body = vec![0; LONGEST_BODY];
    let mut len = 0;
    loop {
        match request.read(&mut body[len..]) {
            Ok(0) => break,
            Ok(count) => len += count,
            Err(error) => return Err(Answer::error(400, error)),
        }
        if len == body.len() {
            return Err(Answer::error(413, "too long"));
        }
    }
    serde_json::from_slice(&body[..len]).map_err(|error| Answer::error(400, error))
}

fn send(request: HttpRequest<'_, '_>, answer: Answer) -> Result<()> {
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Cache-Control", "no-store"),
    ];
    if let Some(cookie) = &answer.cookie {
        headers.push(("Set-Cookie", cookie));
    }
    let body = answer.body.to_string();
    request
        .into_response(answer.status, None, &headers)?
        .write_all(body.as_bytes())?;
    Ok(())
}

fn log_in(device: &Device, login: Login) -> Answer {
    let stored = device.with_settings(|settings| settings.get(&WEB_PASSWORD).to_owned());
    if stored.is_empty() {
        return Answer::ok(Value::Null);
    }
    let result = device
        .sessions()
        .login(uptime(), &login.password, &stored, crate::random());
    match result {
        Ok(cookie) => Answer {
            cookie: Some(cookie),
            ..Answer::ok(Value::Null)
        },
        Err(LoginError::WrongPassword) => Answer::error(403, "Wrong password"),
        Err(LoginError::TooFast) => Answer::error(429, "Wait a second, then try again"),
    }
}

fn set(device: &Device, change: Change) -> Answer {
    let Some(setting) = settings::find(&change.name) else {
        return Answer::error(404, "unknown setting");
    };
    match device.set(setting, &change.value) {
        Ok(()) => Answer::ok(Value::Null),
        Err(error) => Answer::error(400, format!("{error:#}")),
    }
}

fn run(device: &Arc<Device>, action: Action) -> Answer {
    let result = match action {
        Action::Restart => device::soon(|| device::restart()),
        Action::WifiConnect => {
            let device = Arc::clone(device);
            device::soon(move || {
                if let Err(error) = device.wifi_connect() {
                    log::error!("Wi-Fi: {error:#}");
                }
            })
        }
    };
    match result {
        Ok(()) => Answer::ok(Value::Null),
        Err(error) => Answer::error(500, format!("{error:#}")),
    }
}

fn status(device: &Device) -> Value {
    let level = device.mic.take_level(Reader::Web);
    let (ip, access_point) = {
        let wifi = device.wifi();
        (wifi.ip(), wifi.access_point())
    };
    let (ssid, stream_password) = device.with_settings(|settings| {
        let password = settings.rtsp().password_hash;
        (settings.get(&WIFI_SSID).to_owned(), password.is_some())
    });
    let memory = internal_ram();
    let streams = device.rtsp.iter().flat_map(|server| {
        let port = server.address().port();
        server.status().map(move |stream| {
            json!({
                "port": port,
                "path": stream.path,
                "listeners": stream.clients,
                "lost": stream.dropped_packets,
            })
        })
    });
    json!({
        "board": BOARD.name,
        "version": env!("CARGO_PKG_VERSION"),
        "uptime": uptime().as_secs(),
        "wifi": {
            "name": ssid,
            "ip": ip.unwrap_or(Ipv4Addr::UNSPECIFIED).to_string(),
            "signal": access_point.as_ref().map(|found| found.signal),
            "channel": access_point.as_ref().map(|found| found.channel),
        },
        "ram": {
            "free": memory.free,
            "lowest": memory.lowest_free,
            "ok": memory.meets_target(),
        },
        "mic": {
            "name": device.mic.name(),
            "rate": device.live.sample_rate(),
            "average": level.average_db(),
            "peak": level.peak_db(),
            "tooLoud": level.is_too_loud(),
            "problem": level.problem(),
            "testTone": device.with_settings(|settings| settings.mic0().test_tone),
        },
        "streams": streams.collect::<Vec<_>>(),
        "streamPassword": stream_password,
        "webPassword": has_password(device),
    })
}

fn uptime() -> Duration {
    // SAFETY: plain query.
    Duration::from_micros(unsafe { sys::esp_timer_get_time() } as u64)
}
