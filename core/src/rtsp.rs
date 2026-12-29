//! Settings of the RTSP server.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtspSettings {
    pub port: u16,
    pub clients: usize,
    pub buffer_ms: u16,
    /// `None` lets everybody listen.
    pub password_hash: Option<[u8; 16]>,
}

pub fn format_hash(hash: &[u8; 16]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_hash(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.is_ascii() {
        return None;
    }
    let mut hash = [0; 16];
    for (n, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * n..2 * n + 2], 16).ok()?;
    }
    Some(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_survives_as_text() {
        let hash = std::array::from_fn(|n| n as u8 * 16);
        assert_eq!(parse_hash(&format_hash(&hash)), Some(hash));
        assert_eq!(parse_hash("12"), None);
        assert_eq!(parse_hash(&"x".repeat(32)), None);
    }
}
