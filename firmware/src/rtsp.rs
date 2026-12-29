//! Streams the microphone with the library `rtsp-server-rs`.

use std::net::Ipv4Addr;

use anyhow::Result;
use espear_core::rtsp::RtspSettings;
use rtsp_server::{
    AudioFormat, AudioInput, Password, RtspServer, ServerConfig, ServerHandle, Stream,
};

use crate::with_thread_name;

pub const USER: &str = "espear";
const PACKET_MS: u8 = 10;
/// Above console and web server, below the microphone
const PRIORITY: u8 = 10;

/// The stream of one microphone, and the input that takes its samples.
pub fn stream(sample_rate: u32, settings: &RtspSettings) -> (Stream, AudioInput) {
    Stream::new()
        .packet_ms(PACKET_MS)
        .buffer_ms(settings.buffer_ms)
        .audio_input(AudioFormat {
            sample_rate,
            channels: 1,
        })
}

/// The network has to be started before.
pub fn start(path: &str, stream: Stream, settings: &RtspSettings) -> Result<ServerHandle> {
    let mut server = RtspServer::new(ServerConfig {
        address: (Ipv4Addr::UNSPECIFIED, settings.port).into(),
        max_clients: settings.clients,
        password: password(settings),
        ..Default::default()
    });
    server.add(path, stream)?;
    Ok(with_thread_name(c"rtsp", PRIORITY, || server.start())??)
}

pub fn password(settings: &RtspSettings) -> Option<Password> {
    settings.password_hash.map(Password::from_hash)
}
