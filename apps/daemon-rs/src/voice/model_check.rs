//! Loads a speech model in a process of its own before the daemon does.
//!
//! onnxruntime reports a damaged model by throwing a C++ exception. `sherpa_guard.cc` cannot be
//! relied on to catch it: release builds for Linux are linked with zig, which puts its own C++
//! runtime in the daemon, while the library throws with the system's. The two do not understand
//! each other and the process dies. A child that dies costs an error message; the daemon takes
//! every agent with it.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::native_speech::{load_model, LocalSpeech};

const FLAG: &str = "--check-speech-model";
/// A cold 650 MB model on a slow disk takes a while; only a hang takes this long.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Serialize, Deserialize)]
pub enum Model {
    Stt(PathBuf),
    Tts(LocalSpeech),
    Vad(PathBuf),
}

#[derive(Serialize, Deserialize)]
struct Request {
    runtime_dir: PathBuf,
    model: Model,
}

/// Makes this process the child when it was started as one. Called first thing in `main`.
pub fn run_if_asked(args: impl IntoIterator<Item = OsString>) {
    let mut args = args.into_iter().skip(1);
    if args.next().as_deref() != Some(OsStr::new(FLAG)) {
        return;
    }
    let request = args.next().unwrap_or_default();
    let result = serde_json::from_slice::<Request>(request.as_encoded_bytes())
        .map_err(|e| e.to_string())
        .and_then(|r| load_model(&r.runtime_dir, r.model));
    // Not an ordinary exit: the library's own teardown is no part of the question.
    match result {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}

/// Blocks until the child is done.
pub fn check(runtime_dir: &Path, model: Model) -> Result<(), String> {
    // The test program only knows the flag on Linux (`launch::BEFORE_TESTS`).
    if cfg!(all(test, not(target_os = "linux"))) {
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("the model could not be checked: {e}");
    let request = Request {
        runtime_dir: runtime_dir.to_owned(),
        model,
    };
    let request = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(failed)?;
    let mut child = crate::command::quick_std(exe)
        .arg(FLAG)
        .arg(&request)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(failed)? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                tracing::error!(%request, %status, "a speech model does not load");
                return Err("the model is damaged; delete that folder to download it again".into());
            }
            None if started.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the model took too long to load".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}
