//! Settings of the RTSP server.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtspSettings {
    pub port: u16,
    pub clients: usize,
    pub buffer_ms: u16,
    /// `None` lets everybody listen.
    pub password_hash: Option<[u8; 16]>,
}
