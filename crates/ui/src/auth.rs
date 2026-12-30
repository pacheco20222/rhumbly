//! Per-session bearer authentication with constant-time validation (§6).

use crate::UiError;
use std::fmt;

/// Raw entropy byte length for one session token (256 bits).
pub const TOKEN_ENTROPY_BYTES: usize = 32;
/// Lowercase hexadecimal string length of one session token.
pub const TOKEN_HEX_LEN: usize = TOKEN_ENTROPY_BYTES * 2;

/// High-entropy per-session bearer token.
#[derive(Clone)]
pub struct SessionToken {
    hex: [u8; TOKEN_HEX_LEN],
}

impl SessionToken {
    /// Generates a fresh 256-bit random token from the OS CSPRNG.
    pub fn generate() -> Result<Self, UiError> {
        let mut raw = [0_u8; TOKEN_ENTROPY_BYTES];
        read_os_entropy(&mut raw)?;
        Ok(Self::from_bytes(raw))
    }

    /// Encodes 32 raw entropy bytes into lowercase hexadecimal.
    pub fn from_bytes(raw: [u8; TOKEN_ENTROPY_BYTES]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut hex = [0_u8; TOKEN_HEX_LEN];
        for (index, byte) in raw.into_iter().enumerate() {
            hex[index * 2] = HEX[usize::from(byte >> 4)];
            hex[index * 2 + 1] = HEX[usize::from(byte & 0x0F)];
        }
        Self { hex }
    }

    /// Returns the 64-character lowercase hexadecimal token string.
    pub fn as_str(&self) -> &str {
        // `from_bytes` writes only ASCII hexadecimal characters.
        std::str::from_utf8(&self.hex).unwrap_or_default()
    }

    /// Verifies `candidate` in constant time against this session token.
    pub fn matches(&self, candidate: &str) -> bool {
        ct_eq(&self.hex, candidate.as_bytes())
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionToken([REDACTED])")
    }
}

/// Compares two byte slices in constant time with respect to their contents.
pub fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&lhs, &rhs) in left.iter().zip(right.iter()) {
        diff |= lhs ^ rhs;
    }
    std::hint::black_box(diff) == 0
}

/// Extracts a single `Authorization: Bearer <token>` header value.
/// Duplicate `Authorization` headers are rejected to prevent ambiguity.
pub fn extract_bearer_token(headers: &[(String, String)]) -> Option<&str> {
    let mut found: Option<&str> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("authorization") {
            continue;
        }
        if found.is_some() {
            return None;
        }
        let trimmed = value.trim();
        let (scheme, token) = trimmed.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let token = token.trim();
        if token.is_empty() || token.contains(char::is_whitespace) {
            return None;
        }
        found = Some(token);
    }
    found
}

#[cfg(unix)]
fn read_os_entropy(dest: &mut [u8; TOKEN_ENTROPY_BYTES]) -> Result<(), UiError> {
    use std::{fs::File, io::Read};
    let mut file = File::open("/dev/urandom").map_err(UiError::EntropyUnavailable)?;
    file.read_exact(dest).map_err(UiError::EntropyUnavailable)
}

#[cfg(windows)]
fn read_os_entropy(dest: &mut [u8; TOKEN_ENTROPY_BYTES]) -> Result<(), UiError> {
    getrandom::fill(dest)
        .map_err(|error| UiError::EntropyUnavailable(std::io::Error::other(error.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_eq_checks_equality_and_length() {
        assert!(ct_eq(b"abcdef", b"abcdef"));
        assert!(!ct_eq(b"abcdef", b"abcdeg"));
        assert!(!ct_eq(b"abcdef", b"abcde"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn token_generation_produces_unique_64_hex_chars() {
        let first = SessionToken::generate().expect("entropy");
        let second = SessionToken::generate().expect("entropy");
        assert_eq!(first.as_str().len(), TOKEN_HEX_LEN);
        assert!(first.as_str().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first.as_str(), second.as_str());
        assert!(first.matches(first.as_str()));
        assert!(!first.matches(second.as_str()));
    }

    #[test]
    fn extract_bearer_rejects_duplicates_and_non_bearer() {
        let valid = vec![("Authorization".into(), "Bearer abc123".into())];
        assert_eq!(extract_bearer_token(&valid), Some("abc123"));

        let dup = vec![
            ("Authorization".into(), "Bearer abc123".into()),
            ("authorization".into(), "Bearer abc123".into()),
        ];
        assert_eq!(extract_bearer_token(&dup), None);

        let basic = vec![("Authorization".into(), "Basic abc123".into())];
        assert_eq!(extract_bearer_token(&basic), None);
    }
}
