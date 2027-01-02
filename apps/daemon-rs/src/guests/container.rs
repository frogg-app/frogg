//! The container of one sandbox. It is created, then read back from Docker and compared with
//! what was asked, and only then started: a Docker that ignores a limit gets no sandbox.
//!
//! It has no network (`--network none`): no route to this host, the LAN or the internet, and no
//! DNS. The model gateway and the egress proxy are unix sockets in a read-only folder, and the
//! sandbox's own page is a socket in another.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

pub const LABEL: &str = "app.frogg.sandbox";
/// On the image: the CLIs it has, separated by spaces.
pub const PROVIDERS_LABEL: &str = "app.frogg.sandbox.providers";

const MEMORY: u64 = 4 << 30;
const CPUS: f64 = 2.0;
const PIDS: i64 = 512;
const QUICK: Duration = Duration::from_secs(30);

pub struct Spec {
    pub name: String,
    pub id: String,
    pub image: String,
    pub user: (u32, u32),
    /// The clone, writable.
    pub project: PathBuf,
    /// The path of the clone inside.
    pub project_inside: String,
    /// The guest's home and daemon state, writable.
    pub state: PathBuf,
    /// `guest.json`, read-only.
    pub config: PathBuf,
    /// The gateway and egress sockets, read-only.
    pub out: PathBuf,
    /// Where the sandbox puts its page's socket.
    pub page: PathBuf,
    /// Whether cloudflared is in front of the page.
    pub tunnel: bool,
}

/// Where the egress proxy answers inside. Set here and not only in the image: Docker's CLI adds
/// the owner's own proxies from `~/.docker/config.json`, password included, unless they are.
const PROXY: &str = "http://127.0.0.1:3128";
const LOCAL: &str = "127.0.0.1,localhost";

fn environment(tunnel: bool) -> Vec<String> {
    let mut all = Vec::new();
    for (name, value) in [
        ("HTTP_PROXY", PROXY),
        ("HTTPS_PROXY", PROXY),
        ("FTP_PROXY", PROXY),
        ("ALL_PROXY", ""),
        ("NO_PROXY", LOCAL),
    ] {
        all.push(format!("{name}={value}"));
        all.push(format!("{}={value}", name.to_lowercase()));
    }
    if tunnel {
        // cloudflared adds the visitor's address, and sign-in failures count by address. Without
        // a tunnel nobody vouches for that header, so all visitors count as one.
        all.push("FROGG_TRUSTED_PROXIES=loopback".into());
    }
    all
}

const STATE: &str = "/home/guest";
const CONFIG: &str = "/etc/frogg-guest";
const OUT: &str = "/run/frogg/out";
const PAGE: &str = "/run/frogg/page";

impl Spec {
    fn mounts(&self) -> [(&Path, &str, bool); 5] {
        [
            (&self.project, &self.project_inside, true),
            (&self.state, STATE, true),
            (&self.config, CONFIG, false),
            (&self.out, OUT, false),
            (&self.page, PAGE, true),
        ]
    }

    fn create_args(&self) -> Result<Vec<String>, String> {
        let mut args: Vec<String> = [
            "create",
            "--pull=never",
            "--network=none",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges:true",
            "--read-only",
            "--ipc=private",
            "--init",
            "--restart=no",
            "--hostname=sandbox",
            "--tmpfs=/tmp:rw,nosuid,nodev,size=1g,mode=1777",
            "--ulimit=core=0",
            // No single file over 8 GB.
            "--ulimit=fsize=8589934592:8589934592",
            "--ulimit=nofile=8192:8192",
            "--log-driver=local",
            "--log-opt=max-size=5m",
            "--log-opt=max-file=2",
        ]
        .map(String::from)
        .to_vec();
        args.push(format!("--name={}", self.name));
        args.push(format!("--label={LABEL}={}", self.id));
        args.push(format!("--user={}:{}", self.user.0, self.user.1));
        args.push(format!("--memory={MEMORY}"));
        args.push(format!("--memory-swap={MEMORY}"));
        args.push(format!("--cpus={CPUS}"));
        args.push(format!("--pids-limit={PIDS}"));
        args.push(format!("--workdir={}", self.project_inside));
        for (from, to, writable) in self.mounts() {
            let from = from
                .to_str()
                .ok_or("The daemon's folder has an unusable name")?;
            if from.contains([',', '"', '\n']) {
                return Err("The daemon's folder has a comma or quote in its name".into());
            }
            let mode = if writable { "" } else { ",readonly" };
            args.push(format!("--mount=type=bind,src={from},dst={to}{mode}"));
        }
        args.extend(
            environment(self.tunnel)
                .iter()
                .map(|e| format!("--env={e}")),
        );
        args.push(self.image.clone());
        Ok(args)
    }

