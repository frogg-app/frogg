//! Daemon (responder) side of the relay E2EE channel, ported from
//! `packages/relay/src/encrypted-channel.ts` (`createDaemonChannel` + `EncryptedChannel`).
//!
//! Sans-IO: feed transport frames to [`DaemonChannel::receive`] and plaintext to
//! [`DaemonChannel::send`]; both return the [`Action`]s the caller must perform in order.

use serde_json::Value;

use super::crypto::{self, Key, KeyPair};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Write this frame to the transport.
    Send(Frame),
    /// The handshake finished; the channel is open.
    Open,
    /// Decrypted application payload for the session.
    Deliver(Frame),
    /// Close the transport with this code and reason. The channel is closed afterwards.
    Close(u16, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    AwaitingHello,
    Open,
    Closed,
}

pub const REHANDSHAKE_REJECTION_CODE: u16 = 1008;
pub const REHANDSHAKE_KEY_MISMATCH_CLOSE_REASON: &str = "E2EE re-handshake key mismatch";
pub const PROTOCOL_ERROR_CODE: u16 = 1011;

pub struct DaemonChannel {
    key_pair: KeyPair,
    shared: Option<Key>,
    binary_ciphertext: bool,
    state: State,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    pub key: String,
    pub binary_ciphertext: bool,
}

fn capabilities_valid(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Object(map)) => {
            matches!(map.get("binaryCiphertext"), None | Some(Value::Bool(_)))
        }
        Some(_) => false,
    }
}

