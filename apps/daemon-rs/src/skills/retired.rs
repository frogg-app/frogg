//! Removes the skills the daemon used to write into the provider skill folders
//! (`retired-skills.ts`). That stopped in 1.5.43.
//!
//! A folder goes only when it still holds exactly what the daemon wrote: its manifest names
//! this brand and every file in it is listed there with an unchanged hash. Whatever the user
//! added or edited, and whatever cannot be read, keeps the whole folder.

// COMPAT(skillsRemoved): remove after 2027-09-24.

use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::branding;

const MANIFEST: &str = ".frogg-managed-files.json";

/// Every skill name the daemon ever installed.
const NAMES: [&str; 15] = [
    "frogg",
    "frogg-advisor",
    "frogg-build-monitor",
    "frogg-chat",
    "frogg-committee",
    "frogg-dev",
    "frogg-docs",
    "frogg-epic",
    "frogg-handoff",
    "frogg-help",
    "frogg-i18n",
    "frogg-orchestrate",
    "frogg-orchestrator",
    "frogg-release",
    "frogg-rpc",
];

/// Once, in the background.
pub fn spawn_removal() {
    // Never in the home of whoever runs the tests.
    if cfg!(test) {
        return;
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let Some(home) = home.map(PathBuf::from).filter(|home| home.is_absolute()) else {
        return;
    };
    tokio::task::spawn_blocking(move || {
        let removed = remove(&home);
        if !removed.is_empty() {
            tracing::info!(?removed, "removed skills of an earlier version");
        }
    });
}

/// The folders removed.
fn remove(home: &Path) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for provider in [".agents", ".claude", ".codex"] {
        for name in NAMES {
            let name = if branding::LEGACY_FROGG {
                name.to_string()
            } else {
                format!("{}-{name}", branding::ID)
            };
            let dir = home.join(provider).join("skills").join(name);
            if let Some(files) = untouched(&dir) {
                if delete(&dir, &files) {
                    removed.push(dir);
                }
            }
        }
    }
    removed
}

/// The files of an install nobody touched, relative to `dir`; None keeps it.
fn untouched(dir: &Path) -> Option<Vec<PathBuf>> {
    // `symlink_metadata`: a link is not something the daemon made.
    if !std::fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    let manifest = std::fs::read_to_string(dir.join(MANIFEST)).ok()?;
    let manifest: Value = serde_json::from_str(&manifest).ok()?;
    if !ours(&manifest["brand"]) {
        return None;
    }
    let expected = manifest["files"].as_object()?;
    let mut files = Vec::new();
    list(dir, Path::new(""), &mut files)?;
    for file in files.iter().filter(|file| **file != Path::new(MANIFEST)) {
        let parts: Option<Vec<&str>> = file.iter().map(|part| part.to_str()).collect();
        let parts = parts?;
        // Older installs wrote the names with the separators of their host.
        let hash = expected
            .get(&parts.join("/"))
            .or_else(|| expected.get(&parts.join("\\")))?;
        let digest = Sha256::digest(std::fs::read(dir.join(file)).ok()?);
        let digest: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if hash.as_str() != Some(&digest) {
            return None;
        }
    }
    Some(files)
}

/// `matchesBrand`.
fn ours(brand: &Value) -> bool {
    if brand.is_null() {
        return branding::ID == "frogg";
    }
    brand["id"] == branding::ID && brand["applicationId"] == branding::APPLICATION_ID
}

