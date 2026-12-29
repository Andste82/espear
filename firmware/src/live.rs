//! Live audio for one browser over a WebSocket: 16-bit samples, little endian.
//! A text message is the reason why there is no more audio. It is no close frame,
//! because ESP-IDF sends a second one, and browsers then hide the reason.

use std::{
    ffi::CStr,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use esp_idf_svc::{
    http::server::ws::{EspHttpWsConnection, EspHttpWsDetachedSender},
    sys::{self, EspError},
    ws::FrameType,
};
use espear_core::live::LiveBuffer;

use crate::with_thread_name;

/// Has to cover short interruptions of the Wi-Fi. Only used while somebody
/// listens.
const BUFFER_MS: u32 = 200;
const PACKET_MS: u32 = 20;
/// Without audio, how often to look whether the browser is still there
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const STACK: usize = 4 * 1024;
/// Like the web server, which does the sending
const PRIORITY: u8 = 5;

pub struct Live {
    sample_rate: u32,
    listener: Mutex<Option<Listener>>,
    ready: Condvar,
}

struct Listener {
    buffer: LiveBuffer,
    /// Why the thread has to end
    stopped: Option<&'static str>,
}

enum Next {
    Packet,
    Nothing,
    Stop(&'static str),
}

impl Live {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            listener: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Never waits for the network.
    pub fn write(&self, samples: &[i16]) {
        if let Some(listener) = self.lock().as_mut() {
            listener.buffer.write(samples);
            self.ready.notify_one();
        }
    }

    /// Sends to this browser until it leaves. The error is meant for its user.
    pub fn start(self: &Arc<Self>, socket: &EspHttpWsConnection) -> Result<(), &'static str> {
        const FAILED: &str = "The device has too little memory left";
        let session = Session::new(socket).ok_or("The connection is closed")?;
        let mut listener = self.lock();
        if listener.is_some() {
            return Err("Somebody else is listening already");
        }
        *listener = Some(Listener {
            buffer: LiveBuffer::new(self.samples(BUFFER_MS)).map_err(|_| FAILED)?,
            stopped: None,
        });
        drop(listener);

        let live = Arc::clone(self);
        let thread = with_thread_name(c"live", PRIORITY, || {
            thread::Builder::new()
                .stack_size(STACK)
                .spawn(move || live.send_to(session))
        });
        if !matches!(thread, Ok(Ok(_))) {
            *self.lock() = None;
            return Err(FAILED);
        }
        Ok(())
    }

    /// Ends the connection to the current listener, if there is one.
    pub fn stop(&self, reason: &'static str) {
        if let Some(listener) = self.lock().as_mut() {
            listener.stopped = Some(reason);
            self.ready.notify_one();
        }
    }

    fn send_to(&self, mut session: Session) {
        log::info!("Live audio: a browser is listening");
        let mut packet = vec![0; self.samples(PACKET_MS)];
        let mut since_check = 0;
        while !session.sender.is_closed() {
            match self.next(&mut packet) {
                Next::Packet => {
                    if session.send(&packet).is_err() {
                        session.close();
                        break;
                    }
                }
                Next::Nothing => {}
                Next::Stop(reason) => {
                    let _ = session
                        .sender
                        .send(FrameType::Text(false), reason.as_bytes());
                    session.close();
                    break;
                }
            }
            since_check += PACKET_MS;
            if since_check >= 1000 {
                since_check = 0;
                session.keep();
            }
        }
        let lost = self.lock().take().map_or(0, |last| last.buffer.lost());
        let lost_ms = lost * 1000 / u64::from(self.sample_rate);
        log::info!("Live audio: the browser has left, {lost_ms} ms were lost");
    }

    fn next(&self, packet: &mut [i16]) -> Next {
        let mut current = self.lock();
        loop {
            match current.as_mut() {
                None => return Next::Stop("Stopped"),
                Some(listener) => {
                    if let Some(reason) = listener.stopped {
                        return Next::Stop(reason);
                    }
                    if listener.buffer.read(packet) {
                        return Next::Packet;
                    }
                }
            }
            let (guard, wait) = self
                .ready
                .wait_timeout(current, CHECK_INTERVAL)
                .unwrap_or_else(PoisonError::into_inner);
            if wait.timed_out() {
                return Next::Nothing;
            }
            current = guard;
        }
    }

    fn samples(&self, ms: u32) -> usize {
        (self.sample_rate * ms / 1000) as usize
    }

    fn lock(&self) -> MutexGuard<'_, Option<Listener>> {
        self.listener.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Header of the request that opened the WebSocket. `EspHttpWsConnection` does
/// not offer them.
pub fn header(socket: &EspHttpWsConnection, name: &CStr) -> Option<String> {
    let EspHttpWsConnection::New(_, request) = *socket else {
        return None;
    };
    // SAFETY: the request is valid as long as `socket`, and the buffer has room
    // for the value and the final zero.
    let value = unsafe {
        let len = sys::httpd_req_get_hdr_value_len(request, name.as_ptr());
        let mut value = vec![0_u8; len + 1];
        let result = sys::httpd_req_get_hdr_value_str(
            request,
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
        );
        if result != sys::ESP_OK {
            return None;
        }
        value.truncate(len);
        value
    };
    String::from_utf8(value).ok()
}

/// Tells the browser why it gets no audio.
pub fn refuse(socket: &mut EspHttpWsConnection, reason: &str) -> Result<(), EspError> {
    socket.send(FrameType::Text(false), reason.as_bytes())?;
    close(socket);
    Ok(())
}

pub fn close(socket: &EspHttpWsConnection) {
    if let Some(session) = Session::new(socket) {
        session.close();
    }
}

struct Session {
    server: sys::httpd_handle_t,
    sender: EspHttpWsDetachedSender,
}

// SAFETY: ESP-IDF allows the calls below from every thread, and the web server
// is never stopped.
unsafe impl Send for Session {}

impl Session {
    fn new(socket: &EspHttpWsConnection) -> Option<Self> {
        let (EspHttpWsConnection::New(server, _) | EspHttpWsConnection::Receiving(server, _, _)) =
            *socket
        else {
            return None;
        };
        let sender = socket.create_detached_sender().ok()?;
        Some(Self { server, sender })
    }

    fn send(&mut self, samples: &[i16]) -> Result<(), EspError> {
        // SAFETY: i16 has no padding, and the chips are little endian.
        let bytes =
            unsafe { std::slice::from_raw_parts(samples.as_ptr().cast(), size_of_val(samples)) };
        self.sender.send(FrameType::Binary(false), bytes)
    }

    /// With many connections, the web server closes the one that was unused for
    /// the longest time, and does not count sending as use.
    fn keep(&self) {
        // SAFETY: see above, an unknown session is only an error.
        unsafe { sys::httpd_sess_update_lru_counter(self.server, self.sender.session()) };
    }

    fn close(&self) {
        // SAFETY: see above, an unknown session is only an error.
        unsafe { sys::httpd_sess_trigger_close(self.server, self.sender.session()) };
    }
}
