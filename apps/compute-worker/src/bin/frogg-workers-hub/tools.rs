//! Tool packs: what CI jobs can ask for by name, such as `git` or `android`. Made on this host by
//! `scripts/make-tools.mjs`, which calls `tools add`. Rust toolchains (`toolchain.rs`) count too.
use super::{
    toolchain::{self, Pack},
    *,
};
use compute_worker::runs;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolPack {
    pub version: String,
    #[serde(default)]
    pub path: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(flatten)]
    pub pack: Pack,
}

impl ToolPack {
    pub fn tool(&self, name: &str) -> runs::Tool {
        runs::Tool {
            name: name.into(),
            path: self.path.clone(),
            env: self.env.clone(),
        }
    }
}

const SYSTEMS: [&str; 3] = ["windows", "linux", "macos"];

fn from_toolchain(t: toolchain::Toolchain) -> ToolPack {
    let mut path = vec!["bin".to_string()];
    let host = t.targets.first().cloned().unwrap_or_default();
    // Where Rust for windows-gnu keeps its own linker.
    if host.ends_with("windows-gnu") {
        path.push(format!("lib/rustlib/{host}/bin/self-contained"));
    }
    ToolPack {
        version: host,
        path,
        env: BTreeMap::new(),
        pack: t.pack,
    }
}

/// By name, for one system. Read every time, so a new pack counts at once.
pub fn all(dir: &Path, os: &str) -> BTreeMap<String, ToolPack> {
    let rust = toolchain::all(dir).into_iter().filter(|(_, t)| t.os == os);
    let mut all: BTreeMap<_, _> = rust.map(|(n, t)| (n, from_toolchain(t))).collect();
    if !SYSTEMS.contains(&os) {
        return all;
    }
    let files = fs::read_dir(dir.join("tools").join(os))
        .into_iter()
        .flatten();
    for e in files.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pack = fs::read(e.path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let (Some(name), Some(pack)) = (name.strip_suffix(".json"), pack) {
            all.insert(name.into(), pack);
        }
    }
    all
}

/// All of them on some system.
pub fn exist(dir: &Path, names: &[String], os: &str) -> bool {
    let has = |os: &str| {
        let all = all(dir, os);
        names.iter().all(|n| all.contains_key(n))
    };
    if os.is_empty() {
        SYSTEMS.into_iter().any(has)
    } else {
        has(os)
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::other(why.to_string())
}

fn add(dir: &Path, name: &str, folder: &str, os: &str, more: &[String]) -> io::Result<()> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b);
    if name.is_empty() || name.starts_with('.') || !name.bytes().all(plain) {
        return Err(bad("use lowercase letters, digits, - _ . in the name"));
    }
    if !SYSTEMS.contains(&os) {
        return Err(bad("the system is windows, linux or macos"));
    }
    let (mut version, mut path, mut env) = (String::new(), Vec::new(), BTreeMap::new());
    for pair in more.chunks(2) {
        match pair {
            [k, v] if k == "--version" => version = v.clone(),
            [k, v] if k == "--path" && compute_worker::pack::inside(v).is_some() => {
                path.push(v.clone())
            }
            [k, v] if k == "--env" => {
                let (k, v) = v
                    .split_once('=')
                    .ok_or_else(|| bad("--env is NAME=value"))?;
                env.insert(k.into(), v.into());
            }
            _ => return Err(bad(&format!("unusable option {}", pair[0]))),
        }
    }
    let pack = toolchain::save_folder(dir, Path::new(folder))?;
    let t = ToolPack {
        version,
        path,
        env,
        pack,
    };
    let old = all(dir, os).remove(name).map(|t| t.pack.sha256);
    let to = dir.join("tools").join(os);
    fs::create_dir_all(&to)?;
    fs::write(
        to.join(format!("{name}.json")),
        serde_json::to_vec_pretty(&t)?,
    )?;
    drop_pack(dir, old.filter(|o| *o != t.pack.sha256));
    println!("{name}: {} MB, {}", t.pack.size >> 20, t.pack.sha256);
    Ok(())
}

/// Deletes a pack file, unless some tool still uses it.
fn drop_pack(dir: &Path, sha: Option<String>) {
    let used = |sha: &String| {
        SYSTEMS
            .iter()
            .any(|os| all(dir, os).values().any(|t| t.pack.sha256 == *sha))
    };
    if let Some(o) = sha.filter(|o| !used(o)) {
        let _ = fs::remove_file(toolchain::pack_path(dir, &o));
    }
}

fn remove(dir: &Path, name: &str, os: &str) -> io::Result<()> {
    // `all` has only plain file names, so nothing else can be deleted through these.
    let old = all(dir, os).remove(name).map(|t| t.pack.sha256);
    let file = dir.join("tools").join(os).join(format!("{name}.json"));
    if old.is_none() || !file.is_file() {
        return Err(bad("there is no such tool pack"));
    }
    fs::remove_file(file)?;
    drop_pack(dir, old);
    Ok(())
}

pub fn main(args: &[String]) -> i32 {
    let done = Store::open().and_then(|s| match args {
        [list] if list == "list" => {
            for os in SYSTEMS {
                for (name, t) in all(&s.dir, os) {
                    println!("{name}: {os}, {} MB, {}", t.pack.size >> 20, t.version);
                }
            }
            Ok(())
        }
        [cmd, name, folder, os, more @ ..] if cmd == "add" => add(&s.dir, name, folder, os, more),
        [cmd, name, os] if cmd == "remove" => remove(&s.dir, name, os),
        _ => Err(bad(
            "usage: frogg-workers-hub tools list | add <name> <folder> <windows|linux|macos> [--version <text>] [--path <folder in it>]... [--env <NAME=value>]... | remove <name> <windows|linux|macos>",
        )),
    });
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_a_tool_keeps_a_pack_another_one_uses() {
        let dir = std::env::temp_dir().join(format!("frogg-tools-{}", std::process::id()));
        let from = dir.join("from");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("a.txt"), "a").unwrap();
        let add = |name: &str| add(&dir, name, from.to_str().unwrap(), "windows", &[]).unwrap();
        add("one");
        add("two");
        let pack = toolchain::pack_path(&dir, &all(&dir, "windows")["one"].pack.sha256);
        remove(&dir, "one", "windows").unwrap();
        assert!(pack.is_file() && all(&dir, "windows").len() == 1);
        assert!(remove(&dir, "one", "windows").is_err());
        assert!(remove(&dir, "../two", "windows").is_err());
        remove(&dir, "two", "windows").unwrap();
        assert!(!pack.exists() && all(&dir, "windows").is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
