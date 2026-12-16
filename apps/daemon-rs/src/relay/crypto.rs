//! NaCl `box` primitives, byte-compatible with `packages/relay/src/crypto.ts` (tweetnacl).
//!
//! - Key exchange: X25519, then HSalsa20 with a zero nonce (`nacl.box.before`).
//! - Encryption: XSalsa20-Poly1305 (`nacl.box.after`), bundle `[nonce 24][tag 16][ciphertext]`.

use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine};
use salsa20::cipher::consts::U10;
use subtle::ConstantTimeEq;
use xsalsa20poly1305::aead::generic_array::GenericArray;
use xsalsa20poly1305::aead::{AeadInPlace, KeyInit};
use xsalsa20poly1305::XSalsa20Poly1305;

pub const KEY_LENGTH: usize = 32;
pub const NONCE_LENGTH: usize = 24;
pub const TAG_LENGTH: usize = 16;
/// Nonce plus Poly1305 tag: what `encrypt` adds to the plaintext.
pub const ENCRYPTED_PAYLOAD_OVERHEAD_BYTES: usize = NONCE_LENGTH + TAG_LENGTH;

pub type Key = [u8; KEY_LENGTH];

#[derive(Clone)]
pub struct KeyPair {
    pub public_key: Key,
    pub secret_key: Key,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoError(pub &'static str);

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for CryptoError {}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::getrandom(&mut out).expect("secure PRNG unavailable");
    out
}

/// `nacl.box.keyPair.fromSecretKey`: the public key is X25519(secret, basepoint).
pub fn key_pair_from_secret(secret_key: Key) -> KeyPair {
    let public_key = x25519_dalek::x25519(secret_key, x25519_dalek::X25519_BASEPOINT_BYTES);
    KeyPair {
        public_key,
        secret_key,
    }
}

pub fn generate_key_pair() -> KeyPair {
    key_pair_from_secret(random_bytes())
}

pub fn export_key(key: &Key) -> String {
    STANDARD.encode(key)
}

/// Strict like `importPublicKey`: canonical padded standard base64 of exactly 32 bytes.
pub fn import_public_key(b64: &str) -> Result<Key, CryptoError> {
    const ERR: CryptoError = CryptoError("Invalid public key encoding");
    let bytes = STANDARD.decode(b64).map_err(|_| ERR)?;
    if STANDARD.encode(&bytes) != b64 {
        return Err(ERR);
    }
    bytes
        .try_into()
        .map_err(|_| CryptoError("Invalid public key length (expected 32)"))
}

pub fn import_secret_key(b64: &str) -> Result<Key, CryptoError> {
    let bytes =
        lenient_base64_decode(b64).map_err(|_| CryptoError("Invalid secret key encoding"))?;
    bytes
        .try_into()
        .map_err(|_| CryptoError("Invalid secret key length (expected 32)"))
}

/// `nacl.box.before` after rejecting an all-zero X25519 result (low-order peer key).
pub fn derive_shared_key(our_secret: &Key, peer_public: &Key) -> Result<Key, CryptoError> {
    let raw = x25519_dalek::x25519(*our_secret, *peer_public);
    if bool::from(raw.ct_eq(&[0u8; 32])) {
        return Err(CryptoError("Invalid peer public key"));
    }
    let k = salsa20::hsalsa::<U10>(GenericArray::from_slice(&raw), &GenericArray::default());
    Ok(k.into())
}

/// Encrypt with an explicit nonce. Only tests and vectors should pick the nonce.
pub fn encrypt_with_nonce(shared: &Key, nonce: &[u8; NONCE_LENGTH], plaintext: &[u8]) -> Vec<u8> {
    let cipher = XSalsa20Poly1305::new(GenericArray::from_slice(shared));
    let mut body = plaintext.to_vec();
    let tag = cipher
        .encrypt_in_place_detached(GenericArray::from_slice(nonce), b"", &mut body)
        .expect("xsalsa20poly1305 encrypt");
    let mut out = Vec::with_capacity(ENCRYPTED_PAYLOAD_OVERHEAD_BYTES + body.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&tag);
    out.extend_from_slice(&body);
    out
}

pub fn encrypt(shared: &Key, plaintext: &[u8]) -> Vec<u8> {
    encrypt_with_nonce(shared, &random_bytes(), plaintext)
}

pub fn decrypt(shared: &Key, bundle: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if bundle.len() < NONCE_LENGTH {
        return Err(CryptoError("Ciphertext bundle too short"));
    }
    let failed = CryptoError("Decryption failed");
    let (nonce, rest) = bundle.split_at(NONCE_LENGTH);
    if rest.len() < TAG_LENGTH {
        return Err(failed);
    }
    let (tag, body) = rest.split_at(TAG_LENGTH);
    let cipher = XSalsa20Poly1305::new(GenericArray::from_slice(shared));
    let mut out = body.to_vec();
    cipher
        .decrypt_in_place_detached(
            GenericArray::from_slice(nonce),
            b"",
            &mut out,
            GenericArray::from_slice(tag),
        )
        .map_err(|_| failed)?;
    Ok(out)
}

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// `base64ToArrayBuffer`: trims, accepts url-safe characters and missing padding.
pub fn lenient_base64_decode(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let normalized: String = input
        .trim()
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    LENIENT.decode(normalized)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// `base64EncryptedWireByteLength`.
pub fn base64_encrypted_wire_byte_length(plaintext_bytes: usize) -> usize {
    4 * (plaintext_bytes + ENCRYPTED_PAYLOAD_OVERHEAD_BYTES).div_ceil(3)
}

/// `maxBase64EncryptedPlaintextByteLength`.
pub fn max_base64_encrypted_plaintext_byte_length(wire_bytes: usize) -> isize {
    ((wire_bytes / 4) * 3) as isize - ENCRYPTED_PAYLOAD_OVERHEAD_BYTES as isize
}
