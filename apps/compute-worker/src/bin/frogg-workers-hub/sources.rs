//! Which of a project's files go to a worker: what git tracks plus new files, but nothing git
//! ignores and nothing that looks like a secret, tracked or not.
use compute_worker::{
    builds::{hex, Source},
    pack,
};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

/// Never sent, whatever git says.
pub fn is_secret(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or_default();
    let example = [".example", ".sample", ".template", ".dist"];
    let env = name == ".env" || name.starts_with(".env.") || name.ends_with(".env");
    let folder = |f: &str| path.starts_with(&format!("{f}/")) || path.contains(&format!("/{f}/"));
    (env && !example.iter().any(|e| name.ends_with(e)))
        || [".git", ".ssh", ".aws", ".gnupg", ".kube"]
            .into_iter()
            .any(folder)
        || path.ends_with(".cargo/credentials")
        || path.ends_with(".docker/config.json")
        || path.ends_with(".claude/settings.local.json")
        || [
            ".npmrc",
            ".netrc",
            "_netrc",
            ".pypirc",
            ".git-credentials",
            ".pgpass",
            ".htpasswd",
            "credentials.json",
            "credentials.toml",
            "secrets.json",
            "secrets.toml",
            "secrets.yml",
            "secrets.yaml",
            "service-account.json",
            "key.properties",
            ".git",
        ]
        .contains(&name)
        || ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&name)
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".jks",
            ".keystore",
            ".p8",
            ".ppk",
            ".kdbx",
            ".age",
        ]
        .iter()
        .any(|e| name.ends_with(e))
}

pub fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("can't run git: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(o.stdout)
}

pub struct Sources {
    pub top: PathBuf,
    pub files: Vec<Source>,
    pub secrets: Vec<String>,
    pub skipped: Vec<String>,
}

/// `only` limits it to these files and folders, relative to `top`.
pub fn collect(top: &Path, only: &[String]) -> Result<Sources, String> {
    let list = git(top, &["ls-files", "-z", "-co", "--exclude-standard"])?;
    let mut s = Sources {
        top: top.into(),
        files: Vec::new(),
        secrets: Vec::new(),
        skipped: Vec::new(),
    };
    let mut names: Vec<&[u8]> = list.split(|b| *b == 0).filter(|n| !n.is_empty()).collect();
    names.sort();
    names.dedup();
    for name in names {
        let shown = String::from_utf8_lossy(name).into_owned();
        let below = |o: &String| shown == *o || shown.starts_with(&format!("{o}/"));
        if !only.is_empty() && !only.iter().any(below) {
            continue;
        }
        let path = top.join(&shown);
        // Deleted but not committed yet.
        let Ok(m) = path.symlink_metadata() else {
            continue;
        };
        if is_secret(&shown) {
            s.secrets.push(shown);
        } else if !m.is_file() || pack::inside(&shown).is_none() {
            // Links could lead to ignored files or out of the project.
            s.skipped.push(shown);
        } else {
            let (sha, size) = hash(&path).map_err(|e| format!("{shown}: {e}"))?;
            #[cfg(unix)]
            let exec = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let exec = false;
            s.files.push(Source {
                path: shown,
                size,
                sha,
                exec,
            });
        }
    }
    Ok(s)
}

fn hash(p: &Path) -> io::Result<(String, u64)> {
    let mut h = Sha256::new();
    let n = io::copy(&mut fs::File::open(p)?, &mut h)?;
    Ok((hex(&h.finalize()), n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_tracked_and_new_files_but_no_secrets_ignored_files_or_links() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        git(top, &["init", "-q"]).unwrap();
        let put = |p: &str| {
            fs::create_dir_all(top.join(p).parent().unwrap()).unwrap();
            fs::write(top.join(p), p).unwrap();
        };
        for p in [
            "src/main.rs",
            "new.rs",
            "gone.rs",
            ".env",
            "app/.env.local",
            ".env.example",
            "deploy/server.pem",
            "id_ed25519",
            ".npmrc",
            "target/out",
            "ignored.txt",
            ".cargo/credentials.toml",
            ".cargo/config.toml",
        ] {
            put(p);
        }
        fs::write(top.join(".gitignore"), "target\nignored.txt\n").unwrap();
        // Tracked secrets stay here too.
        git(
            top,
            &[
                "add",
                "-f",
                "src",
                "gone.rs",
                ".env",
                "deploy",
                ".gitignore",
            ],
        )
        .unwrap();
        fs::remove_file(top.join("gone.rs")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("ignored.txt", top.join("link.rs")).unwrap();
        let s = collect(top, &[]).unwrap();
        let names: Vec<_> = s.files.iter().map(|f| f.path.as_str()).collect();
        let want = [
            ".cargo/config.toml",
            ".env.example",
            ".gitignore",
            "new.rs",
            "src/main.rs",
        ];
        assert_eq!(names, want);
        assert_eq!(s.secrets.len(), 6, "{:?}", s.secrets);
        let s = collect(top, &["src".into()]).unwrap();
        assert_eq!(s.files.len(), 1);
    }
}
