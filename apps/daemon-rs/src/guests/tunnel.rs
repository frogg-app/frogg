//! An optional public address: a cloudflared quick tunnel to a sandbox's page, for as long as the
//! sandbox runs.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;

/// Killed when dropped.
pub struct Tunnel {
    pub url: String,
    child: Child,
    pid_file: PathBuf,
}

const CONFIG: &str = "tunnel.yml";
const PID: &str = "tunnel.pid";

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pid_file);
    }
}

impl Tunnel {
    /// Ends the tunnel a daemon that crashed left open. Its number can belong to another program
    /// by now, so the program has to be one started with this sandbox's config.
    pub fn end_leftover(dir: &Path) {
        let Ok(text) = std::fs::read_to_string(dir.join(PID)) else {
            return;
        };
        let _ = std::fs::remove_file(dir.join(PID));
        let Some(pid) = text.trim().parse::<i32>().ok().filter(|pid| *pid > 1) else {
            return;
        };
        let args = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let config = dir.join(CONFIG);
        let config = config.as_os_str().as_encoded_bytes();
        if args.split(|b| *b == 0).any(|arg| arg == config) {
            // SAFETY: only sends a signal.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    /// `dir` is the sandbox's folder on the host. A quick tunnel answers 404 to everything when it
    /// finds the owner's own cloudflared config, so it gets an empty one there.
    pub async fn open(program: &str, port: u16, dir: &Path) -> Result<Self, String> {
        let empty = dir.join(CONFIG);
        std::fs::write(&empty, "").map_err(|e| format!("Cannot write the tunnel's config: {e}"))?;
        let mut command = crate::command::tool(program);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("TUNNEL_") {
                command.env_remove(key);
            }
        }
        crate::command::without_daemon_env(&mut command);
        let mut child = command
            .arg("tunnel")
            .arg("--config")
            .arg(&empty)
            .args([
                "--no-autoupdate",
                "--url",
                &format!("http://127.0.0.1:{port}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "cloudflared is not installed on this host".to_string())?;
        let pid_file = dir.join(PID);
        let pid = child.id().unwrap_or(0).to_string();
        std::fs::write(&pid_file, pid).map_err(|e| format!("Cannot note the tunnel: {e}"))?;
        let mut lines = BufReader::new(child.stderr.take().expect("piped")).lines();
        let find = async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(url) = quick_url(&line) {
                    return Some(url);
                }
            }
            None
        };
        let found = tokio::time::timeout(Duration::from_secs(40), find).await;
        let Ok(Some(url)) = found else {
            return Err("The tunnel did not open".into());
        };
        // Keep reading, or cloudflared stops when the pipe is full.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok(Self {
            url,
            child,
            pid_file,
        })
    }

    pub fn ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

fn quick_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url = line[start..].split([' ', '|', '"']).next()?;
    let name = url
        .strip_prefix("https://")?
        .strip_suffix(".trycloudflare.com")?;
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (name != "api" && !name.is_empty() && name.chars().all(plain)).then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address_in_the_log() {
        let line = "2026-12-31T00:00:00Z INF |  https://a-b-c.trycloudflare.com      |";
        assert_eq!(
            quick_url(line).as_deref(),
            Some("https://a-b-c.trycloudflare.com")
        );
        assert_eq!(quick_url("https://api.trycloudflare.com/tunnel"), None);
        assert_eq!(quick_url("see https://developers.cloudflare.com"), None);
    }

    /// With a stand-in for cloudflared: no tunnel is opened by tests.
    #[tokio::test]
    async fn passes_an_empty_config_and_stops_with_the_sandbox() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("frogg-tunnel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("cloudflared");
        let script = format!(
            "#!/bin/sh\necho \"$@\" > {0}/args\necho $$ > {0}/pid\necho 'INF | https://x-y.trycloudflare.com |' >&2\nexec sleep 60\n",
            dir.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let empty = dir.join(CONFIG);
        let mut tunnel = Tunnel::open(program.to_str().unwrap(), 4567, &dir)
            .await
            .unwrap();
        assert_eq!(tunnel.url, "https://x-y.trycloudflare.com");
        assert!(!tunnel.ended());
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert!(
            args.contains(&format!("--config {}", empty.display())),
            "{args}"
        );
        assert!(args.contains("--url http://127.0.0.1:4567"));
        assert_eq!(std::fs::read_to_string(&empty).unwrap(), "");
        let pid = std::fs::read_to_string(dir.join("pid")).unwrap();
        drop(tunnel);
        let gone = || {
            !Path::new(&format!("/proc/{}/cmdline", pid.trim())).exists()
                || std::fs::read(format!("/proc/{}/cmdline", pid.trim()))
                    .unwrap_or_default()
                    .is_empty()
        };
        for _ in 0..50 {
            if gone() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_leftover_is_ended_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("frogg-tunnel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = |arg: &Path| {
            let mut command = crate::command::tool("sh");
            command.args(["-c", "sleep 60; :", "sh"]).arg(arg);
            command.kill_on_drop(true).spawn().unwrap()
        };
        let mut other = start(Path::new("/elsewhere/tunnel.yml"));
        std::fs::write(dir.join(PID), other.id().unwrap().to_string()).unwrap();
        Tunnel::end_leftover(&dir);
        assert!(matches!(other.try_wait(), Ok(None)), "not ours");
        let mut ours = start(&dir.join(CONFIG));
        std::fs::write(dir.join(PID), ours.id().unwrap().to_string()).unwrap();
        // The arguments are there once the program runs.
        tokio::time::sleep(Duration::from_millis(200)).await;
        Tunnel::end_leftover(&dir);
        let ended = tokio::time::timeout(Duration::from_secs(5), ours.wait()).await;
        assert!(ended.is_ok() && !dir.join(PID).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
