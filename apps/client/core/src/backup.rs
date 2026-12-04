//! Sealing an app-data backup under a one-time code, so it can travel as a file, pasted text or
//! a QR/link to another device (the phone app).
//!
//! - The code: 12 characters from a 32-letter alphabet with no look-alikes (60 bits), shown as
//!   `ABCD-EFGH-JKLM`. Case, spaces and dashes are ignored when typed back.
//! - The key: PBKDF2-HMAC-SHA256 over the code with a random salt.
//! - The payload: deflated, then XSalsa20-Poly1305 with a random nonce.
//! - The envelope: `fbk1.` + url-safe base64 of `iterations (u32 BE) | salt (16) | nonce (24) |
//!   ciphertext`. A wrong code and a damaged envelope both fail authentication.
//!
//! The payload is opaque here; the UI owns its schema and version.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::Sha256;
use xsalsa20poly1305::aead::{Aead, KeyInit};
use xsalsa20poly1305::XSalsa20Poly1305;

use crate::crypto::{self, NONCE_LENGTH};

pub const PREFIX: &str = "fbk1.";
/// The deep link a backup rides in: `frogg-next://backup?d=<envelope>`.
pub const LINK_PREFIX: &str = "frogg-next://backup?d=";
pub const CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const CODE_LEN: usize = 12;
pub const ITERATIONS: u32 = 200_000;
/// An envelope asking for more than this is refused rather than tying the UI up.
const MAX_ITERATIONS: u32 = 2_000_000;
const SALT_LEN: usize = 16;
const HEADER_LEN: usize = 4 + SALT_LEN + NONCE_LENGTH;
/// Inflated payloads larger than this are refused.
const MAX_PLAINTEXT: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    #[error("This isn't a Frogg backup")]
    Malformed,
    #[error("This backup needs a newer version of Frogg")]
    UnsupportedVersion,
    #[error("Wrong code, or the backup was changed")]
    WrongCode,
    #[error("The code should be {CODE_LEN} letters and digits")]
    BadCode,
    #[error("The backup is too large")]
    TooLarge,
    #[error("No secure random source")]
    Random,
}

/// A fresh one-time code, formatted `ABCD-EFGH-JKLM`.
pub fn new_code() -> Result<String, BackupError> {
    let bytes = crypto::random_bytes::<CODE_LEN>().map_err(|_| BackupError::Random)?;
    // 256 is a multiple of 32, so `% 32` is unbiased.
    let raw: String = bytes
        .iter()
        .map(|b| CODE_ALPHABET[(*b % 32) as usize] as char)
        .collect();
    Ok(format_code(&raw))
}

fn format_code(raw: &str) -> String {
    raw.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// The code as typed, reduced to its 12 alphabet characters.
pub fn normalize_code(input: &str) -> Result<String, BackupError> {
    let raw: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if raw.len() != CODE_LEN || !raw.bytes().all(|b| CODE_ALPHABET.contains(&b)) {
        return Err(BackupError::BadCode);
    }
    Ok(raw)
}

fn derive(code: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(code.as_bytes(), salt, iterations, &mut key);
    key
}

/// Seals `plaintext` under `code` (any formatting [`normalize_code`] accepts).
pub fn seal(code: &str, plaintext: &[u8]) -> Result<String, BackupError> {
    seal_with(code, plaintext, ITERATIONS)
}

pub fn seal_with(code: &str, plaintext: &[u8], iterations: u32) -> Result<String, BackupError> {
    if plaintext.len() > MAX_PLAINTEXT {
        return Err(BackupError::TooLarge);
    }
    let code = normalize_code(code)?;
    let salt = crypto::random_bytes::<SALT_LEN>().map_err(|_| BackupError::Random)?;
    let nonce = crypto::random_bytes::<NONCE_LENGTH>().map_err(|_| BackupError::Random)?;
    let key = derive(&code, &salt, iterations);
    let packed = miniz_oxide::deflate::compress_to_vec(plaintext, 9);
    let ct = XSalsa20Poly1305::new((&key).into())
        .encrypt((&nonce).into(), packed.as_slice())
        .map_err(|_| BackupError::Malformed)?;
    let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
    out.extend_from_slice(&iterations.to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(out)))
}

