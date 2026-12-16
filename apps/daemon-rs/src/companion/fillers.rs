//! The stall guard's filler lines (`fillers.ts`): pre-synthesised audio in the shared TTS
//! cache (`$FROGG_HOME/tts-cache`, keyed `companion-filler:<text>`), never the same line twice
//! in a row, and the backend-dependent delay before silence counts as a stall.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;

pub const FILLERS: [&str; 6] = [
    "one sec",
    "let me have a look",
    "hmm, let me think",
    "give me a moment",
    "right, checking",
    "hold on",
];

const CACHE_PREFIX: &str = "companion-filler:";

/// `COMPANION_STALL_DELAY_MS`: the CLI's first text lands about 1.7 s after speech ends, so
/// its threshold clears that tail instead of filling every ordinary answer.
pub fn stall_delay_ms(backend: &str) -> u64 {
    match backend {
        "codex" => 2500,
        "cli" => 3500,
        _ => 700,
    }
}

pub struct Filler {
    pub text: String,
    /// Base64, ready for `companion.audio.output`.
    pub audio: String,
    pub format: String,
}

pub struct FillerBank {
    home: PathBuf,
    last: Mutex<Option<&'static str>>,
    pick: Box<dyn Fn(usize) -> usize + Send + Sync>,
}

impl FillerBank {
    pub fn new(home: &Path) -> Self {
        Self::with_pick(
            home,
            Box::new(|n| (uuid::Uuid::new_v4().as_u128() % n.max(1) as u128) as usize),
        )
    }

    pub fn with_pick(home: &Path, pick: Box<dyn Fn(usize) -> usize + Send + Sync>) -> Self {
        Self {
            home: home.to_path_buf(),
            last: Mutex::new(None),
            pick,
        }
    }

    /// The next filler, or None when it was never synthesised.
    pub fn take(&self) -> Option<Filler> {
        let mut last = self.last.lock().unwrap();
        let candidates: Vec<&'static str> = FILLERS
            .iter()
            .copied()
            .filter(|t| Some(*t) != *last)
            .collect();
        let text = candidates[(self.pick)(candidates.len()).min(candidates.len() - 1)];
        let (path, mime) =
            crate::voice::alerts::cached(&self.home, &format!("{CACHE_PREFIX}{text}"))?;
        let bytes = std::fs::read(path).ok()?;
        *last = Some(text);
        Some(Filler {
            text: text.to_string(),
            audio: base64::engine::general_purpose::STANDARD.encode(bytes),
            format: mime.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn cache(home: &Path, text: &str, bytes: &[u8]) {
        let dir = home.join("tts-cache");
        std::fs::create_dir_all(&dir).unwrap();
        let hash: String = Sha256::digest(format!("{CACHE_PREFIX}{text}").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        std::fs::write(dir.join(format!("{hash}.wav")), bytes).unwrap();
    }

    #[test]
    fn serves_cached_lines_without_repeating_and_stays_silent_otherwise() {
        let home = std::env::temp_dir().join(format!("companion-fill-{}", uuid::Uuid::new_v4()));
        let bank = FillerBank::with_pick(&home, Box::new(|_| 0));
        assert!(bank.take().is_none(), "nothing synthesised: silence");
        for text in FILLERS {
            cache(&home, text, text.as_bytes());
        }
        let first = bank.take().unwrap();
        assert_eq!(
            (first.text.as_str(), first.format.as_str()),
            ("one sec", "audio/wav")
        );
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(first.audio)
                .unwrap(),
            b"one sec"
        );
        // Index 0 again, but "one sec" was just spoken.
        assert_eq!(bank.take().unwrap().text, "let me have a look");
        assert_eq!(bank.take().unwrap().text, "one sec");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn stall_delays_follow_the_backend() {
        assert_eq!(stall_delay_ms("api"), 700);
        assert_eq!(stall_delay_ms("cli"), 3500);
        assert_eq!(stall_delay_ms("codex"), 2500);
    }
}
