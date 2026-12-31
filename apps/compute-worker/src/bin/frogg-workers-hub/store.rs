//! Which computers may join. Approvals are kept on disk, refusals until the hub restarts.
use super::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What a computer says about itself. Not proof of anything: the code is what identifies it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    pub name: String,
    pub os: String,
    pub version: String,
    /// As providers name it: `x64` or `arm64`. Empty for workers before 0.4.
    pub arch: String,
    /// Its owner turned the sandbox off: jobs run on the PC itself. Workers before 0.8.3 never do.
    pub unsandboxed: bool,
}

/// Text from another computer, safe to show on one line.
pub fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || " -_.()".contains(*c))
        .take(60)
        .collect()
}

pub fn is_code(s: &str) -> bool {
    s.len() == 11
        && s.split('-')
            .all(|p| p.len() == 5 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Info {
    pub fn from_hello(data: &[u8]) -> Self {
        let i: Self = serde_json::from_slice(data).unwrap_or_default();
        Self {
            name: plain(&i.name),
            os: plain(&i.os),
            version: plain(&i.version),
            arch: match i.arch.as_str() {
                "x86_64" => "x64".into(),
                "aarch64" => "arm64".into(),
                a => plain(a),
            },
            unsandboxed: i.unsandboxed,
        }
    }
}

/// Whether a worker of this version is older than the hub works with. One that doesn't say isn't.
pub fn too_old(version: &str) -> bool {
    let number = |v: &str| -> Option<Vec<u32>> { v.split('.').map(|n| n.parse().ok()).collect() };
    match (number(version), number(MIN_WORKER)) {
        (Some(has), Some(needs)) => has < needs,
        _ => false,
    }
}

/// Whether a worker's `Hello` lists a feature.
pub fn knows(hello: &[u8], feature: &str) -> bool {
    let v: Value = serde_json::from_slice(hello).unwrap_or_default();
    let all = v["features"].as_array();
    all.is_some_and(|f| f.iter().any(|x| x == feature))
}

/// The Playwright versions a worker's `Hello` lists. Those before 0.5 had only one and didn't say.
pub fn playwright(hello: &[u8]) -> Vec<String> {
    let v: Value = serde_json::from_slice(hello).unwrap_or_default();
    let Some(all) = v["playwright"].as_array() else {
        return vec![compute_worker::playwright::FIRST.into()];
    };
    all.iter()
        .take(16)
        .filter_map(|v| v.as_str().map(plain))
        .collect()
}

pub struct Store {
    pub dir: PathBuf,
    rejected: Mutex<BTreeMap<String, Info>>,
    write: Mutex<()>,
}

impl Store {
    pub fn open() -> io::Result<Self> {
        let dir = std::env::var_os("FROGG_WORKERS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
                PathBuf::from(home.unwrap_or_default()).join(".frogg-workers")
            });
        fs::create_dir_all(&dir)?;
        Ok(Self::at(dir))
    }

    pub fn at(dir: PathBuf) -> Self {
        Self {
            dir,
            rejected: Mutex::default(),
            write: Mutex::default(),
        }
    }

    /// Read every time, so a change made by the command line counts at once. A damaged file
    /// approves nobody.
    pub fn approved(&self) -> BTreeMap<String, Info> {
        let text = fs::read(self.dir.join("approved.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    fn change(&self, f: impl FnOnce(&mut BTreeMap<String, Info>)) -> io::Result<()> {
        let _one = self.write.lock().unwrap();
        let mut all = self.approved();
        f(&mut all);
        let tmp = self.dir.join("approved.json.tmp");
        keys::write_private(&tmp, &serde_json::to_vec_pretty(&all)?)?;
        fs::rename(tmp, self.dir.join("approved.json"))
    }

    pub fn approve(&self, code: &str, info: &Info) -> io::Result<()> {
        self.rejected.lock().unwrap().remove(code);
        self.change(|all| drop(all.insert(code.into(), info.clone())))
    }

    pub fn remove(&self, code: &str) -> io::Result<()> {
        self.rejected.lock().unwrap().remove(code);
        self.change(|all| drop(all.remove(code)))
    }

    pub fn reject(&self, code: &str, info: Info) {
        if is_code(code) {
            self.rejected.lock().unwrap().insert(code.into(), info);
        }
    }

    pub fn rejected(&self, code: &str) -> Option<Info> {
        self.rejected.lock().unwrap().get(code).cloned()
    }

    pub fn all_rejected(&self) -> BTreeMap<String, Info> {
        self.rejected.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_strangers_cannot_carry_markup() {
        let i = Info::from_hello(br#"{"name":"<b>[x](http://e)\nPC-1","os":"windows"}"#);
        assert_eq!(i.name, "bx(httpe)PC-1");
        assert_eq!(Info::from_hello(b"junk"), Info::default());
        assert!(is_code("gv7db-tsmq5") && !is_code("../../etc/x") && !is_code("gv7dbtsmq5a"));
    }
}