    /// Whether the container has exactly the image's variables and the ones set here.
    fn environment_fits(&self, made: &Value, image: &[String]) -> bool {
        let ours = environment(self.tunnel);
        let name = |e: &str| e.split('=').next().unwrap_or("").to_string();
        let set: Vec<String> = ours.iter().map(|e| name(e)).collect();
        let Some(all) = made["Config"]["Env"].as_array() else {
            return false;
        };
        let has = |e: &String| all.iter().any(|v| v == e.as_str());
        ours.iter().all(has)
            && all.iter().filter_map(Value::as_str).all(|e| {
                ours.iter().any(|o| o == e)
                    || (!set.contains(&name(e)) && image.iter().any(|i| i == e))
            })
    }

    /// Compares what Docker made with what was asked. `image` is the image's own environment.
    fn verify(&self, made: &Value, image: &[String]) -> Result<(), String> {
        let host = &made["HostConfig"];
        let empty = |v: &Value| match v {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        let options: Vec<&str> = host["SecurityOpt"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let has =
            |list: &Value, what: &str| list.as_array().is_some_and(|l| l.iter().any(|v| v == what));
        let checks = [
            ("network", host["NetworkMode"] == "none"),
            (
                "user",
                made["Config"]["User"] == format!("{}:{}", self.user.0, self.user.1),
            ),
            ("privileged", host["Privileged"] == false),
            (
                "capabilities",
                has(&host["CapDrop"], "ALL") && empty(&host["CapAdd"]),
            ),
            (
                "privileges",
                options.iter().any(|o| o.starts_with("no-new-privileges"))
                    && !options.iter().any(|o| o.contains("unconfined")),
            ),
            ("read-only root", host["ReadonlyRootfs"] == true),
            (
                "memory limit",
                host["Memory"] == MEMORY && host["MemorySwap"] == MEMORY,
            ),
            ("CPU limit", host["NanoCpus"] == (CPUS * 1e9) as u64),
            ("process limit", host["PidsLimit"] == PIDS),
            (
                "devices",
                empty(&host["Devices"]) && empty(&host["DeviceRequests"]),
            ),
            ("ports", empty(&host["PortBindings"])),
            ("process space", host["PidMode"] == ""),
            ("user space", host["UsernsMode"] == ""),
            ("message space", host["IpcMode"] == "private"),
            ("folders", self.mounts_match(made)),
            ("environment", self.environment_fits(made, image)),
        ];
        match checks.iter().find(|(_, ok)| !ok) {
            Some((what, _)) => Err(format!("Docker did not apply the sandbox's {what}")),
            None => Ok(()),
        }
    }

    fn mounts_match(&self, made: &Value) -> bool {
        let Some(mounts) = made["Mounts"].as_array() else {
            return false;
        };
        let wanted = self.mounts();
        mounts.len() == wanted.len()
            && wanted.iter().all(|(from, to, writable)| {
                mounts.iter().any(|m| {
                    m["Type"] == "bind"
                        && m["Source"].as_str().map(Path::new) == Some(*from)
                        && m["Destination"] == *to
                        && m["RW"] == *writable
                })
            })
    }

    pub async fn start(&self) -> Result<(), String> {
        remove(&self.name).await?;
        docker(&self.create_args()?, QUICK).await?;
        let started = async {
            let made = docker(&["inspect", "--type=container", &self.name], QUICK).await?;
            let made: Value = serde_json::from_str(&made).map_err(|e| e.to_string())?;
            let format = "--format={{json .Config.Env}}";
            let image = docker(&["image", "inspect", format, &self.image], QUICK).await?;
            let image: Vec<String> = serde_json::from_str(&image).unwrap_or_default();
            self.verify(&made[0], &image)?;
            docker(&["start", &self.name], QUICK).await.map(|_| ())
        };
        let started = started.await;
        if started.is_err() {
            let _ = remove(&self.name).await;
        }
        started
    }
}

/// Runs Docker's CLI. Its arguments never hold a secret: they show in the process list.
async fn docker<S: AsRef<std::ffi::OsStr>>(args: &[S], limit: Duration) -> Result<String, String> {
    let output = crate::command::tool("docker")
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(limit, output)
        .await
        .map_err(|_| "Docker did not answer".to_string())?
        .map_err(|_| "Docker is not installed on this host".to_string())?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let line = text
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no reason given");
        return Err(format!("Docker: {}", line.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Whether Docker works here. After a restart of the host it can take a while to.
pub async fn answers() -> Result<(), String> {
    let version = docker(&["version", "--format={{.Server.Version}}"], QUICK);
    version.await.map(|_| ())
}

/// Whether Docker works here and has the image with these CLIs.
pub async fn ready(image: &str, providers: &[&str]) -> Result<(), String> {
    answers().await?;
    let format = format!("--format={{{{index .Config.Labels \"{PROVIDERS_LABEL}\"}}}}");
    let has = docker(&["image", "inspect", &format, image], QUICK)
        .await
        .map_err(|_| {
            format!("The sandbox image {image} is not on this host. Build it with deploy/docker/sandbox/build.sh.")
        })?;
    let has: Vec<&str> = has.split_whitespace().collect();
    match providers.iter().find(|p| !has.contains(p)) {
        Some(missing) => Err(format!(
            "The sandbox image {image} was built without {missing}"
        )),
        None => Ok(()),
    }
}

/// The image to run: `wanted`, or without it the newest sandbox image here that has these CLIs.
/// After an update of the daemon its own image may not be built yet, and an older one still runs.
pub async fn choose(wanted: &str, providers: &[&str]) -> Result<String, String> {
    let Err(error) = ready(wanted, providers).await else {
        return Ok(wanted.to_string());
    };
    let Some((name, _)) = wanted.rsplit_once(':') else {
        return Err(error);
    };
    let args = ["image", "ls", "--format={{.Repository}}:{{.Tag}}", name];
    // Newest first.
    for other in docker(&args, QUICK).await.unwrap_or_default().lines() {
        let other = other.trim();
        if other != wanted && !other.ends_with(":<none>") && ready(other, providers).await.is_ok() {
            tracing::info!(%wanted, image = %other, "a sandbox runs on an older image");
            return Ok(other.to_string());
        }
    }
    Err(error)
}

/// Removes the container if there is one. An error means it may still be running.
pub async fn remove(name: &str) -> Result<(), String> {
    match docker(&["rm", "--force", "--volumes", name], QUICK).await {
        Err(e) if !e.contains("No such container") => Err(e),
        _ => Ok(()),
    }
}

/// None while it runs, else why it stopped.
pub async fn stopped(name: &str) -> Option<String> {
    let format = "--format={{.State.Running}} {{.State.ExitCode}} {{.State.OOMKilled}}";
    let state = docker(&["inspect", "--type=container", format, name], QUICK).await;
    match state.as_deref().map(|s| s.split(' ').collect::<Vec<_>>()) {
        Ok(s) if s[0] == "true" => None,
        Ok(s) if s.get(2) == Some(&"true") => Some("The sandbox ran out of memory".into()),
        Ok(s) => Some(format!(
            "The sandbox stopped (code {})",
            s.get(1).unwrap_or(&"?")
        )),
        // Docker being slow is not the sandbox stopping.
        Err(e) if e.contains("did not answer") => None,
        Err(_) => Some("The sandbox is gone".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> Spec {
        Spec {
            name: "frogg-sandbox-x".into(),
            id: "x".into(),
            image: "img".into(),
            user: (1000, 1000),
            project: "/g/clone".into(),
            project_inside: "/workspace/app".into(),
            state: "/g/state".into(),
            config: "/g/config".into(),
            out: "/g/out".into(),
            page: "/g/page".into(),
            tunnel: false,
        }
    }

    fn image() -> Vec<String> {
        vec!["PATH=/bin".into(), "HOME=/home/guest".into()]
    }

    fn made() -> Value {
        let env = [environment(false), image()].concat();
        let mount = |s: &str, d: &str, rw: bool| json!({ "Type": "bind", "Source": s, "Destination": d, "RW": rw });
        json!({
            "Config": { "User": "1000:1000", "Env": env },
            "HostConfig": { "NetworkMode": "none", "Privileged": false, "CapDrop": ["ALL"], "CapAdd": null,
                "SecurityOpt": ["no-new-privileges:true"], "ReadonlyRootfs": true, "Memory": MEMORY,
                "MemorySwap": MEMORY, "NanoCpus": 2_000_000_000u64, "PidsLimit": PIDS, "Devices": [],
                "DeviceRequests": null, "PortBindings": {}, "PidMode": "", "UsernsMode": "", "IpcMode": "private" },
            "Mounts": [
                mount("/g/clone", "/workspace/app", true), mount("/g/state", STATE, true),
                mount("/g/config", CONFIG, false), mount("/g/out", OUT, false), mount("/g/page", PAGE, true) ],
        })
    }

    #[test]
    fn a_container_that_is_not_what_was_asked_is_refused() {
        assert_eq!(spec().verify(&made(), &image()), Ok(()));
        for (place, value) in [
            ("/HostConfig/NetworkMode", json!("bridge")),
            ("/HostConfig/Privileged", json!(true)),
            ("/HostConfig/CapAdd", json!(["NET_ADMIN"])),
            ("/HostConfig/CapDrop", json!([])),
            ("/HostConfig/SecurityOpt", json!([])),
            (
                "/HostConfig/SecurityOpt",
                json!(["no-new-privileges:true", "seccomp=unconfined"]),
            ),
            ("/HostConfig/ReadonlyRootfs", json!(false)),
            ("/HostConfig/Memory", json!(0)),
            ("/HostConfig/PidsLimit", json!(null)),
            ("/HostConfig/PidMode", json!("host")),
            ("/Config/User", json!("")),
            ("/Mounts/0/Source", json!("/")),
            ("/Mounts/2/RW", json!(true)),
        ] {
            let mut changed = made();
            *changed.pointer_mut(place).unwrap() = value;
            assert!(spec().verify(&changed, &image()).is_err(), "{place}");
        }
        let mut extra = made();
        extra["Mounts"].as_array_mut().unwrap().push(
            json!({ "Type": "bind", "Source": "/var/run/docker.sock", "Destination": "/d", "RW": true }),
        );
        assert!(spec().verify(&extra, &image()).is_err());
        assert!(spec().verify(&json!({}), &image()).is_err());
    }

    #[test]
    fn a_folder_name_cannot_add_mount_options() {
        let mut spec = spec();
        spec.state = "/g/a,dst=/x".into();
        assert!(spec.create_args().is_err());
    }

    #[test]
    fn the_owners_docker_proxies_stay_out() {
        for extra in [
            "HTTP_PROXY=http://me:secret@proxy:8080",
            "http_proxy=http://me:secret@proxy:8080",
            "SOCKS_PROXY=x",
            "PATH=/evil",
        ] {
            let mut changed = made();
            let env = changed["Config"]["Env"].as_array_mut().unwrap();
            env.push(json!(extra));
            let error = spec().verify(&changed, &image()).unwrap_err();
            assert!(error.contains("environment") && !error.contains("secret"));
        }
    }
}
