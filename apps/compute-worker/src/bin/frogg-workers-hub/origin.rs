//! Which program on this host a browser or build job came from, for the list of a worker's jobs. Read
//! from `/proc`, so scripts need no change; a job whose program can't be found just shows less.
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, PartialEq)]
pub struct Origin {
    /// The script or command, without its arguments: they may hold secrets.
    pub title: String,
    /// The project's folder, by name.
    pub source: String,
    /// An agent's program.
    pub agent: bool,
}

/// The one that connected from `port` to ours.
pub fn find(port: u16, ours: u16) -> Option<Origin> {
    let inode = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .find_map(|f| inode(&fs::read_to_string(f).ok()?, port, ours))?;
    let socket = PathBuf::from(format!("socket:[{inode}]"));
    let holds = |p: &PathBuf| {
        let fds = fs::read_dir(p.join("fd")).into_iter().flatten().flatten();
        fds.into_iter()
            .any(|f| fs::read_link(f.path()).is_ok_and(|l| l == socket))
    };
    let all = fs::read_dir("/proc").ok()?.flatten().map(|e| e.path());
    let process = all
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.bytes().all(|b| b.is_ascii_digit())
        })
        .find(holds)?;
    let words = |f: &str| -> Vec<String> {
        let b = fs::read(process.join(f)).unwrap_or_default();
        let all = b.split(|b| *b == 0).filter(|w| !w.is_empty());
        all.map(|w| String::from_utf8_lossy(w).into_owned())
            .collect()
    };
    let args = words("cmdline");
    let mut dir = fs::read_link(process.join("cwd")).ok()?;
    let own = args.iter().position(|a| a == "--").unwrap_or(args.len());
    if let Some(i) = args[..own].iter().position(|a| a == "--in") {
        dir.push(args.get(i + 1).map_or("", |d| d));
    }
    let agent = words("environ").iter().any(|v| {
        v.strip_prefix("FROGG_AGENT_ID=")
            .is_some_and(|v| !v.is_empty())
    });
    Some(Origin {
        title: title(&args),
        source: project(&dir),
        agent,
    })
}

/// Of the connection between two ports of this host, seen from the first.
fn inode(table: &str, from: u16, to: u16) -> Option<u64> {
    let port = |a: &str| u16::from_str_radix(a.rsplit(':').next()?, 16).ok();
    table.lines().skip(1).find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let same = port(w.get(1)?)? == from && port(w.get(2)?)? == to;
        w.get(9).filter(|_| same)?.parse().ok()
    })
}

fn title(args: &[String]) -> String {
    let name = |a: &str| a.rsplit('/').next().unwrap_or_default().to_owned();
    // `frogg-workers-hub run ... -- cargo build ...`
    if args.get(1).is_some_and(|a| a == "run") {
        if let Some(i) = args.iter().position(|a| a == "--") {
            let mut words = args[i + 1..].iter();
            let first = words.next().map(|a| name(a));
            // Such as `build`, never a flag or value.
            let plain = |a: &&String| a.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-');
            let second = words.next().filter(plain).cloned();
            return first
                .into_iter()
                .chain(second)
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    let takes_value = [
        "--import",
        "--require",
        "-r",
        "--loader",
        "--conditions",
        "-C",
    ];
    let script = args
        .iter()
        .enumerate()
        .skip(1)
        .find(|(i, a)| !a.starts_with('-') && !takes_value.contains(&args[i - 1].as_str()));
    let Some((_, script)) = script else {
        return args.first().map(|a| name(a)).unwrap_or_default();
    };
    if script.contains("/node_modules/playwright/") || script.contains("/@playwright/test/") {
        return "Playwright tests".into();
    }
    // `node -e <code>` has the code there.
    let file = name(script);
    let ok = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    match file.len() <= 60 && file.chars().all(ok) {
        true => file,
        false => args.first().map(|a| name(a)).unwrap_or_default(),
    }
}

/// The repository around a folder, or else the folder.
fn project(dir: &Path) -> String {
    let top = dir.ancestors().find(|d| d.join(".git").exists());
    let top = top.unwrap_or(dir).file_name().unwrap_or_default();
    top.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_job_without_its_arguments() {
        let t = |a: &str| title(&a.split('|').map(String::from).collect::<Vec<_>>());
        assert_eq!(t("node|--import|tsx|e2e/smoke.mts|--token=x"), "smoke.mts");
        assert_eq!(t("/usr/bin/node|/a/b/shot.mjs|secret"), "shot.mjs");
        assert_eq!(t("node|-e|fetch('x')"), "node");
        assert_eq!(
            t("node|/a/node_modules/playwright/lib/worker.js"),
            "Playwright tests"
        );
        assert_eq!(
            t("/x/frogg-workers-hub|run|--in|a|--|cargo|build|--config|x"),
            "cargo build"
        );
        assert_eq!(t("hub|run|--|./sign.sh|KEY=1"), "sign.sh");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_the_program_behind_a_connection() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = l.local_addr().unwrap().port();
        let s = std::net::TcpStream::connect(("127.0.0.1", ours)).unwrap();
        let found = find(s.local_addr().unwrap().port(), ours).unwrap();
        let here = std::env::current_dir().unwrap();
        assert_eq!(found.source, project(&here));
        assert!(find(1, ours).is_none());
    }
}
