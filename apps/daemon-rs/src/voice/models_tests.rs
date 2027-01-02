//! Against a fake release server on loopback; no real model is downloaded.
use super::*;
use crate::voice::config;
use crate::voice::mode::capability_for;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PIPER: &str = "piper-ljspeech-medium";
const PIPER_PATH: &str = "/tts-models/vits-piper-en_US-ljspeech-medium.tar.bz2";
const PIPER_FILES: &[(&str, &str)] = &[
    ("en_US-ljspeech-medium.onnx", "onnx"),
    ("tokens.txt", "tokens"),
    ("espeak-ng-data/phontab", "data"),
];

fn tmp() -> Temp {
    let dir = std::env::temp_dir().join(format!("frogg-models-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    Temp(dir)
}

fn archive(dir: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let out = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    let mut tar = tar::Builder::new(out);
    for (name, body) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, format!("{dir}/{name}"), body.as_bytes())
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn ok(body: &[u8]) -> Vec<u8> {
    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body].concat()
}

type Routes = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Answers each path with raw bytes, closing after them; unknown paths get a 404.
async fn serve(routes: Routes) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or("").to_string();
            log.lock().unwrap().push(path.clone());
            let reply = routes.lock().unwrap().get(&path).cloned();
            let reply = reply
                .unwrap_or_else(|| b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n".to_vec());
            let _ = sock.write_all(&reply).await;
            let _ = sock.shutdown().await;
        }
    });
    (base, seen)
}

fn routes(entries: &[(&str, Vec<u8>)]) -> Routes {
    let map = entries.iter().map(|(p, r)| (p.to_string(), r.clone()));
    Arc::new(Mutex::new(map.collect()))
}

fn leftovers(dir: &Path) -> usize {
    std::fs::read_dir(dir.join(".downloads")).map_or(0, |d| d.count())
}

#[test]
fn the_catalog_covers_the_defaults() {
    for id in [DEFAULT_STT_MODEL, DEFAULT_TTS_MODEL] {
        assert!(spec(id).is_some(), "{id}");
    }
    for s in CATALOG {
        assert!(
            s.archive.ends_with(&format!("/{}.tar.bz2", s.dir)),
            "{}",
            s.id
        );
    }
}

#[tokio::test]
async fn a_model_is_downloaded_through_a_redirect_and_installed_once() {
    let dir = tmp();
    let redirect = b"HTTP/1.1 302 Found\r\nlocation: /cdn\r\ncontent-length: 0\r\n\r\n";
    let body = archive("vits-piper-en_US-ljspeech-medium", PIPER_FILES);
    let (base, seen) = serve(routes(&[
        (PIPER_PATH, redirect.to_vec()),
        ("/cdn", ok(&body)),
    ]))
    .await;
    // A model someone deleted a file from is replaced whole.
    let dest = dir.0.join("vits-piper-en_US-ljspeech-medium");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("tokens.txt"), "old").unwrap();

    ensure(&base, &dir.0, PIPER).await.unwrap();
    assert!(missing(&dir.0, &[PIPER.into()]).is_empty());
    assert_eq!(
        std::fs::read_to_string(dest.join("tokens.txt")).unwrap(),
        "tokens"
    );
    assert_eq!(leftovers(&dir.0), 0);
    ensure(&base, &dir.0, PIPER).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [PIPER_PATH, "/cdn"]);
}

/// An interrupted unpack once left 391 of 652 MB, which counted as installed and crashed the daemon.
#[tokio::test]
async fn a_cut_off_model_is_downloaded_again() {
    // ir_version 8, then a 300-byte graph.
    let whole = [&[0x08, 8, 0x3a, 0xac, 0x02][..], &[1; 300]].concat();
    let dir = tmp();
    let dest = dir.0.join("vits-piper-en_US-ljspeech-medium");
    std::fs::create_dir_all(dest.join("espeak-ng-data")).unwrap();
    std::fs::write(dest.join("tokens.txt"), "tokens").unwrap();
    let model = dest.join("en_US-ljspeech-medium.onnx");
    std::fs::write(&model, &whole).unwrap();
    assert!(missing(&dir.0, &[PIPER.into()]).is_empty());

    for cut in [6, 200, whole.len() - 1] {
        std::fs::write(&model, &whole[..cut]).unwrap();
        assert_eq!(missing(&dir.0, &[PIPER.into()]), [PIPER], "{cut}");
    }
    let body = archive("vits-piper-en_US-ljspeech-medium", PIPER_FILES);
    let (base, _) = serve(routes(&[(PIPER_PATH, ok(&body))])).await;
    ensure(&base, &dir.0, PIPER).await.unwrap();
    assert_eq!(std::fs::read(&model).unwrap(), b"onnx");
}

