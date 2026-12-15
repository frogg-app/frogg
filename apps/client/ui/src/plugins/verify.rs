//! Device-side integrity for client plugin halves, mirroring the daemon's install path (ui-next
//! `client-runtime/verify.ts`): the repo index must carry a valid ed25519 signature from the
//! repo's pinned key, the tarball must match the signed sha256, and the manifest inside must
//! match the signed entry. Pure: fetching is the caller's.

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::index::{self, check_manifest, manifest_mismatches, Index, IndexVersion};
use super::tar::{read_tar_gz, TarFile};
use super::Error;

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Checks a detached base64 ed25519 signature over `data` against a base64 raw public key.
pub fn verify_ed25519(
    data: &[u8],
    signature_b64: &str,
    public_key_b64: &str,
) -> Result<bool, Error> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let key: [u8; 32] = b64
        .decode(public_key_b64.trim())
        .ok()
        .and_then(|k| k.try_into().ok())
        .ok_or_else(|| Error::new("signature_invalid", "repository key is not an ed25519 key"))?;
    let key = VerifyingKey::from_bytes(&key)
        .map_err(|_| Error::new("signature_invalid", "repository key is not an ed25519 key"))?;
    let Some(sig) = b64
        .decode(signature_b64.trim())
        .ok()
        .and_then(|s| <[u8; 64]>::try_from(s).ok())
    else {
        return Ok(false);
    };
    Ok(key.verify(data, &Signature::from_bytes(&sig)).is_ok())
}

/// Verifies `index_bytes` against `sig_text` and parses it.
pub fn verified_index(
    url: &str,
    index_bytes: &[u8],
    sig_text: &str,
    key: &str,
) -> Result<Index, Error> {
    if !verify_ed25519(index_bytes, sig_text, key)? {
        return Err(Error::new(
            "signature_invalid",
            format!("{url}: index signature does not match the repository key"),
        ));
    }
    let raw: Value = serde_json::from_slice(index_bytes)
        .map_err(|_| Error::new("invalid_request", format!("{url}: index is not JSON")))?;
    index::parse_index(&raw)
        .ok_or_else(|| Error::new("invalid_request", format!("{url}: index is malformed")))
}

/// A plugin's manifest and client entry, read from its files.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub manifest: Value,
    pub entry_source: String,
}

pub fn bundle_from_files(files: &[TarFile]) -> Result<Bundle, Error> {
    let mf = files
        .iter()
        .find(|f| f.path == "frogg-plugin.json")
        .ok_or_else(|| Error::new("manifest_mismatch", "frogg-plugin.json is missing"))?;
    let manifest: Value = serde_json::from_slice(&mf.data)
        .map_err(|_| Error::new("manifest_mismatch", "frogg-plugin.json is not JSON"))?;
    check_manifest(&manifest)?;
    let entry_path = manifest["entry"]["client"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches("./")
        .to_owned();
    let entry = files.iter().find(|f| f.path == entry_path).ok_or_else(|| {
        Error::new(
            "manifest_mismatch",
            format!("entry.client {entry_path} is missing"),
        )
    })?;
    let entry_source = String::from_utf8(entry.data.clone())
        .map_err(|_| Error::new("manifest_mismatch", "entry.client is not UTF-8"))?;
    Ok(Bundle {
        manifest,
        entry_source,
    })
}

/// Tarball → verified bundle: sha256 against the signed index entry, then the manifest match.
pub fn verified_bundle(id: &str, v: &IndexVersion, tarball: &[u8]) -> Result<Bundle, Error> {
    if v.scope != "client" && v.scope != "hybrid" {
        return Err(Error::new(
            "invalid_request",
            format!("{id} has no client half"),
        ));
    }
    let digest = sha256_hex(tarball);
    if digest != v.sha256 {
        return Err(Error::new(
            "hash_mismatch",
            format!(
                "{}: sha256 {digest} does not match the signed index",
                v.tarball
            ),
        ));
    }
    let bundle = bundle_from_files(&read_tar_gz(tarball)?)?;
    let problems = manifest_mismatches(&bundle.manifest, id, v);
    if !problems.is_empty() {
        return Err(Error::new(
            "manifest_mismatch",
            format!(
                "{}: manifest does not match index: {}",
                v.tarball,
                problems.join("; ")
            ),
        ));
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::tar::pack;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn keypair() -> (SigningKey, String) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_bytes());
        (sk, pk)
    }

    fn manifest() -> Vec<u8> {
        serde_json::to_vec(
            &json!({"id": "acme.hello", "name": "Hello", "version": "1.0.0",
            "apiVersion": 2, "scope": "client", "capabilities": ["rpc"],
            "entry": {"client": "./client.js"}}),
        )
        .unwrap()
    }

    #[test]
    fn index_signature() {
        let (sk, pk) = keypair();
        let body = serde_json::to_vec(
            &json!({"schemaVersion": 1, "name": "R", "generatedAt": "t", "plugins": []}),
        )
        .unwrap();
        let sig = base64::engine::general_purpose::STANDARD.encode(sk.sign(&body).to_bytes());
        assert_eq!(verified_index("u", &body, &sig, &pk).unwrap().name, "R");
        let mut tampered = body.clone();
        tampered[20] ^= 1;
        assert_eq!(
            verified_index("u", &tampered, &sig, &pk).unwrap_err().code,
            "signature_invalid"
        );
        assert_eq!(
            verified_index("u", &body, "garbage", &pk).unwrap_err().code,
            "signature_invalid"
        );
        assert!(verify_ed25519(&body, &sig, "short").is_err());
    }

    #[test]
    fn tarball_hash_and_manifest() {
        let tgz = pack(&[
            ("frogg-plugin.json", &manifest(), b'0'),
            ("client.js", b"export function activate(){}", b'0'),
        ]);
        let mut v = IndexVersion {
            version: "1.0.0".into(),
            api_version: 2,
            scope: "client".into(),
            capabilities: vec!["rpc".into()],
            tarball: "https://x/p.tgz".into(),
            sha256: sha256_hex(&tgz),
            name: None,
            description: None,
        };
        let b = verified_bundle("acme.hello", &v, &tgz).unwrap();
        assert!(b.entry_source.contains("activate"));
        assert_eq!(
            verified_bundle("acme.other", &v, &tgz).unwrap_err().code,
            "manifest_mismatch"
        );
        v.capabilities.push("network".into());
        assert_eq!(
            verified_bundle("acme.hello", &v, &tgz).unwrap_err().code,
            "manifest_mismatch"
        );
        v.sha256 = "0".repeat(64);
        assert_eq!(
            verified_bundle("acme.hello", &v, &tgz).unwrap_err().code,
            "hash_mismatch"
        );
        let no_entry = pack(&[("frogg-plugin.json", &manifest(), b'0')]);
        assert!(bundle_from_files(&read_tar_gz(&no_entry).unwrap()).is_err());
    }
}
