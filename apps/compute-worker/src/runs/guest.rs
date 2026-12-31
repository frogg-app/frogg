//! Runs a CI job inside the sandbox. The sandbox is new, and gone afterwards.
use super::{proxy, Header, Job, Tool};
use crate::{
    builds::{
        guest::{fetch, long, pump, Limit},
        process::Running,
    },
    frame::{Frame, Kind},
    net::Table,
    outbox::Outbox,
    pack,
    session::{In, Msg, Out},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

/// Names a file; a job that writes a reason into it is ended at once, with all it started.
const STOP: &str = "FROGG_JOB_STOP";
/// The hub ends a job at its limit. This is for when it can't.
const GRACE: Duration = Duration::from_secs(20);

fn refuse(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// Fills in `${work}` and `${tool:<name>}`.
struct Places {
    work: PathBuf,
    tools: BTreeMap<String, PathBuf>,
}

impl Places {
    fn fill(&self, text: &str) -> io::Result<String> {
        let (mut out, mut rest) = (String::new(), text);
        while let Some(at) = rest.find("${") {
            let Some(end) = rest[at..].find('}') else {
                break;
            };
            let name = &rest[at + 2..at + end];
            out += &rest[..at];
            if name == "work" {
                out += &self.work.to_string_lossy();
            } else if let Some(tool) = name.strip_prefix("tool:") {
                let to = self.tools.get(tool);
                let to = to.ok_or_else(|| refuse(format!("the job didn't ask for {name}")))?;
                out += &to.to_string_lossy();
            } else {
                // Someone else's, such as a shell's.
                out += &rest[at..=at + end];
            }
            rest = &rest[at + end + 1..];
        }
        Ok(out + rest)
    }
}

/// What common tools read. Setting it only saves jobs the trouble: the proxy is their only way out.
fn proxy_env(port: u16) -> Vec<(&'static str, String)> {
    let url = format!("http://127.0.0.1:{port}");
    let none = "localhost,127.0.0.1,::1".to_string();
    let mut all: Vec<_> = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "http_proxy",
        "https_proxy",
        "npm_config_proxy",
        "npm_config_https_proxy",
        "CARGO_HTTP_PROXY",
    ]
    .map(|k| (k, url.clone()))
    .into();
    all.extend(["NO_PROXY", "no_proxy", "npm_config_noproxy"].map(|k| (k, none.clone())));
    // Node's own `fetch`.
    all.push(("NODE_USE_ENV_PROXY", "1".into()));
    // Every Java program reads this, also Gradle's wrapper and daemon. GRADLE_OPTS isn't needed, and
    // batch files would have to quote it.
    let java = ["http", "https"]
        .map(|p| format!("-D{p}.proxyHost=127.0.0.1 -D{p}.proxyPort={port}"))
        .join(" ");
    all.push(("JAVA_TOOL_OPTIONS", java));
    all
}

/// Windows' own programs, such as PowerShell, read this user's settings instead.
#[cfg(windows)]
fn system_proxy(port: u16) {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let server = format!("127.0.0.1:{port}");
    for (name, kind, value) in [
        ("ProxyServer", "REG_SZ", server.as_str()),
        ("ProxyOverride", "REG_SZ", "<local>;127.0.0.1"),
        ("ProxyEnable", "REG_DWORD", "1"),
    ] {
        let _ = Command::new("reg.exe")
            .args(["add", key, "/v", name, "/t", kind, "/d", value, "/f"])
            .output();
    }
}
#[cfg(not(windows))]
fn system_proxy(_: u16) {}

/// Folders of this job's own. A service account's usual ones are inside Windows' system folder, where
/// 32-bit programs see others.
fn own_folders(work: &Path) -> io::Result<Vec<(&'static str, PathBuf)>> {
    let home = work.join("u");
    let temp = work.join("tmp");
    let mut all = vec![("HOME", home.clone()), ("TMPDIR", temp.clone())];
    if cfg!(windows) {
        all.extend([
            ("USERPROFILE", home.clone()),
            ("APPDATA", home.join("AppData").join("Roaming")),
            ("LOCALAPPDATA", home.join("AppData").join("Local")),
            ("TEMP", temp.clone()),
            ("TMP", temp),
        ]);
    }
    for (_, dir) in &all {
        fs::create_dir_all(dir)?;
    }
    Ok(all)
}

pub struct Around<'a> {
    pub work: &'a Path,
    pub packs: &'a Path,
    pub limit: &'a Limit,
    pub log: &'a Outbox,
    pub net: &'a Arc<Table>,
    /// Compilers to run at once.
    pub parallel: usize,
}

