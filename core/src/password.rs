//! Password of the web interface. Only a salted, slow hash is stored.

use pbkdf2::pbkdf2_hmac;
use sha2::Sha256;

/// Slows down guessing for somebody who has read the flash. A login should
/// still take less than a second.
const ROUNDS: u32 = 5000;

/// `salt` has to be random.
pub fn hash(password: &str, salt: [u8; 8]) -> String {
    let mut key = [0; 16];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, ROUNDS, &mut key);
    format!("{}:{}", to_hex(&salt), to_hex(&key))
}

/// A damaged hash fits no password.
pub fn is_correct(password: &str, stored: &str) -> bool {
    let salt = stored.split(':').next().unwrap_or_default();
    match from_hex(salt) {
        Some(salt) => hash(password, salt) == stored,
        None => false,
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; N];
    for (n, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * n..2 * n + 2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_password_fits() {
        let stored = hash("secret", [1; 8]);
        assert!(is_correct("secret", &stored));
        assert!(!is_correct("Secret", &stored));
        assert!(!is_correct("", &stored));
        assert_ne!(stored, hash("secret", [2; 8]));
        for damaged in ["", ":", "xx", &stored[1..], &stored[..40]] {
            assert!(!is_correct("secret", damaged), "{damaged}");
        }
    }

    #[test]
    fn hex_survives() {
        let bytes: [u8; 16] = std::array::from_fn(|n| n as u8 * 16);
        assert_eq!(from_hex(&to_hex(&bytes)), Some(bytes));
        assert_eq!(from_hex::<1>("+1"), None);
        assert_eq!(from_hex::<1>("1"), None);
        assert_eq!(from_hex::<1>("ü"), None);
    }
}
