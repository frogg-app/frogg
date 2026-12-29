//! Toolchain packs: a compiler for the workers' system, made here because the sandbox has no
//! network. `scripts/make-toolchain.mjs` downloads one and calls `toolchain add`.
use super::*;
use compute_worker::{builds::hex, pack};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pack {
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Toolchain {
    /// As in `Info::os`.
    pub os: String,
    /// What it can build for. The first is the system it runs on.
    pub targets: Vec<String>,
    #[serde(flatten)]
    pub pack: Pack,
}

pub fn pack_path(dir: &Path, sha: &str) -> PathBuf {
    dir.join("packs").join(sha)
}

struct Hashing<W>(W, Sha256, u64);
impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.0.write(b)?;
        self.1.update(&b[..n]);
        self.2 += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Writes a compressed pack into `dir`, named by its hash.
pub fn save(
    dir: &Path,
    level: i32,
    fill: impl FnOnce(&mut pack::Writer<&mut dyn Write>) -> io::Result<()>,
) -> io::Result<Pack> {
    let packs = dir.join("packs");
    fs::create_dir_all(&packs)?;
    let part = packs.join(format!("{}.part", std::process::id()));
    let done = (|| {
        let file = Hashing(fs::File::create(&part)?, Sha256::new(), 0);
        let mut z = zstd::Encoder::new(file, level)?;
        let mut w = pack::Writer::new(&mut z as &mut dyn Write);
        fill(&mut w)?;
        w.finish()?;
        let Hashing(_, hash, size) = z.finish()?;
        let sha256 = hex(&hash.finalize());
        fs::rename(&part, pack_path(dir, &sha256))?;
        Ok(Pack { sha256, size })
    })();
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

/// What is in the folder, at the top of the pack.
pub fn save_folder(dir: &Path, folder: &Path) -> io::Result<Pack> {
    save(dir, 12, |w| {
        let mut top = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
        top.sort_by_key(fs::DirEntry::file_name);
        top.iter()
            .try_for_each(|e| w.tree(&e.path(), &e.file_name().to_string_lossy()))
    })
}

pub fn all(dir: &Path) -> BTreeMap<String, Toolchain> {
    let files = fs::read_dir(dir.join("toolchains")).into_iter().flatten();
    let one = |e: fs::DirEntry| {
        let name = e.file_name().into_string().ok()?;
        let t = serde_json::from_slice(&fs::read(e.path()).ok()?).ok()?;
        Some((name.strip_suffix(".json")?.to_string(), t))
    };
    files.flatten().filter_map(one).collect()
}

/// The one named, or the only one.
pub fn find(dir: &Path, name: Option<&str>) -> Result<Toolchain, String> {
    let mut all = all(dir);
    let names = all.keys().cloned().collect::<Vec<_>>().join(", ");
    match name {
        Some(n) => all
            .remove(n)
            .ok_or(format!("no toolchain named {n}. There is: {names}")),
        None if all.len() == 1 => Ok(all.into_values().next().unwrap()),
        None if all.is_empty() => {
            Err("no toolchain pack here yet. Make one with scripts/make-toolchain.mjs".into())
        }
        None => Err(format!("choose one with --toolchain: {names}")),
    }
}

pub fn main(args: &[String]) -> i32 {
    let done = (|| -> io::Result<()> {
        let dir = Store::open()?.dir;
        match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["list"] => {
                for (name, t) in all(&dir) {
                    println!(
                        "{name}: {}, {} MB, for {}",
                        t.os,
                        t.pack.size >> 20,
                        t.targets.join(", ")
                    );
                }
                Ok(())
            }
            ["add", name, folder, os, targets] => {
                if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
                    return Err(io::Error::other("use letters, digits, - _ . in the name"));
                }
                let folder = Path::new(folder);
                let pack = save_folder(&dir, folder)?;
                let t = Toolchain {
                    os: os.into(),
                    targets: targets.split(',').map(Into::into).collect(),
                    pack,
                };
                let old = all(&dir).remove(name).map(|t| t.pack.sha256);
                fs::create_dir_all(dir.join("toolchains"))?;
                let file = dir.join("toolchains").join(format!("{name}.json"));
                fs::write(file, serde_json::to_vec_pretty(&t)?)?;
                // The pack this one replaces, unless another name uses it too.
                if let Some(o) = old.filter(|o| all(&dir).values().all(|t| t.pack.sha256 != *o)) {
                    let _ = fs::remove_file(pack_path(&dir, &o));
                }
                println!("{name}: {} MB, {}", t.pack.size >> 20, t.pack.sha256);
                Ok(())
            }
            _ => Err(io::Error::other(
                "usage: frogg-workers-hub toolchain list | add <name> <folder> <windows|linux|macos> <target,...>",
            )),
        }
    })();
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