#[tokio::test]
async fn a_bad_download_never_looks_installed() {
    let whole = archive("vits-piper-en_US-ljspeech-medium", PIPER_FILES);
    let mut cut_short = ok(&whole);
    cut_short.truncate(cut_short.len() - 20);
    let mut corrupt = whole.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle..middle + 8].fill(0xff);
    let cases = [
        ("missing", None, "404"),
        ("cut short", Some(cut_short), "connection was lost"),
        ("corrupt", Some(ok(&corrupt)), "Could not unpack"),
        (
            "half an archive",
            Some(ok(&whole[..whole.len() / 2])),
            "Could not unpack",
        ),
        (
            "incomplete",
            Some(ok(&archive(
                "vits-piper-en_US-ljspeech-medium",
                &PIPER_FILES[..2],
            ))),
            "required files are still missing",
        ),
    ];
    for (name, reply, expected) in cases {
        let dir = tmp();
        let entries: Vec<_> = reply.map(|r| (PIPER_PATH, r)).into_iter().collect();
        let (base, _) = serve(routes(&entries)).await;
        let error = ensure(&base, &dir.0, PIPER).await.unwrap_err();
        assert!(error.contains(expected), "{name}: {error}");
        assert_eq!(missing(&dir.0, &[PIPER.into()]), [PIPER], "{name}");
        assert!(!dir.0.join("vits-piper-en_US-ljspeech-medium").exists());
        assert_eq!(leftovers(&dir.0), 0, "{name}");
    }
    assert!(ensure("http://127.0.0.1:1", &tmp().0, "nope")
        .await
        .unwrap_err()
        .contains("Unknown local speech model"));
}

/// Dictation on OpenAI or off, voice mode's TTS on local Piper.
fn settings(dir: &Path, voice: bool) -> Arc<SpeechConfig> {
    let persisted = json!({
        "providers": { "local": { "modelsDir": dir } },
        "features": {
            "dictation": { "enabled": false },
            "voice": { "notifications": { "enabled": false } },
            "voiceMode": {
                "enabled": voice,
                "stt": { "provider": "openai" },
                "tts": { "model": PIPER },
            },
        },
    });
    let env = |k: &str| (k == "OPENAI_API_KEY").then(|| "k".to_string());
    Arc::new(config::resolve(None, &persisted, &env, true))
}

fn voice_reason(c: &SpeechConfig, state: &State) -> String {
    let v: Value = capability_for(c, state, |_| true);
    assert_eq!(v["voice"]["enabled"], true);
    v["voice"]["reason"].as_str().unwrap().to_owned()
}

#[test]
fn features_wait_only_for_their_own_models() {
    let mut c = config::resolve(None, &Value::Null, &|_| None, true);
    assert_eq!(required(&c), [DEFAULT_STT_MODEL, DEFAULT_TTS_MODEL]);
    let mut state = State {
        missing: vec![DEFAULT_TTS_MODEL.into()],
        ..State::default()
    };
    assert_eq!(state.blocked(&c, &[Use::Dictation]), None);
    let why = state.blocked(&c, &[Use::VoiceStt, Use::Tts]).unwrap();
    assert_eq!((why.code, why.retryable), ("models_missing", true));
    assert_eq!(why.missing, [DEFAULT_TTS_MODEL]);
    state.error = Some("disk full".into());
    let why = state.blocked(&c, &[Use::Tts]).unwrap();
    assert_eq!((why.code, why.retryable), ("model_download_failed", false));
    assert!(why.message.contains("(disk full)"));

    // Spoken alerts still need the voice with voice mode off.
    for r in [&mut c.voice_stt, &mut c.voice_tts, &mut c.dictation_stt] {
        r.enabled = false;
    }
    assert_eq!(required(&c), [DEFAULT_TTS_MODEL]);
    c.notifications_enabled = false;
    assert!(required(&c).is_empty());
}

#[tokio::test]
async fn the_watch_reports_failure_and_retries_when_the_settings_change() {
    let dir = tmp();
    let served = routes(&[]);
    let (base, seen) = serve(served.clone()).await;
    let on = settings(&dir.0, true);
    let (settings_tx, settings_rx) = watch::channel(on.clone());
    let (state_tx, mut state) = watch::channel(State::default());
    let task = tokio::spawn(watch_models(base, settings_rx, state_tx));
    let wait = Duration::from_secs(10);

    let downloading = tokio::time::timeout(wait, state.wait_for(|s| s.downloading));
    let reason = voice_reason(&on, &downloading.await.unwrap().unwrap().clone());
    assert!(reason.contains("models download in the background"));
    assert!(reason.ends_with("Try again in a few minutes."), "{reason}");
    let failed = tokio::time::timeout(wait, state.wait_for(|s| s.error.is_some()));
    let reason = voice_reason(&on, &failed.await.unwrap().unwrap().clone());
    assert!(reason.contains("404"), "{reason}");

    // The failure stands until something changes; then the download runs again.
    let body = archive("vits-piper-en_US-ljspeech-medium", PIPER_FILES);
    served.lock().unwrap().insert(PIPER_PATH.into(), ok(&body));
    settings_tx.send(settings(&dir.0, false)).unwrap();
    tokio::time::timeout(wait, state.wait_for(|s| *s == State::default()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    settings_tx.send(on.clone()).unwrap();
    tokio::time::timeout(wait, async {
        while !missing(&dir.0, &[PIPER.into()]).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        state.wait_for(|s| *s == State::default()).await.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(voice_reason(&on, &state.borrow().clone()), "");
    drop(settings_tx);
    tokio::time::timeout(wait, task).await.unwrap().unwrap();
}