pub fn run(header: &Header, around: &Around, out: &Out, mut input: In) -> io::Result<()> {
    let work = around.work;
    out.send(Msg::NeedJob, &[])?;
    let job: Job = {
        let mut b = input.bulk();
        let job = serde_json::from_reader(zstd::Decoder::new(&mut b)?)
            .map_err(|_| refuse("unreadable job"))?;
        b.finish()?;
        job
    };
    if job.command.is_empty() || job.tools.len() != header.packs.len() {
        return Err(refuse("unreadable job"));
    }
    let mut places = Places {
        work: work.join("w"),
        tools: BTreeMap::new(),
    };
    fs::create_dir_all(&places.work)?;
    for (i, (tool, (sha, _))) in job.tools.iter().zip(&header.packs).enumerate() {
        let name = pack::inside(&tool.name).ok_or_else(|| refuse("unusable tool name"))?;
        let to = work.join("t").join(name);
        out.text(Msg::Note, &format!("unpacking {}", tool.name))?;
        let done = fetch(around.packs, i as u8, *sha, &to, out, &mut input)?;
        out.text(Msg::Note, &done)?;
        places.tools.insert(tool.name.clone(), to);
    }
    for f in &job.files {
        let to = pack::inside(&f.path).ok_or_else(|| refuse("unusable file name"))?;
        let to = long(&places.work.join(to));
        let data = STANDARD
            .decode(&f.data)
            .map_err(|_| refuse("unreadable file"))?;
        fs::create_dir_all(to.parent().unwrap())?;
        fs::write(&to, data)?;
    }
    let port = proxy::start(around.net.clone())?;
    // Without a sandbox those settings are the owner's own.
    if std::env::var_os(crate::HOST).is_none() {
        system_proxy(port);
    }
    let stop = work.join("stop");
    let _ = fs::remove_file(&stop);

    let in_tool = |t: &Tool, dir: &str| -> io::Result<PathBuf> {
        let dir = pack::inside(dir).ok_or_else(|| refuse("unusable folder in a tool"))?;
        Ok(places.tools[&t.name].join(dir))
    };
    let mut path = Vec::new();
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in proxy_env(port) {
        env.insert(k.into(), v);
    }
    for (k, v) in own_folders(work)? {
        env.insert(k.into(), v.to_string_lossy().into_owned());
    }
    env.insert("CARGO_BUILD_JOBS".into(), around.parallel.to_string());
    for t in &job.tools {
        for dir in &t.path {
            path.push(in_tool(t, dir)?);
        }
        for (k, v) in &t.env {
            env.insert(k.clone(), places.fill(v)?);
        }
    }
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let path = std::env::join_paths(path).map_err(io::Error::other)?;
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    for (k, v) in job.env.iter().chain(&job.secret_env) {
        env.insert(k.clone(), places.fill(v)?);
    }
    env.insert(STOP.into(), stop.to_string_lossy().into_owned());
    let bad = |k: &String, v: &String| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0');
    if env.iter().any(|(k, v)| bad(k, v)) {
        return Err(refuse("unusable variable"));
    }
    let command = job.command.iter().map(|c| places.fill(c));
    let command = command.collect::<io::Result<Vec<_>>>()?;

    // Never the command or the variables: they may hold secrets.
    let say = |text: String| drop(around.log.send(Frame::new(Kind::Log, 0, text)));
    let began = Instant::now();
    let set = |c: &mut Command| {
        c.envs(&env);
    };
    let mut running = Running::start(&command, &places.work, set, &**around.limit)?;
    out.send(Msg::Started, &[])?;
    say("CI job: its command started".into());
    let pumps = [
        pump(running.child.stdout.take(), Msg::Out, out),
        pump(running.child.stderr.take(), Msg::Err, out),
    ];
    let limit = Duration::from_secs(u64::from(header.minutes) * 60) + GRACE;
    let mut stopped = None;
    let status = loop {
        if out.is_closed() {
            running.end();
            return Ok(());
        }
        if stop.exists() {
            // It may still be writing.
            std::thread::sleep(Duration::from_millis(50));
            running.end();
            let why = fs::read(&stop).unwrap_or_default();
            stopped = Some(super::plain(&String::from_utf8_lossy(&why)));
            break None;
        }
        if began.elapsed() > limit {
            running.end();
            stopped = Some("it reached its time limit".into());
            break None;
        }
        if let Some(s) = running.child.try_wait()? {
            break Some(s);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    running.end();
    around.net.close_all();
    pumps.into_iter().for_each(|p| drop(p.join()));
    match (stopped, status) {
        (Some(why), _) => {
            say(format!("CI job: ended itself: {why}"));
            out.text(Msg::Stopped, &why)?;
        }
        (None, status) => {
            let code = status.and_then(|s| s.code()).unwrap_or(1);
            say(format!("CI job: its command ended with code {code}"));
            out.send(Msg::Exit, &code.to_le_bytes())?;
        }
    }
    // Stay until the client has it all: it closes the session.
    while input.recv().is_ok() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_folders_and_leaves_the_rest() {
        let p = Places {
            work: "/w".into(),
            tools: [("git".to_string(), PathBuf::from("/t/git"))].into(),
        };
        let fill = |s: &str| p.fill(s).unwrap();
        assert_eq!(fill("${tool:git}/bin:${work}${"), "/t/git/bin:/w${");
        assert_eq!(fill("a ${HOME} b"), "a ${HOME} b");
        assert!(p.fill("${tool:java}/x").is_err());
    }
}