/// None when something is there that is neither a file nor a folder, or cannot be read.
fn list(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Option<()> {
    for entry in std::fs::read_dir(root.join(relative)).ok()? {
        let entry = entry.ok()?;
        let (kind, path) = (entry.file_type().ok()?, relative.join(entry.file_name()));
        if kind.is_dir() {
            list(root, &path, files)?;
        } else if kind.is_file() {
            files.push(path);
        } else {
            return None;
        }
    }
    Some(())
}

/// Deletes `files` and the folders that leaves empty, so nothing written meanwhile goes too.
/// The manifest goes last: an interrupted removal is finished at the next start.
fn delete(dir: &Path, files: &[PathBuf]) -> bool {
    let (manifest, files): (Vec<_>, Vec<_>) =
        files.iter().partition(|file| **file == Path::new(MANIFEST));
    let deleted = files
        .into_iter()
        .chain(manifest)
        .all(|file| std::fs::remove_file(dir.join(file)).is_ok());
    deleted && remove_empty(dir)
}

fn remove_empty(dir: &Path) -> bool {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_empty(&entry.path());
        }
    }
    std::fs::remove_dir(dir).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn brand() -> Value {
        json!({ "id": branding::ID, "applicationId": branding::APPLICATION_ID })
    }

    struct Home(PathBuf);

    impl Home {
        fn new() -> Self {
            let name = format!("frogg-retired-{}", uuid::Uuid::new_v4());
            Self(std::env::temp_dir().join(name))
        }

        /// A skill as an old daemon left it, with `nested` as the manifest's name of a file in
        /// a folder.
        fn install(&self, provider: &str, name: &str, brand: Value, nested: &str) -> PathBuf {
            let dir = self.0.join(provider).join("skills").join(name);
            std::fs::create_dir_all(dir.join("refs")).unwrap();
            std::fs::write(dir.join("SKILL.md"), "skill").unwrap();
            std::fs::write(dir.join("refs/a.md"), "nested").unwrap();
            let sha = |text: &str| -> String {
                let digest = Sha256::digest(text.as_bytes());
                digest.iter().map(|b| format!("{b:02x}")).collect()
            };
            let mut files = json!({ "SKILL.md": sha("skill") });
            files[nested] = json!(sha("nested"));
            let manifest = json!({ "version": 1, "brand": brand, "files": files });
            std::fs::write(dir.join(MANIFEST), manifest.to_string()).unwrap();
            dir
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_untouched_installs_are_removed() {
        let home = Home::new();
        let install =
            |provider: &str, name: &str| home.install(provider, name, brand(), "refs/a.md");
        let gone = [
            install(".agents", "frogg-dev"),
            home.install(".claude", "frogg-docs", brand(), "refs\\a.md"),
            install(".codex", "frogg"),
        ];
        let edited = install(".claude", "frogg-help");
        std::fs::write(edited.join("SKILL.md"), "my notes").unwrap();
        let added = install(".claude", "frogg-rpc");
        std::fs::write(added.join("refs/mine.md"), "user file").unwrap();
        let no_manifest = install(".claude", "frogg-chat");
        std::fs::remove_file(no_manifest.join(MANIFEST)).unwrap();
        let broken = install(".claude", "frogg-epic");
        std::fs::write(broken.join(MANIFEST), "{").unwrap();
        let other = json!({ "id": "other", "applicationId": "other.app" });
        let kept = [
            edited,
            added,
            no_manifest,
            broken,
            home.install(".claude", "frogg-release", other, "refs/a.md"),
            // Never one of the daemon's.
            install(".claude", "my-own-skill"),
        ];
        let mut removed = remove(&home.0);
        removed.sort();
        assert_eq!(removed, gone);
        assert!(gone.iter().all(|dir| !dir.exists()));
        assert!(kept.iter().all(|dir| dir.join("refs/a.md").exists()));
        assert!(remove(&home.0.join("missing")).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_neither_followed_nor_removed() {
        use std::os::unix::fs::symlink;
        let home = Home::new();
        let target = home.install("elsewhere", "frogg-dev", brand(), "refs/a.md");
        let skills = home.0.join(".claude/skills");
        std::fs::create_dir_all(&skills).unwrap();
        symlink(&target, skills.join("frogg-dev")).unwrap();
        let holds_link = home.install(".claude", "frogg-help", brand(), "refs/a.md");
        symlink(target.join("SKILL.md"), holds_link.join("link.md")).unwrap();
        assert!(remove(&home.0).is_empty());
        assert!(target.join("SKILL.md").exists() && holds_link.join("SKILL.md").exists());
    }
}
