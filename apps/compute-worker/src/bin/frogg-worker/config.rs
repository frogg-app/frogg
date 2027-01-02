//! Owner settings. They live on this PC. People in Frogg can change the limits and job types too, and the
//! sandbox where the owner allows that.
use compute_worker::frame::REMOTE_SETTINGS;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::{fs, io, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub link: String,
    /// CPU limit once nobody has touched the PC for `idle_minutes`.
    pub idle_cpu_percent: u8,
    /// CPU limit while someone is using it lightly.
    pub in_use_cpu_percent: u8,
    pub idle_minutes: u64,
    /// Pause when everything else on the PC uses more than this much CPU.
    pub busy_cpu_percent: u8,
    /// Start nothing while more than this much of the PC's memory is in use. 100 is never.
    pub busy_memory_percent: u8,
    /// The same for the graphics card.
    pub busy_gpu_percent: u8,
    pub idle_browsers: u8,
    pub in_use_browsers: u8,
    pub sandbox_memory_mb: u32,
    /// Stop the sandbox after this long without work.
    pub keep_warm_minutes: u64,
    pub run_on_battery: bool,
    /// Run build jobs, in the sandbox. Browsers alone are the default.
    pub accept_builds: bool,
    /// Run CI jobs, in a sandbox of their own that has internet through the Frogg host.
    pub accept_ci: bool,
    /// Most disk space for tools kept between builds and CI jobs.
    pub pack_cache_mb: u64,
    /// Run every job on this PC itself instead of in the sandbox. Much faster, and nothing then
    /// keeps a job from what its owner can read and change. Off unless the owner turns it on.
    pub no_sandbox: bool,
    /// Lets Frogg turn the sandbox off from the host. Turning it on again needs no permission.
    pub remote_sandbox: bool,
    /// Get newer Frogg Workers from Frogg's releases and start them, without being asked.
    pub auto_update: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            link: String::new(),
            idle_cpu_percent: 80,
            in_use_cpu_percent: 50,
            idle_minutes: 10,
            busy_cpu_percent: 50,
            busy_memory_percent: 80,
            busy_gpu_percent: 50,
            idle_browsers: 4,
            in_use_browsers: 2,
            sandbox_memory_mb: 6144,
            keep_warm_minutes: 5,
            run_on_battery: false,
            accept_builds: false,
            accept_ci: false,
            pack_cache_mb: 6000,
            no_sandbox: false,
            remote_sandbox: false,
            auto_update: true,
        }
    }
}

/// What compiling a big project needs.
const BUILD_MEMORY_MB: u32 = 12_288;

impl Config {
    /// One change from the settings page. False for a name it doesn't know.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set(&mut self, key: &str, value: u32) -> bool {
        let within = |min: u32, max: u32| value.clamp(min, max);
        match key {
            "inUseCpuPercent" => self.in_use_cpu_percent = within(10, 100) as u8,
            "idleCpuPercent" => self.idle_cpu_percent = within(10, 100) as u8,
            "busyCpuPercent" => self.busy_cpu_percent = within(10, 100) as u8,
            "busyMemoryPercent" => self.busy_memory_percent = within(10, 100) as u8,
            "busyGpuPercent" => self.busy_gpu_percent = within(10, 100) as u8,
            "idleMinutes" => self.idle_minutes = within(1, 120).into(),
            "inUseBrowsers" => self.in_use_browsers = within(0, 16) as u8,
            "idleBrowsers" => self.idle_browsers = within(0, 16) as u8,
            "sandboxMemoryMb" => self.sandbox_memory_mb = within(2048, 131_072),
            "packCacheMb" => self.pack_cache_mb = within(1000, 100_000).into(),
            "keepWarmMinutes" => self.keep_warm_minutes = within(1, 120).into(),
            "runOnBattery" => self.run_on_battery = value != 0,
            "autoUpdate" => self.auto_update = value != 0,
            _ => return false,
        }
        true
    }

    /// What Frogg asked for. Says whether that changed anything, or why it may not.
    pub fn ask_sandbox(&mut self, on: bool) -> Result<bool, &'static str> {
        if !on && !self.remote_sandbox {
            return Err("this PC's owner doesn't let Frogg turn the sandbox off");
        }
        let changed = self.no_sandbox == on;
        self.no_sandbox = !on;
        Ok(changed)
    }

    /// What Frogg sees and can change.
    pub fn remote(&self) -> BTreeMap<&'static str, u32> {
        let all = serde_json::to_value(self).unwrap_or_default();
        let number = |v: &serde_json::Value| match v.as_bool() {
            Some(on) => on.into(),
            None => v.as_u64().unwrap_or(0) as u32,
        };
        REMOTE_SETTINGS.map(|k| (k, number(&all[k]))).into()
    }

    /// Takes what Frogg asked for, all of it or nothing. Gives what changed, in words.
    pub fn ask_settings(&mut self, asked: &[u8]) -> Result<Vec<String>, &'static str> {
        let asked: BTreeMap<String, u32> =
            serde_json::from_slice(asked).map_err(|_| "what Frogg sent makes no sense")?;
        let mut new = self.clone();
        for (key, value) in &asked {
            let known = match key.as_str() {
                "acceptBuilds" => {
                    new.accept_builds = *value != 0;
                    true
                }
                "acceptCi" => {
                    new.accept_ci = *value != 0;
                    true
                }
                k => REMOTE_SETTINGS.contains(&k) && new.set(k, *value),
            };
            if !known {
                return Err("Frogg can't change that one");
            }
        }
        let (old, now) = (self.remote(), new.remote());
        let changed = now.iter().filter(|(k, v)| old[*k] != **v);
        let words = changed
            .map(|(k, v)| format!("{k} {} to {v}", old[k]))
            .collect();
        *self = new;
        Ok(words)
    }

    /// What the settings page shows, by the same names. Never the pairing link.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn shown(&self, pc_mb: u32) -> serde_json::Value {
        let mut all = serde_json::to_value(self).unwrap_or_default();
        if let Some(all) = all.as_object_mut() {
            all.remove("link");
            all.insert("pcMemoryMb".into(), pc_mb.into());
            all.insert("usedMemoryMb".into(), self.sandbox_memory(pc_mb).into());
        }
        all
    }

    /// More than set when builds or CI jobs are on, but then at most a third of the PC's memory.
    pub fn sandbox_memory(&self, pc_mb: u32) -> u32 {
        let builds = if self.accept_builds || self.accept_ci {
            BUILD_MEMORY_MB.min(pc_mb / 3)
        } else {
            0
        };
        self.sandbox_memory_mb.max(builds)
    }
}

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FROGG_WORKER_DIR") {
        return d.into();
    }
    let (var, name) = if cfg!(windows) {
        ("LOCALAPPDATA", "FroggWorker")
    } else {
        ("HOME", ".frogg-worker")
    };
    PathBuf::from(std::env::var_os(var).unwrap_or_default()).join(name)
}

