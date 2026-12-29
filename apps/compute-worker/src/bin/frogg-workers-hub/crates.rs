//! Packs the crates a build needs, so that cargo works without a network: the `.crate` files for
//! the toolchain's targets and an index for every crate in Cargo.lock ("local registry" to cargo).
use super::toolchain::{self, Pack};
use compute_worker::builds::hex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";
/// Older ones are deleted. They are made again when needed.
const KEEP: usize = 8;

fn cargo(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = Command::new("cargo")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("can't run cargo here to list the crates: {e}"))?;
    if o.status.success() {
        return Ok(o.stdout);
    }
    let text = String::from_utf8_lossy(&o.stderr).trim().to_string();
    Err(format!("cargo can't list this project's crates:\n{text}"))
}

fn metadata(dir: &Path, targets: &[String]) -> Result<Value, String> {
    let mut args = vec![
        "metadata",
        "--format-version=1",
        "--locked",
        "--all-features",
    ];
    for t in targets {
        args.extend(["--filter-platform", t]);
    }
    serde_json::from_slice(&cargo(dir, &args)?).map_err(|e| e.to_string())
}

/// `None` when `dir` isn't a cargo project or uses no crates.
pub fn pack(home: &Path, dir: &Path, targets: &[String]) -> Result<Option<Pack>, String> {
    if !dir.ancestors().any(|d| d.join("Cargo.toml").is_file()) {
        return Ok(None);
    }
    let root = cargo(
        dir,
        &["locate-project", "--workspace", "--message-format=plain"],
    )?;
    let lock = PathBuf::from(String::from_utf8_lossy(&root).trim()).with_file_name("Cargo.lock");
    let lock = fs::read_to_string(&lock).map_err(|_| "this project has no Cargo.lock yet")?;
    let key = Sha256::digest(format!("1\n{}\n{lock}", targets.join(",")));
    let note = home
        .join("crates")
        .join(format!("{}.json", hex(&key[..16])));
    if let Some(p) = known(home, &note) {
        return Ok(Some(p));
    }
    let locked = checksums(&lock)?;
    if locked.is_empty() {
        return Ok(None);
    }
    eprintln!("[frogg-workers] packing the crates in Cargo.lock");
    let every = metadata(dir, &[])?;
    let needed: BTreeSet<String> = packages(&metadata(dir, targets)?).map(file_name).collect();
    let mut index: BTreeMap<String, String> = BTreeMap::new();
    for p in packages(&every) {
        let sum = locked
            .get(&file_name(p))
            .ok_or_else(|| format!("{} is not in Cargo.lock", file_name(p)))?;
        let name = p["name"].as_str().unwrap_or_default();
        let lines = index.entry(index_path(name)).or_default();
        *lines += &format!("{}\n", index_line(p, sum));
    }
    let files = crate_files(&needed)?;
    let pack = toolchain::save(home, 3, |w| {
        for (path, text) in &index {
            w.file(path, false, text.len() as u64, text.as_bytes())?;
        }
        files.iter().try_for_each(|(name, path)| w.tree(path, name))
    })
    .map_err(|e| e.to_string())?;
    let save = || -> std::io::Result<()> {
        fs::create_dir_all(note.parent().unwrap())?;
        fs::write(&note, serde_json::to_vec(&pack)?)
    };
    save().map_err(|e| e.to_string())?;
    tidy(home);
    Ok(Some(pack))
}

fn known(home: &Path, note: &Path) -> Option<Pack> {
    let p: Pack = serde_json::from_slice(&fs::read(note).ok()?).ok()?;
    let file = toolchain::pack_path(home, &p.sha256);
    fs::metadata(file).ok().filter(|m| m.len() == p.size)?;
    let touch = fs::File::options().append(true).open(note);
    let _ = touch.and_then(|f| f.set_modified(SystemTime::now()));
    Some(p)
}

