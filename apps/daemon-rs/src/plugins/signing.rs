//! Port of `plugins/signing.ts`: ed25519 over raw 32-byte keys in base64 (public key raw,
//! private key the seed), sha256 hex.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPair {
    pub public_key: String,
    pub private_key: String,
}

#[derive(Debug)]
pub struct KeyError(pub String);

impl std::error::Error for KeyError {}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Base64 of exactly 32 bytes, canonical (re-encodes to the same text), like `decodeRaw32`.
fn decode_raw32(b64: &str, what: &str) -> Result<[u8; 32], KeyError> {
    let t = b64.trim();
    let err = || KeyError(format!("{what} must be base64 of 32 raw bytes"));
    let raw = B64.decode(t).map_err(|_| err())?;
    if raw.len() != 32 || B64.encode(&raw) != t {
        return Err(err());
    }
    Ok(raw.try_into().expect("checked length"))
}

pub fn generate_key_pair() -> KeyPair {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).expect("OS randomness");
    let key = SigningKey::from_bytes(&seed);
    KeyPair {
        public_key: B64.encode(key.verifying_key().as_bytes()),
        private_key: B64.encode(seed),
    }
}

pub fn public_key_from_private_key(private_b64: &str) -> Result<String, KeyError> {
    let key = SigningKey::from_bytes(&decode_raw32(private_b64, "private key")?);
    Ok(B64.encode(key.verifying_key().as_bytes()))
}

/// Detached signature over `data`, base64.
pub fn sign_index(data: &[u8], private_b64: &str) -> Result<String, KeyError> {
    let key = SigningKey::from_bytes(&decode_raw32(private_b64, "private key")?);
    Ok(B64.encode(key.sign(data).to_bytes()))
}

/// True only for a valid signature of `data` under `public_b64`.
pub fn verify_index_signature(data: &[u8], signature_b64: &str, public_b64: &str) -> bool {
    let Ok(pk) = decode_raw32(public_b64, "public key") else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&pk) else {
        return false;
    };
    let Ok(sig) = B64.decode(signature_b64.trim()) else {
        return false;
    };
    let Ok(sig) = <[u8; 64]>::try_from(sig.as_slice()) else {
        return false;
    };
    key.verify(data, &Signature::from_bytes(&sig)).is_ok()
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn is_valid_public_key(b64: &str) -> bool {
    decode_raw32(b64, "public key").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Generated with Node's signing.ts (signPluginIndex over "frogg-index").
    const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    #[test]
    fn round_trip_and_rejects_tampering() {
        let kp = generate_key_pair();
        assert_eq!(
            public_key_from_private_key(&kp.private_key).unwrap(),
            kp.public_key
        );
        let sig = sign_index(b"index", &kp.private_key).unwrap();
        assert!(verify_index_signature(b"index", &sig, &kp.public_key));
        assert!(!verify_index_signature(b"index2", &sig, &kp.public_key));
        assert!(!verify_index_signature(b"index", "AAAA", &kp.public_key));
        assert!(!verify_index_signature(b"index", &sig, "short"));
    }

    #[test]
    fn matches_node_vectors() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/plugins/signing.json"))
                .unwrap();
        assert_eq!(v["privateKey"], SEED);
        assert_eq!(public_key_from_private_key(SEED).unwrap(), v["publicKey"]);
        assert_eq!(sign_index(b"frogg-index", SEED).unwrap(), v["signature"]);
        assert_eq!(sha256_hex(b"frogg-index"), v["sha256"]);
    }

    #[test]
    fn rejects_non_canonical_keys() {
        assert!(!is_valid_public_key(
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
        ));
        assert!(is_valid_public_key(SEED));
        assert!(public_key_from_private_key("abc").is_err());
    }
}
