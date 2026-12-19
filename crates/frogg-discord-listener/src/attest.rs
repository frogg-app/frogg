// Identity attestations for Frogg profiles: when someone sends `!frogg link CODE` in our guild,
// sign `{kind: "discord", value: <author id>, display, code, iat, nonce}` with this plugin's
// Ed25519 key and drop it in `<home>/identity/attest-inbox/` for the daemon. The daemon checks
// the signature against `<home>/identity/verifiers.json`, which the listener registers its
// public key in (only host processes can write there). The key lives in
// `<home>/plugins/data/frogg.discord/attest.key` (base64 seed, 0600).

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const PLUGIN_ID: &str = "frogg.discord";

struct Attester {
    home: PathBuf,
    key: SigningKey,
}

static ATTESTER: OnceLock<Option<Attester>> = OnceLock::new();

/// `!frogg link CODE` (any case) → the upper-cased 8-character code.
pub fn link_code(content: &str) -> Option<String> {
    let mut words = content.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("!frogg") || !words.next()?.eq_ignore_ascii_case("link")
    {
        return None;
    }
    let code = words.next()?.to_ascii_uppercase();
    (words.next().is_none() && code.len() == 8 && code.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(code)
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

fn load_or_create(home: &Path) -> std::io::Result<SigningKey> {
    let path = home.join("plugins/data/frogg.discord/attest.key");
    if let Some(seed) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| B64.decode(s.trim()).ok())
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
    {
        return Ok(SigningKey::from_bytes(&seed));
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(std::io::Error::other)?;
    write_private(&path, B64.encode(seed).as_bytes())?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Registers our public key in verifiers.json, keeping other plugins' entries.
fn register(home: &Path, key: &SigningKey) -> std::io::Result<()> {
    let path = home.join("identity/verifiers.json");
    let mut file: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let public = B64.encode(key.verifying_key().as_bytes());
    if file
        .pointer(&format!("/verifiers/{PLUGIN_ID}/publicKey"))
        .and_then(Value::as_str)
        == Some(public.as_str())
    {
        return Ok(());
    }
    if !file.get("verifiers").is_some_and(Value::is_object) {
        file["verifiers"] = json!({});
    }
    file["verifiers"][PLUGIN_ID] = json!({ "publicKey": public, "kinds": ["discord"] });
    write_private(&path, file.to_string().as_bytes())
}

/// Sets up the key and registration once. Without a home, linking is off.
pub fn init(home: Option<PathBuf>) {
    ATTESTER.get_or_init(|| {
        let home = home?;
        let key = load_or_create(&home)
            .and_then(|k| register(&home, &k).map(|_| k))
            .map_err(|e| crate::log!("identity attestations off: {e}"))
            .ok()?;
        Some(Attester { home, key })
    });
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The signed envelope for one link (pure apart from the clock and nonce).
fn envelope(
    key: &SigningKey,
    author_id: &str,
    name: &str,
    code: &str,
    iat: u64,
    nonce: &str,
) -> Value {
    let payload = json!({ "kind": "discord", "value": author_id, "display": name,
        "code": code, "iat": iat, "nonce": nonce })
    .to_string();
    let signature = B64.encode(key.sign(payload.as_bytes()).to_bytes());
    json!({ "pluginId": PLUGIN_ID, "payload": payload, "signature": signature })
}

/// Drops a signed attestation for the daemon to pick up.
pub fn submit(author_id: &str, name: &str, code: &str) {
    let Some(Some(a)) = ATTESTER.get() else {
        return;
    };
    let iat = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let nonce = random_hex(16);
    let env = envelope(&a.key, author_id, name, code, iat, &nonce);
    let path = a
        .home
        .join("identity/attest-inbox")
        .join(format!("{nonce}.json"));
    match write_private(&path, env.to_string().as_bytes()) {
        Ok(()) => crate::log!("link request from {author_id} passed to Frogg"),
        Err(e) => crate::log!("could not write attestation: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier};

    #[test]
    fn parses_link_codes() {
        assert_eq!(link_code("!frogg link abcd2345"), Some("ABCD2345".into()));
        assert_eq!(
            link_code("  !FROGG  Link  ABCD2345 "),
            Some("ABCD2345".into())
        );
        assert_eq!(link_code("!frogg link abcd"), None);
        assert_eq!(link_code("!frogg link abcd2345 extra"), None);
        assert_eq!(link_code("hello"), None);
    }

    #[test]
    fn signs_the_exact_payload_and_registers_once() {
        let home = std::env::temp_dir().join(format!("frogg-dl-attest-{}", random_hex(8)));
        let key = load_or_create(&home).unwrap();
        assert_eq!(load_or_create(&home).unwrap().to_bytes(), key.to_bytes());
        std::fs::create_dir_all(home.join("identity")).unwrap();
        std::fs::write(
            home.join("identity/verifiers.json"),
            r#"{"verifiers":{"other":{"publicKey":"x"}}}"#,
        )
        .unwrap();
        register(&home, &key).unwrap();
        let file: Value = serde_json::from_str(
            &std::fs::read_to_string(home.join("identity/verifiers.json")).unwrap(),
        )
        .unwrap();
        assert!(file.pointer("/verifiers/other").is_some());
        assert_eq!(
            file.pointer("/verifiers/frogg.discord/kinds/0").unwrap(),
            "discord"
        );

        let env = envelope(&key, "1093", "ada", "ABCD2345", 1, "n");
        let payload = env["payload"].as_str().unwrap();
        let sig: [u8; 64] = B64
            .decode(env["signature"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        assert!(key
            .verifying_key()
            .verify(payload.as_bytes(), &Signature::from_bytes(&sig))
            .is_ok());
        std::fs::remove_dir_all(&home).ok();
    }
}
