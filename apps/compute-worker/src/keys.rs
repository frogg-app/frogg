//! Long-term keys, the pairing link and the approval code.
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

pub const NOISE: &str = "Noise_XK_25519_ChaChaPoly_BLAKE2s";
pub const ALPHABET: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz023456789";
const SCHEME: &str = "frogg-worker://";

pub struct Keys {
    pub private: Vec<u8>,
    pub public: Vec<u8>,
}

/// Loads the key pair, creating it on first use.
pub fn load_or_create(path: &Path) -> io::Result<Keys> {
    match fs::read(path) {
        Ok(b) if b.len() == 64 => Ok(Keys {
            private: b[..32].to_vec(),
            public: b[32..].to_vec(),
        }),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is damaged", path.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let pair = snow::Builder::new(NOISE.parse().unwrap())
                .generate_keypair()
                .map_err(io::Error::other)?;
            write_private(path, &[pair.private.clone(), pair.public.clone()].concat())?;
            Ok(Keys {
                private: pair.private,
                public: pair.public,
            })
        }
        Err(e) => Err(e),
    }
}

pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    io::Write::write_all(&mut o.open(path)?, data)
}

pub fn base32(bytes: &[u8]) -> String {
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0);
    for b in bytes {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[(acc >> bits) as usize & 31] as char);
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[(acc << (5 - bits)) as usize & 31] as char);
    }
    out
}

pub fn unbase32(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes() {
        acc = (acc << 5) | ALPHABET.iter().position(|a| *a == c)? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
        acc &= (1 << bits) - 1;
    }
    Some(out)
}

/// Short code for a worker's key: shown on the PC, typed in on the daemon side.
pub fn code(public: &[u8]) -> String {
    let s = base32(&Sha256::digest(public));
    format!("{}-{}", &s[..5], &s[5..10])
}

/// The link carries the hub's key, so a worker can't be tricked into joining an impostor.
pub fn make_link(address: &str, hub_public: &[u8]) -> String {
    format!("{SCHEME}{address}/{}", base32(hub_public))
}

pub fn parse_link(link: &str) -> Option<(String, Vec<u8>)> {
    let (address, key) = link.trim().strip_prefix(SCHEME)?.split_once('/')?;
    let key = unbase32(key.trim_end_matches('/'))?;
    (key.len() == 32 && address.contains(':')).then(|| (address.to_string(), key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_round_trips_and_rejects_damage() {
        let key: Vec<u8> = (0..32).map(|i| i * 7).collect();
        let link = make_link("10.0.0.2:6970", &key);
        assert_eq!(parse_link(&link), Some(("10.0.0.2:6970".into(), key)));
        assert_eq!(parse_link(&link[..link.len() - 4]), None);
        assert_eq!(parse_link("http://10.0.0.2:6970/abc"), None);
    }
}