/// Opens an envelope sealed by [`seal`]. `sealed` may be the envelope, a backup link, or a
/// file or paste that contains one.
pub fn open(code: &str, sealed: &str) -> Result<Vec<u8>, BackupError> {
    let envelope = extract(sealed).ok_or(BackupError::Malformed)?;
    let body = envelope.strip_prefix(PREFIX).ok_or_else(|| {
        if envelope.starts_with("fbk") {
            BackupError::UnsupportedVersion
        } else {
            BackupError::Malformed
        }
    })?;
    let code = normalize_code(code)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| BackupError::Malformed)?;
    if bytes.len() < HEADER_LEN {
        return Err(BackupError::Malformed);
    }
    let iterations = u32::from_be_bytes(bytes[..4].try_into().map_err(|_| BackupError::Malformed)?);
    if iterations == 0 || iterations > MAX_ITERATIONS {
        return Err(BackupError::Malformed);
    }
    let salt = &bytes[4..4 + SALT_LEN];
    let nonce: &[u8; NONCE_LENGTH] = bytes[4 + SALT_LEN..HEADER_LEN]
        .try_into()
        .map_err(|_| BackupError::Malformed)?;
    let key = derive(&code, salt, iterations);
    let packed = XSalsa20Poly1305::new((&key).into())
        .decrypt(nonce.into(), &bytes[HEADER_LEN..])
        .map_err(|_| BackupError::WrongCode)?;
    miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, MAX_PLAINTEXT)
        .map_err(|_| BackupError::TooLarge)
}

/// The envelope inside `text`: itself, a `frogg-next://backup?d=` link, or the first token in a
/// file or paste that looks like one. Any `fbkN.` version is returned so [`open`] can say a
/// newer one is unsupported.
pub fn extract(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .strip_prefix(LINK_PREFIX)
        .or_else(|| text.strip_prefix("frogg-next:backup?d="))
        .unwrap_or(text);
    let start = text.find("fbk")?;
    let token: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let (ver, body) = token[3..].split_once('.')?;
    (!ver.is_empty() && ver.chars().all(|c| c.is_ascii_digit()) && !body.is_empty())
        .then_some(token)
}

/// Whether `url` is a backup deep link.
pub fn is_backup_url(url: &str) -> bool {
    url.starts_with(LINK_PREFIX) || url.starts_with("frogg-next:backup?d=")
}

pub fn link(sealed: &str) -> String {
    format!("{LINK_PREFIX}{sealed}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: u32 = 1_000;

    #[test]
    fn codes_are_well_formed_and_normalise() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), CODE_LEN + 2);
        assert_eq!(code.matches('-').count(), 2);
        let raw = normalize_code(&code).unwrap();
        assert_eq!(
            normalize_code(&format!(" {} ", raw.to_lowercase())).unwrap(),
            raw
        );
        assert_eq!(normalize_code("abcd efgh-jkmn").unwrap(), "ABCDEFGHJKMN");
        assert_eq!(normalize_code("ABCD-EFGH-JKM"), Err(BackupError::BadCode));
        // 0, 1, I and O are not in the alphabet.
        assert_eq!(normalize_code("ABCD-EFGH-JKM0"), Err(BackupError::BadCode));
    }

    #[test]
    fn seal_and_open_round_trip() {
        let code = new_code().unwrap();
        let data = br#"{"hosts":[{"id":"h1","serverId":"s1"}]}"#.repeat(20);
        let sealed = seal_with(&code, &data, FAST).unwrap();
        assert!(sealed.starts_with(PREFIX));
        assert!(sealed.len() < data.len(), "deflate shrinks repetitive JSON");
        assert_eq!(open(&code, &sealed).unwrap(), data);
        // Through a link, a file with whitespace, and a lower-case code.
        assert_eq!(open(&code.to_lowercase(), &link(&sealed)).unwrap(), data);
        assert_eq!(open(&code, &format!("\n  {sealed}\n")).unwrap(), data);
    }

    #[test]
    fn wrong_code_fails() {
        let sealed = seal_with("AAAA-BBBB-CCCC", b"secret", FAST).unwrap();
        assert_eq!(open("AAAA-BBBB-CCCD", &sealed), Err(BackupError::WrongCode));
        assert_eq!(open("nope", &sealed), Err(BackupError::BadCode));
    }

    #[test]
    fn tampering_fails() {
        let sealed = seal_with("AAAA-BBBB-CCCC", b"secret payload", FAST).unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(&sealed[PREFIX.len()..]).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let bad = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(&bytes));
        assert_eq!(open("AAAA-BBBB-CCCC", &bad), Err(BackupError::WrongCode));
    }

    #[test]
    fn rejects_other_envelopes() {
        assert_eq!(open("AAAA-BBBB-CCCC", "hello"), Err(BackupError::Malformed));
        assert_eq!(
            open("AAAA-BBBB-CCCC", "fbk1.!!"),
            Err(BackupError::Malformed)
        );
        assert_eq!(
            open("AAAA-BBBB-CCCC", "fbk2.AAAA"),
            Err(BackupError::UnsupportedVersion)
        );
        assert_eq!(
            open("AAAA-BBBB-CCCC", "fbk1.AAAA"),
            Err(BackupError::Malformed)
        );
    }

    #[test]
    fn extracts_and_recognises_links() {
        assert_eq!(extract("x fbk1.abc_-9 y").as_deref(), Some("fbk1.abc_-9"));
        assert_eq!(extract(&link("fbk1.zz")).as_deref(), Some("fbk1.zz"));
        assert!(extract("fbk.zz").is_none());
        assert!(is_backup_url(&link("fbk1.zz")));
        assert!(!is_backup_url("frogg-next://pair?x"));
    }
}
