//! Build jobs: what one consists of, and the part that runs it, inside the sandbox.
pub mod guest;
pub(crate) mod process;

pub use process::helper;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Names a pack: the SHA-256 of its bytes.
pub type Sha = [u8; 32];

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Sha> {
    let digit = |i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
    let b: Option<Vec<u8>> = (0..32).map(|i| digit(i * 2)).collect();
    b.filter(|_| s.len() == 64)?.try_into().ok()
}

/// All the PC itself learns about a build. Fixed layout, so it parses nothing clever.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// Builds of different projects never share a sandbox.
    pub project: Sha,
    /// Packs the job uses, with their sizes.
    pub packs: Vec<(Sha, u64)>,
}

const MAX_PACKS: usize = 4;

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = self.project.to_vec();
        for (sha, size) in &self.packs {
            b.extend_from_slice(sha);
            b.extend_from_slice(&size.to_le_bytes());
        }
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (project, packs) = b.split_first_chunk::<32>()?;
        if packs.len() % 40 != 0 || packs.len() / 40 > MAX_PACKS {
            return None;
        }
        let pack = |p: &[u8]| {
            let size = u64::from_le_bytes(p[32..].try_into().unwrap());
            (p[..32].try_into().unwrap(), size)
        };
        Some(Self {
            project: *project,
            packs: packs.chunks_exact(40).map(pack).collect(),
        })
    }
}

/// One source file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub size: u64,
    pub sha: String,
    #[serde(default)]
    pub exec: bool,
}

/// Only the guest reads this.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Job {
    /// Places in the header's packs.
    pub toolchain: Option<u8>,
    pub crates: Option<u8>,
    /// Folder to run in, inside the sources; empty for their top.
    pub dir: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Files and folders to send back, inside `dir`.
    pub outputs: Vec<String>,
    pub files: Vec<Source>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips_and_refuses_odd_sizes() {
        let h = Header {
            project: [7; 32],
            packs: vec![([1; 32], 5), ([2; 32], u64::MAX)],
        };
        let b = h.encode();
        assert_eq!(Header::decode(&b), Some(h));
        assert_eq!(Header::decode(&b[..b.len() - 1]), None);
        assert_eq!(Header::decode(&[0; 31]), None);
        assert_eq!(Header::decode(&[0; 32 + 40 * 5]), None);
        assert_eq!(unhex(&hex(&[171; 32])), Some([171; 32]));
        assert_eq!(unhex(&"é".repeat(32)), None);
    }
}