/// `set:inUseCpuPercent:50`, from the settings page.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub fn setting(message: &str) -> Option<(&str, u32)> {
    let (key, n) = message.strip_prefix("set:")?.split_once(':')?;
    Some((key, n.parse().ok()?))
}

pub fn load() -> io::Result<Config> {
    match fs::read_to_string(dir().join("settings.json")) {
        Ok(t) => {
            serde_json::from_str(&t).map_err(|e| io::Error::other(format!("settings.json: {e}")))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e),
    }
}

pub fn save(c: &Config) -> io::Result<()> {
    fs::write(
        dir().join("settings.json"),
        serde_json::to_string_pretty(c)? + "\n",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_changes_only_what_it_shows() {
        let mut c = Config {
            link: "secret".into(),
            ..Config::default()
        };
        let before = c.shown(65_536);
        assert!(before.get("link").is_none());
        assert!(c.set("inUseCpuPercent", 500) && c.in_use_cpu_percent == 100);
        assert!(c.set("runOnBattery", 1) && c.run_on_battery);
        assert_eq!(before["noSandbox"], false);
        for key in [
            "link",
            "acceptBuilds",
            "acceptCi",
            "noSandbox",
            "remoteSandbox",
            "nope",
        ] {
            assert!(!c.set(key, 1));
        }
        assert_eq!(c.link, "secret");
        for key in [
            "busyCpuPercent",
            "busyMemoryPercent",
            "busyGpuPercent",
            "idleMinutes",
            "inUseBrowsers",
            "idleBrowsers",
        ] {
            assert!(before.get(key).is_some() && c.set(key, 7));
            assert_eq!(
                c.shown(0)[key],
                if key.starts_with("busy") { 10 } else { 7 }
            );
        }
    }

    #[test]
    fn frogg_turns_the_sandbox_off_only_with_permission() {
        let mut c = Config::default();
        assert!(c.ask_sandbox(false).is_err() && !c.no_sandbox);
        c.remote_sandbox = true;
        assert!(c.ask_sandbox(false) == Ok(true) && c.no_sandbox);
        assert_eq!(c.ask_sandbox(false), Ok(false));
        c.remote_sandbox = false;
        assert!(c.ask_sandbox(true) == Ok(true) && !c.no_sandbox);
    }

    #[test]
    fn frogg_changes_only_limits_and_job_types() {
        let mut c = Config::default();
        let ask = br#"{"idleCpuPercent":95,"acceptCi":1,"idleBrowsers":99}"#;
        let said = c.ask_settings(ask).unwrap();
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(c.accept_ci && c.idle_cpu_percent == 95 && c.idle_browsers == 16);
        assert!(c.ask_settings(ask).unwrap().is_empty());
        for key in ["noSandbox", "remoteSandbox", "autoUpdate", "link"] {
            let bad = format!(r#"{{"idleCpuPercent":20,"{key}":1}}"#);
            assert!(c.ask_settings(bad.as_bytes()).is_err(), "{key}");
            assert!(!c.remote().contains_key(key));
        }
        assert!(
            c.ask_settings(b"[]").is_err() && c.ask_settings(br#"{"idleMinutes":-1}"#).is_err()
        );
        assert_eq!(c.idle_cpu_percent, 95);
        // Each name is one the settings have.
        let all = serde_json::to_value(&c).unwrap();
        assert!(REMOTE_SETTINGS.iter().all(|k| all.get(k).is_some()));
    }

    #[test]
    fn builds_get_more_memory_where_there_is_some() {
        let mut c = Config::default();
        assert_eq!(c.sandbox_memory(65_536), 6144);
        c.accept_builds = true;
        assert_eq!(c.sandbox_memory(65_536), 12_288);
        assert_eq!(c.sandbox_memory(24_576), 8192);
        assert_eq!(c.sandbox_memory(8192), 6144);
        (c.accept_builds, c.accept_ci) = (false, true);
        assert_eq!(c.sandbox_memory(65_536), 12_288);
        c.sandbox_memory_mb = 20_000;
        assert_eq!(c.sandbox_memory(65_536), 20_000);
    }
}