fn tidy(home: &Path) {
    let list = fs::read_dir(home.join("crates")).into_iter().flatten();
    let mut all: Vec<_> = list
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort();
    all.reverse();
    let read = |p: &Path| serde_json::from_slice::<Pack>(&fs::read(p).ok()?).ok();
    let kept: Vec<_> = all.iter().take(KEEP).filter_map(|(_, p)| read(p)).collect();
    for (_, note) in all.iter().skip(KEEP) {
        if let Some(p) = read(note).filter(|p| kept.iter().all(|k| k.sha256 != p.sha256)) {
            let _ = fs::remove_file(toolchain::pack_path(home, &p.sha256));
        }
        let _ = fs::remove_file(note);
    }
}

/// `name-version` to checksum. Crates from anywhere but crates.io can't be packed.
fn checksums(lock: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for part in lock.split("[[package]]").skip(1) {
        let get = |key: &str| {
            let start = format!("{key} = \"");
            part.lines()
                .find_map(|l| l.strip_prefix(&start)?.strip_suffix('"'))
        };
        let (Some(name), Some(version)) = (get("name"), get("version")) else {
            continue;
        };
        match (get("source"), get("checksum")) {
            (None, _) => {}
            (Some(REGISTRY), Some(sum)) => {
                out.insert(format!("{name}-{version}"), sum.to_string());
            }
            (Some(from), _) => {
                return Err(format!("{name} comes from {from}, only crates.io works"))
            }
        }
    }
    Ok(out)
}

fn packages(m: &Value) -> impl Iterator<Item = &Value> {
    let all = m["packages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    all.iter().filter(|p| p["source"] == REGISTRY)
}

fn file_name(p: &Value) -> String {
    let text = |k: &str| p[k].as_str().unwrap_or_default();
    format!("{}-{}", text("name"), text("version"))
}

fn index_path(name: &str) -> String {
    let n = name.to_lowercase();
    match n.len() {
        1 | 2 => format!("index/{}/{n}", n.len()),
        3 => format!("index/3/{}/{n}", &n[..1]),
        _ => format!("index/{}/{}/{n}", &n[..2], &n[2..4]),
    }
}

/// What crates.io's index says about a crate, from what cargo read in the crate itself.
fn index_line(p: &Value, sum: &str) -> Value {
    let dep = |d: &Value| {
        let (name, rename) = (&d["name"], &d["rename"]);
        let renamed = rename.is_string();
        json!({
            "name": if renamed { rename } else { name },
            "package": if renamed { name } else { &Value::Null },
            "req": d["req"], "features": d["features"], "optional": d["optional"],
            "default_features": d["uses_default_features"], "target": d["target"],
            "kind": d["kind"].as_str().unwrap_or("normal"),
        })
    };
    let deps = p["dependencies"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    json!({
        "name": p["name"], "vers": p["version"], "cksum": sum, "yanked": false, "v": 2,
        "deps": deps.iter().map(dep).collect::<Vec<_>>(), "features": p["features"], "links": p["links"],
    })
}

fn crate_files(needed: &BTreeSet<String>) -> Result<Vec<(String, PathBuf)>, String> {
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cargo")));
    let cache = home.unwrap_or_default().join("registry").join("cache");
    let dirs: Vec<_> = fs::read_dir(&cache)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    let find = |name: &String| {
        let file = format!("{name}.crate");
        let path = dirs
            .iter()
            .map(|d| d.path().join(&file))
            .find(|p| p.is_file());
        path.map(|p| (file, p))
            .ok_or_else(|| format!("{name} is not in {}", cache.display()))
    };
    needed.iter().map(find).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_lock_file_and_refuses_other_sources() {
        let lock = format!("version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"{REGISTRY}\"\nchecksum = \"ab\"\n\n[[package]]\nname = \"me\"\nversion = \"0.1.0\"\n");
        let all = checksums(&lock).unwrap();
        assert_eq!(
            all.into_iter().collect::<Vec<_>>(),
            [("a-1.0.0".into(), "ab".into())]
        );
        let git = "[[package]]\nname = \"g\"\nversion = \"1.0.0\"\nsource = \"git+https://x\"\n";
        assert!(checksums(git).is_err());
        assert_eq!(index_path("a"), "index/1/a");
        assert_eq!(index_path("syn"), "index/3/s/syn");
        assert_eq!(index_path("Serde_json"), "index/se/rd/serde_json");
    }
}
