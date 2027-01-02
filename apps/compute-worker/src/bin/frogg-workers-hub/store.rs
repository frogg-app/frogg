//! Which computers may join. Approvals are kept on disk, refusals until the hub restarts.
use super::*;
use compute_worker::frame::REMOTE_SETTINGS;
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

/// A worker's own settings, as it says them. Leaves out what this hub doesn't know.
pub fn own_settings(said: &[u8]) -> BTreeMap<String, u32> {
    let v: Value = serde_json::from_slice(said).unwrap_or_default();
    let known = |k: &&str| Some((k.to_string(), v[*k].as_u64()?.try_into().ok()?));
    REMOTE_SETTINGS.iter().filter_map(known).collect()
}

/// Changes a person asked for. `None` with anything in it that isn't one.
pub fn setting_changes(asked: &Value) -> Option<BTreeMap<String, u32>> {
    let known = |(k, v): (&String, &Value)| {
        let v = REMOTE_SETTINGS
            .contains(&k.as_str())
            .then(|| v.as_u64())??;
        Some((k.clone(), v.try_into().ok()?))
    };
    asked.as_object()?.iter().map(known).collect()
}

/// What a person set for a worker on this host. It only narrows what the worker's owner allows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Shown instead of the name the computer gives itself, unless empty.
    pub name: String,
    /// It gets no new jobs. Those it runs go on.
    pub paused: bool,
    pub browsers: bool,
    pub builds: bool,
    pub ci: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            name: String::new(),
            paused: false,
            browsers: true,
            builds: true,
            ci: true,
        }
    }
}

impl Prefs {
    pub fn name<'a>(&'a self, info: &'a Info) -> &'a str {
        match self.name.is_empty() {
            true => &info.name,
            false => &self.name,
        }
    }
}

pub struct Store {
    pub dir: PathBuf,
    prefs: Mutex<BTreeMap<String, Prefs>>,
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
        let prefs = fs::read(dir.join("settings.json")).unwrap_or_default();
        Self {
            dir,
            prefs: Mutex::new(serde_json::from_slice(&prefs).unwrap_or_default()),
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
        self.change(|all| drop(all.remove(code)))?;
        self.change_prefs(|all| drop(all.remove(code)))
    }

    pub fn prefs(&self, code: &str) -> Prefs {
        let all = self.prefs.lock().unwrap();
        all.get(code).cloned().unwrap_or_default()
    }

    pub fn set_prefs(&self, code: &str, mut prefs: Prefs) -> io::Result<()> {
        prefs.name = plain(&prefs.name).trim().into();
        self.change_prefs(|all| drop(all.insert(code.into(), prefs)))
    }

    /// Counts only once it is on disk.
    fn change_prefs(&self, f: impl FnOnce(&mut BTreeMap<String, Prefs>)) -> io::Result<()> {
        let mut all = self.prefs.lock().unwrap();
        let mut new = all.clone();
        f(&mut new);
        if new == *all {
            return Ok(());
        }
        let tmp = self.dir.join("settings.json.tmp");
        keys::write_private(&tmp, &serde_json::to_vec_pretty(&new)?)?;
        fs::rename(tmp, self.dir.join("settings.json"))?;
        *all = new;
        Ok(())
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
    fn settings_are_kept_until_the_worker_is_removed() {
        let d = tempfile::tempdir().unwrap();
        let open = || Store::at(d.path().into());
        let set = Prefs {
            name: " <b>Den ".into(),
            paused: true,
            ..Prefs::default()
        };
        open().set_prefs("a", set).unwrap();
        let has = open().prefs("a");
        assert_eq!((&*has.name, has.paused, has.ci), ("bDen", true, true));
        assert_eq!(open().prefs("b"), Prefs::default());
        open().remove("a").unwrap();
        assert_eq!(open().prefs("a"), Prefs::default());
    }

    #[test]
    fn names_from_strangers_cannot_carry_markup() {
        let i = Info::from_hello(br#"{"name":"<b>[x](http://e)\nPC-1","os":"windows"}"#);
        assert_eq!(i.name, "bx(httpe)PC-1");
        assert_eq!(Info::from_hello(b"junk"), Info::default());
        assert!(is_code("gv7db-tsmq5") && !is_code("../../etc/x") && !is_code("gv7dbtsmq5a"));
    }
}
