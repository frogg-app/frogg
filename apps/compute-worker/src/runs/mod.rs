//! CI jobs: a fresh sandbox that runs one program with a network, then is wiped. Knows nothing about
//! any CI system; those are providers of the hub's local API.
pub mod guest;
mod proxy;

use crate::builds::Sha;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_PACKS: usize = 8;
/// Six hours, like GitHub's own.
pub const MAX_MINUTES: u16 = 360;
const MAX_LABEL: usize = 100;

/// Text from elsewhere, safe to show on one line.
pub fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || " -_.,()/:#@+=".contains(*c))
        .take(MAX_LABEL)
        .collect::<String>()
        .trim()
        .to_string()
}

/// All the PC itself learns about a CI job. Fixed layout, so it parses nothing clever.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub minutes: u16,
    /// What the job is, for people.
    pub label: String,
    /// Tool packs, with their sizes.
    pub packs: Vec<(Sha, u64)>,
}

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        let label = plain(&self.label);
        let mut b = self.minutes.to_le_bytes().to_vec();
        b.extend_from_slice(&(label.len() as u16).to_le_bytes());
        b.extend_from_slice(label.as_bytes());
        for (sha, size) in &self.packs {
            b.extend_from_slice(sha);
            b.extend_from_slice(&size.to_le_bytes());
        }
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (head, rest) = b.split_first_chunk::<4>()?;
        let minutes = u16::from_le_bytes([head[0], head[1]]);
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let (label, packs) = rest.split_at_checked(len)?;
        let label = plain(std::str::from_utf8(label).ok()?);
        let fits = packs.len() % 40 == 0 && packs.len() / 40 <= MAX_PACKS;
        if !fits || label.is_empty() || !(1..=MAX_MINUTES).contains(&minutes) {
            return None;
        }
        let pack = |p: &[u8]| {
            let size = u64::from_le_bytes(p[32..].try_into().unwrap());
            (p[..32].try_into().unwrap(), size)
        };
        Some(Self {
            minutes,
            label,
            packs: packs.chunks_exact(40).map(pack).collect(),
        })
    }
}

/// How to use the pack at the same place in the header.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tool {
    pub name: String,
    /// Folders in it for `PATH`.
    pub path: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    /// Below the job's folder.
    pub path: String,
    /// Base64.
    pub data: String,
}

/// Only the guest reads this. Has no `Debug`, so that its secrets can't end up in a log.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Job {
    pub minutes: u16,
    pub tools: Vec<Tool>,
    /// `${work}` and `${tool:<name>}` stand for folders, here and in the variables.
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub secret_env: BTreeMap<String, String>,
    pub files: Vec<File>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips_and_refuses_what_is_odd() {
        let h = Header {
            minutes: 60,
            label: "GitHub: a/b, build".into(),
            packs: vec![([1; 32], 5), ([2; 32], u64::MAX)],
        };
        let b = h.encode();
        assert_eq!(Header::decode(&b), Some(h.clone()));
        assert_eq!(Header::decode(&b[..b.len() - 1]), None);
        assert_eq!(Header::decode(&b[..3]), None);
        for minutes in [0, MAX_MINUTES + 1] {
            let b = Header {
                minutes,
                ..h.clone()
            }
            .encode();
            assert_eq!(Header::decode(&b), None);
        }
        let many = Header {
            packs: vec![([0; 32], 1); MAX_PACKS + 1],
            ..h
        };
        assert_eq!(Header::decode(&many.encode()), None);
    }

    #[test]
    fn labels_cannot_carry_markup_or_line_breaks() {
        assert_eq!(plain("a\nb\u{202e}<b>\u{1b}[31m"), "abb31m");
        assert_eq!(plain(&"x".repeat(500)).len(), MAX_LABEL);
    }
}