fn binary_capability(value: &Value) -> bool {
    value
        .get("capabilities")
        .and_then(|c| c.get("binaryCiphertext"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// `isE2EEHelloMessage`.
pub fn parse_hello(value: &Value) -> Option<Hello> {
    let map = value.as_object()?;
    if map.get("type").and_then(Value::as_str) != Some("e2ee_hello") {
        return None;
    }
    let key = map.get("key")?.as_str()?;
    if key.trim().is_empty() || !capabilities_valid(map.get("capabilities")) {
        return None;
    }
    Some(Hello {
        key: key.to_string(),
        binary_ciphertext: binary_capability(value),
    })
}

/// `isE2EEReadyMessage`.
pub fn is_ready(value: &Value) -> bool {
    value.as_object().is_some_and(|m| {
        m.get("type").and_then(Value::as_str) == Some("e2ee_ready")
            && capabilities_valid(m.get("capabilities"))
    })
}

/// The exact `e2ee_ready` text Node sends.
pub fn ready_text(binary_ciphertext: bool) -> String {
    if binary_ciphertext {
        r#"{"type":"e2ee_ready","capabilities":{"binaryCiphertext":true}}"#.to_string()
    } else {
        r#"{"type":"e2ee_ready"}"#.to_string()
    }
}

/// The exact `e2ee_hello` text the TS client sends.
pub fn hello_text(public_key_b64: &str) -> String {
    format!(
        r#"{{"type":"e2ee_hello","key":{},"capabilities":{{"binaryCiphertext":true}}}}"#,
        Value::String(public_key_b64.to_string())
    )
}

fn type_description(parsed: Option<&Value>) -> String {
    match parsed.and_then(|v| v.as_object()).map(|m| m.get("type")) {
        Some(Some(Value::String(s))) => s.clone(),
        Some(Some(Value::Number(_))) => "number".into(),
        Some(Some(Value::Bool(_))) => "boolean".into(),
        Some(Some(Value::Null)) | Some(Some(Value::Array(_))) | Some(Some(Value::Object(_))) => {
            "object".into()
        }
        _ => "undefined".into(),
    }
}

/// `buildInvalidHelloError`.
pub fn invalid_hello_error(raw: &str, parsed: Option<&Value>) -> String {
    let has_key = parsed
        .and_then(|v| v.get("key"))
        .and_then(Value::as_str)
        .is_some_and(|k| !k.trim().is_empty());
    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if compact.encode_utf16().count() > 160 {
        let units: Vec<u16> = compact.encode_utf16().take(157).collect();
        format!("{}...", String::from_utf16_lossy(&units))
    } else {
        compact
    };
    format!(
        "Invalid hello message (receivedType={}, hasKey={}, preview={})",
        type_description(parsed),
        has_key,
        Value::String(preview)
    )
}

enum Ciphertext {
    Bytes(Vec<u8>, Option<bool>),
}

impl DaemonChannel {
    pub fn new(key_pair: KeyPair) -> Self {
        Self {
            key_pair,
            shared: None,
            binary_ciphertext: false,
            state: State::AwaitingHello,
        }
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    pub fn binary_ciphertext(&self) -> bool {
        self.binary_ciphertext
    }

    fn close(&mut self, code: u16, reason: impl Into<String>) -> Vec<Action> {
        self.state = State::Closed;
        vec![Action::Close(code, reason.into())]
    }

    /// Handle one inbound transport frame.
    pub fn receive(&mut self, frame: Frame) -> Vec<Action> {
        match self.state {
            State::Closed => vec![],
            State::AwaitingHello => self.receive_hello(frame),
            State::Open => self.receive_open(frame),
        }
    }

    fn receive_hello(&mut self, frame: Frame) -> Vec<Action> {
        // Node rejects the handshake promise and the relay socket closes; the reason is the
        // error message.
        let text = match frame {
            Frame::Binary(_) => {
                let reason = invalid_hello_error("<binary frame>", None);
                return self.close(PROTOCOL_ERROR_CODE, reason);
            }
            Frame::Text(t) => t,
        };
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let Some(hello) = parsed.as_ref().and_then(parse_hello) else {
            let reason = invalid_hello_error(&text, parsed.as_ref());
            return self.close(PROTOCOL_ERROR_CODE, reason);
        };
        let shared = match crypto::import_public_key(&hello.key)
            .and_then(|pk| crypto::derive_shared_key(&self.key_pair.secret_key, &pk))
        {
            Ok(k) => k,
            Err(e) => return self.close(PROTOCOL_ERROR_CODE, e.to_string()),
        };
        self.shared = Some(shared);
        self.binary_ciphertext = hello.binary_ciphertext;
        self.state = State::Open;
        vec![
            Action::Send(Frame::Text(ready_text(self.binary_ciphertext))),
            Action::Open,
        ]
    }

    fn receive_open(&mut self, frame: Frame) -> Vec<Action> {
        if let Frame::Text(text) = &frame {
            if text.trim_start().starts_with('{') {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    if let Some(hello) = parse_hello(&parsed) {
                        return self.rehello(&hello);
                    }
                    if is_ready(&parsed) {
                        return vec![];
                    }
                    return self.close(
                        PROTOCOL_ERROR_CODE,
                        "Received plaintext frame on encrypted channel",
                    );
                }
            }
        }
        let Ciphertext::Bytes(bytes, is_binary) = match self.ciphertext_of(frame) {
            Ok(c) => c,
            Err(reason) => return self.close(PROTOCOL_ERROR_CODE, reason),
        };
        let shared = self.shared.expect("open channel has a key");
        let plain = match crypto::decrypt(&shared, &bytes) {
            Ok(p) => p,
            Err(e) => return self.close(PROTOCOL_ERROR_CODE, e.to_string()),
        };
        let delivered = match is_binary {
            Some(true) => Frame::Binary(plain),
            Some(false) => match String::from_utf8(plain) {
                Ok(s) => Frame::Text(s),
                Err(_) => {
                    return self.close(
                        PROTOCOL_ERROR_CODE,
                        "The encoded data was not valid for encoding utf-8",
                    )
                }
            },
            None => match String::from_utf8(plain) {
                Ok(s) => Frame::Text(s),
                Err(e) => Frame::Binary(e.into_bytes()),
            },
        };
        vec![Action::Deliver(delivered)]
    }

    fn ciphertext_of(&self, frame: Frame) -> Result<Ciphertext, String> {
        let b64 = |s: &str| crypto::lenient_base64_decode(s).map_err(|e| e.to_string());
        Ok(match (self.binary_ciphertext, frame) {
            (true, Frame::Binary(b)) => Ciphertext::Bytes(b, Some(true)),
            (true, Frame::Text(t)) => Ciphertext::Bytes(b64(&t)?, Some(false)),
            // COMPAT(binaryCiphertext): legacy base64-only peers.
            (false, Frame::Text(t)) => Ciphertext::Bytes(b64(&t)?, None),
            (false, Frame::Binary(b)) => {
                let decoded = std::str::from_utf8(&b).ok().and_then(|s| b64(s).ok());
                Ciphertext::Bytes(decoded.unwrap_or(b), None)
            }
        })
    }

    fn rehello(&mut self, hello: &Hello) -> Vec<Action> {
        let retry = crypto::import_public_key(&hello.key)
            .and_then(|pk| crypto::derive_shared_key(&self.key_pair.secret_key, &pk));
        match retry {
            Ok(k) if Some(k) == self.shared => {
                vec![Action::Send(Frame::Text(ready_text(
                    self.binary_ciphertext,
                )))]
            }
            Ok(_) => self.close(
                REHANDSHAKE_REJECTION_CODE,
                REHANDSHAKE_KEY_MISMATCH_CLOSE_REASON,
            ),
            Err(e) => self.close(PROTOCOL_ERROR_CODE, e.to_string()),
        }
    }

    /// Encrypt one outbound payload. Errors if the channel is not open (Node: "Channel not open").
    pub fn send(&self, frame: Frame) -> Result<Frame, &'static str> {
        if self.state != State::Open {
            return Err("Channel not open");
        }
        let shared = self.shared.expect("open channel has a key");
        Ok(match frame {
            Frame::Binary(b) if self.binary_ciphertext => {
                Frame::Binary(crypto::encrypt(&shared, &b))
            }
            Frame::Binary(b) => Frame::Text(crypto::base64_encode(&crypto::encrypt(&shared, &b))),
            Frame::Text(t) => Frame::Text(crypto::base64_encode(&crypto::encrypt(
                &shared,
                t.as_bytes(),
            ))),
        })
    }

    /// `outboundWireByteLength`.
    pub fn outbound_wire_byte_length(&self, frame: &Frame) -> usize {
        match frame {
            Frame::Binary(b) if self.binary_ciphertext => {
                b.len() + crypto::ENCRYPTED_PAYLOAD_OVERHEAD_BYTES
            }
            Frame::Binary(b) => crypto::base64_encrypted_wire_byte_length(b.len()),
            Frame::Text(t) => crypto::base64_encrypted_wire_byte_length(t.len()),
        }
    }
}

#[cfg(test)]
mod tests;
