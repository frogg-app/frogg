use super::*;
use crate::relay::crypto::*;
use serde_json::Value;

fn fixture() -> Value {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/relay/e2ee-vectors.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}
fn h(v: &Value) -> Vec<u8> {
    hex_decode(v.as_str().unwrap())
}
fn hex_decode(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn key(v: &Value) -> Key {
    h(v).try_into().unwrap()
}

#[test]
fn keys_and_shared_key_match_tweetnacl() {
    let fx = fixture();
    let d = key_pair_from_secret(key(&fx["daemonSecretKey"]));
    let c = key_pair_from_secret(key(&fx["clientSecretKey"]));
    assert_eq!(d.public_key.to_vec(), h(&fx["daemonPublicKey"]));
    assert_eq!(c.public_key.to_vec(), h(&fx["clientPublicKey"]));
    assert_eq!(
        export_key(&c.public_key),
        fx["clientPublicKeyBase64"].as_str().unwrap()
    );
    let shared = derive_shared_key(&d.secret_key, &c.public_key).unwrap();
    assert_eq!(shared.to_vec(), h(&fx["sharedKey"]));
    assert_eq!(
        derive_shared_key(&c.secret_key, &d.public_key).unwrap(),
        shared
    );
}

#[test]
fn boxes_match_tweetnacl_both_ways() {
    let fx = fixture();
    let shared = key(&fx["sharedKey"]);
    for b in fx["boxes"].as_array().unwrap() {
        let nonce: [u8; 24] = h(&b["nonce"]).try_into().unwrap();
        let bundle = encrypt_with_nonce(&shared, &nonce, &h(&b["hex"]));
        assert_eq!(bundle, h(&b["bundle"]), "{}", b["name"]);
        assert_eq!(base64_encode(&bundle), b["bundleBase64"].as_str().unwrap());
        assert_eq!(decrypt(&shared, &bundle).unwrap(), h(&b["hex"]));
        let mut tampered = bundle.clone();
        *tampered.last_mut().unwrap() ^= 1;
        if tampered.len() > 40 {
            assert_eq!(
                decrypt(&shared, &tampered).unwrap_err().0,
                "Decryption failed"
            );
        }
    }
    assert_eq!(
        decrypt(&shared, &[0; 10]).unwrap_err().0,
        "Ciphertext bundle too short"
    );
}

#[test]
fn key_validation_matches() {
    let fx = fixture();
    let d = key(&fx["daemonSecretKey"]);
    for r in fx["rejectedPublicKeys"].as_array().unwrap() {
        let pk = import_public_key(r["base64"].as_str().unwrap()).unwrap();
        assert_eq!(
            derive_shared_key(&d, &pk).unwrap_err().0,
            r["reason"].as_str().unwrap()
        );
    }
    for bad in fx["invalidPublicKeyEncodings"].as_array().unwrap() {
        assert!(import_public_key(bad.as_str().unwrap()).is_err(), "{bad}");
    }
    for w in fx["wireLengths"].as_array().unwrap() {
        let n = w["plaintext"].as_u64().unwrap() as usize;
        assert_eq!(
            base64_encrypted_wire_byte_length(n) as u64,
            w["base64Wire"].as_u64().unwrap()
        );
        let wire = w["wire"].as_u64().unwrap() as usize;
        assert_eq!(
            max_base64_encrypted_plaintext_byte_length(wire) as i64,
            w["maxPlaintextForWire"].as_i64().unwrap()
        );
    }
}

fn open_channel(fx: &Value) -> (DaemonChannel, Key) {
    let mut ch = DaemonChannel::new(key_pair_from_secret(key(&fx["daemonSecretKey"])));
    let hello = fx["helloText"].as_str().unwrap().to_string();
    assert_eq!(
        hello,
        hello_text(fx["clientPublicKeyBase64"].as_str().unwrap())
    );
    let actions = ch.receive(Frame::Text(hello));
    assert_eq!(
        actions,
        vec![
            Action::Send(Frame::Text(fx["readyTextBinary"].as_str().unwrap().into())),
            Action::Open
        ]
    );
    (ch, key(&fx["sharedKey"]))
}

#[test]
fn handshake_and_round_trip() {
    let fx = fixture();
    let (mut ch, shared) = open_channel(&fx);
    assert!(ch.binary_ciphertext());
    // Text frames carry base64 ciphertext of text; binary frames carry raw ciphertext of bytes.
    let b = &fx["boxes"][1];
    let actions = ch.receive(Frame::Text(b["bundleBase64"].as_str().unwrap().into()));
    assert_eq!(
        actions,
        vec![Action::Deliver(Frame::Text(
            String::from_utf8(h(&b["hex"])).unwrap()
        ))]
    );
    let bin = &fx["boxes"][3];
    let actions = ch.receive(Frame::Binary(h(&bin["bundle"])));
    assert_eq!(
        actions,
        vec![Action::Deliver(Frame::Binary(h(&bin["hex"])))]
    );
    // Outbound.
    let Frame::Text(out) = ch.send(Frame::Text("hi".into())).unwrap() else {
        panic!()
    };
    assert_eq!(
        decrypt(&shared, &lenient_base64_decode(&out).unwrap()).unwrap(),
        b"hi"
    );
    let Frame::Binary(out) = ch.send(Frame::Binary(vec![1, 2, 3])).unwrap() else {
        panic!()
    };
    assert_eq!(decrypt(&shared, &out).unwrap(), vec![1, 2, 3]);
    assert_eq!(
        ch.outbound_wire_byte_length(&Frame::Binary(vec![0; 10])),
        50
    );
}

#[test]
fn rehello_same_key_resends_ready_other_key_closes() {
    let fx = fixture();
    let (mut ch, _) = open_channel(&fx);
    let again = ch.receive(Frame::Text(fx["helloText"].as_str().unwrap().into()));
    assert_eq!(
        again,
        vec![Action::Send(Frame::Text(
            fx["readyTextBinary"].as_str().unwrap().into()
        ))]
    );
    assert_eq!(
        ch.receive(Frame::Text(fx["readyTextLegacy"].as_str().unwrap().into())),
        vec![]
    );
    let other = generate_key_pair();
    let actions = ch.receive(Frame::Text(hello_text(&export_key(&other.public_key))));
    assert_eq!(
        actions,
        vec![Action::Close(1008, "E2EE re-handshake key mismatch".into())]
    );
    assert!(!ch.is_open());
}

#[test]
fn plaintext_and_garbage_close_with_1011() {
    let fx = fixture();
    let (mut ch, _) = open_channel(&fx);
    let actions = ch.receive(Frame::Text(r#"{"type":"ping"}"#.into()));
    assert_eq!(
        actions,
        vec![Action::Close(
            1011,
            "Received plaintext frame on encrypted channel".into()
        )]
    );
    let (mut ch, _) = open_channel(&fx);
    let actions = ch.receive(Frame::Binary(vec![0; 60]));
    assert_eq!(
        actions,
        vec![Action::Close(1011, "Decryption failed".into())]
    );
}

#[test]
fn legacy_client_without_binary_capability() {
    let fx = fixture();
    let mut ch = DaemonChannel::new(key_pair_from_secret(key(&fx["daemonSecretKey"])));
    let hello = format!(
        r#"{{"type":"e2ee_hello","key":"{}"}}"#,
        fx["clientPublicKeyBase64"].as_str().unwrap()
    );
    let actions = ch.receive(Frame::Text(hello));
    assert_eq!(
        actions[0],
        Action::Send(Frame::Text(fx["readyTextLegacy"].as_str().unwrap().into()))
    );
    // Binary plaintext goes out as base64 text.
    assert!(matches!(
        ch.send(Frame::Binary(vec![9])).unwrap(),
        Frame::Text(_)
    ));
    // Legacy receive decodes utf-8 when possible, else delivers bytes.
    let bin = &fx["boxes"][3];
    let actions = ch.receive(Frame::Text(bin["bundleBase64"].as_str().unwrap().into()));
    assert_eq!(
        actions,
        vec![Action::Deliver(Frame::Binary(h(&bin["hex"])))]
    );
}

#[test]
fn invalid_hello_is_rejected_like_node() {
    let fx = fixture();
    let mut ch = DaemonChannel::new(key_pair_from_secret(key(&fx["daemonSecretKey"])));
    let actions = ch.receive(Frame::Text(r#"{"type":"hello","key":"x"}"#.into()));
    assert_eq!(
        actions,
        vec![Action::Close(
            1011,
            r#"Invalid hello message (receivedType=hello, hasKey=true, preview="{\"type\":\"hello\",\"key\":\"x\"}")"#.into()
        )]
    );
    let mut ch = DaemonChannel::new(key_pair_from_secret(key(&fx["daemonSecretKey"])));
    let a = ch.receive(Frame::Binary(vec![1]));
    assert!(matches!(&a[0], Action::Close(1011, r) if r.contains("receivedType=undefined")));
}
