//! `frogg-workers-hub run`: runs a command on a worker as if it ran here.
use super::{
    build::{Request, HELLO},
    crates,
    sources::{self, Sources},
    store::Store,
    toolchain::{self, Pack},
};
use compute_worker::{
    builds::{hex, Job},
    pack,
    session::{self, BulkIn, In, Msg, Out},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

/// The command didn't run to its end on a worker (none is free, or it stopped). Run it here.
pub const NOT_RUN: i32 = 75;
const USAGE: i32 = 64;
/// The command ran, but its outputs could not all be brought back.
const NO_OUTPUT: i32 = 74;
const CANCELLED: i32 = 130;
const MAX_FILES: u64 = 100_000;

const HELP: &str = "usage: frogg-workers-hub run [options] -- <command> [arguments]

Runs a command on a computer lent through Frogg Workers, in its sandbox, without a network.
It gets this git project's files, tracked and new, but not ignored files or secrets.

  --in <folder>        run in this folder (default: the current one)
  --out <path>         bring back this file or folder, relative to --in; repeatable
  --only <path>        send only this part of the project, relative to its top; repeatable
  --toolchain <name>   which toolchain pack to use (default: $FROGG_WORKERS_TOOLCHAIN,
                       then the only one), or `none`
  --env <NAME=value>   set a variable for the command; repeatable
  --max-out <MB>       refuse more output than this (default: 1024)
  --check              only say whether a computer is free

Exit code: the command's own; 75 when no computer ran it, so run it here instead; 74 when an
output is missing; 64 for a wrong option; 130 when cancelled.";

struct Options {
    dir: PathBuf,
    outputs: Vec<String>,
    only: Vec<String>,
    toolchain: Option<String>,
    env: BTreeMap<String, String>,
    max_out: u64,
    check: bool,
    command: Vec<String>,
}

fn tidy(path: &str) -> String {
    let p = path.trim_end_matches('/');
    p.strip_prefix("./").unwrap_or(p).to_string()
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        dir: ".".into(),
        outputs: Vec::new(),
        only: Vec::new(),
        toolchain: std::env::var("FROGG_WORKERS_TOOLCHAIN").ok(),
        env: BTreeMap::new(),
        max_out: 1024,
        check: false,
        command: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--in" => o.dir = value()?.into(),
            "--out" => {
                let p = tidy(value()?);
                let ok = pack::inside(&p)
                    .is_some_and(|p| p.components().all(|c| c.as_os_str() != ".git"));
                if !ok {
                    return Err(format!(
                        "--out {p}: use a path below --in, without .. or .git"
                    ));
                }
                o.outputs.push(p);
            }
            "--only" => {
                let p = tidy(value()?);
                pack::inside(&p)
                    .ok_or(format!("--only {p}: use a path below the project's top"))?;
                o.only.push(p);
            }
            "--toolchain" => o.toolchain = Some(value()?.clone()),
            "--env" => {
                let v = value()?;
                let (k, v) = v
                    .split_once('=')
                    .ok_or(format!("--env {v}: use NAME=value"))?;
                o.env.insert(k.into(), v.into());
            }
            "--max-out" => o.max_out = value()?.parse().map_err(|_| "--max-out needs a number")?,
            "--check" => o.check = true,
            "--" => {
                o.command = args.cloned().collect();
                break;
            }
            "-h" | "--help" => return Err(String::new()),
            _ => return Err(format!("unknown option {a}. Put -- before the command")),
        }
    }
    if o.command.is_empty() && !o.check {
        return Err("no command. Put it after --".into());
    }
    Ok(o)
}

/// The file being written, to delete on Ctrl+C.
static PART: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn main(args: &[String]) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) if e.is_empty() => {
            println!("{HELP}");
            return 0;
        }
        Err(e) => {
            eprintln!("[frogg-workers] {e}\n\n{HELP}");
            return USAGE;
        }
    };
    match run(&o) {
        Ok(code) => code,
        Err(e) => {
            say(&format!("not run on a worker: {e}"));
            NOT_RUN
        }
    }
}

fn say(text: &str) {
    let plain: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    eprintln!("[frogg-workers] {plain}");
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn connect(r: &Request) -> Result<(TcpStream, Out, In), String> {
    let port = std::env::var("FROGG_WORKERS_CLIENT_PORT").unwrap_or_else(|_| "6971".into());
    let mut s = TcpStream::connect(format!("127.0.0.1:{port}"))
        .map_err(|_| "Frogg Workers isn't running on this host")?;
    let _ = s.set_nodelay(true);
    let body = serde_json::to_vec(r).map_err(text)?;
    let mut b = HELLO.to_vec();
    b.extend_from_slice(&(body.len() as u32).to_le_bytes());
    b.extend_from_slice(&body);
    s.write_all(&b).map_err(text)?;
    let (mut from, to) = (s.try_clone().map_err(text)?, s.try_clone().map_err(text)?);
    let to = Mutex::new(to);
    let mut buf = vec![0; 64 * 1024];
    let (out, input) = session::start(
        move || from.read(&mut buf).map(|n| buf[..n].to_vec()),
        move |m| to.lock().unwrap().write_all(&m),
    );
    Ok((s, out, input))
}

fn free(os: &str, project: &str) -> Result<(), String> {
    let (_, _, mut input) = connect(&Request {
        os: os.into(),
        project: project.into(),
        probe: true,
        ..Default::default()
    })?;
    match input.recv() {
        Ok((Msg::Note, _)) => Ok(()),
        Ok((_, why)) => Err(String::from_utf8_lossy(&why).into_owned()),
        Err(_) => Err("this host's Frogg Workers doesn't know about builds yet".into()),
    }
}

fn run(o: &Options) -> Result<i32, String> {
    let dir = o
        .dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", o.dir.display()))?;
    let home = Store::open().map_err(text)?.dir;
    let tools = match o.toolchain.as_deref() {
        Some("none") => None,
        name => Some(toolchain::find(&home, name)?),
    };
    let top = sources::git(&dir, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(String::from_utf8_lossy(&top).trim_end_matches('\n'));
    let project = hex(&Sha256::digest(top.to_string_lossy().as_bytes()));
    let os = tools.as_ref().map_or(String::new(), |t| t.os.clone());
    // Before the slow part.
    free(&os, &project)?;
    if o.check {
        say("a computer is free for builds");
        return Ok(0);
    }

    let mut packs: Vec<Pack> = Vec::new();
    let mut job = Job {
        dir: relative(&top, &dir)?,
        command: o.command.clone(),
        env: o.env.clone(),
        outputs: o.outputs.clone(),
        ..Default::default()
    };
    if let Some(t) = tools {
        job.toolchain = Some(0);
        packs.push(t.pack);
        if let Some(p) = crates::pack(&home, &dir, &t.targets)? {
            job.crates = Some(1);
            packs.push(p);
        }
    }
    if io::IsTerminal::is_terminal(&io::stderr()) {
        job.env
            .entry("CARGO_TERM_COLOR".into())
            .or_insert("always".into());
    }
    let found = sources::collect(&top, &o.only)?;
    if !found.secrets.is_empty() {
        say(&format!(
            "not sent, may hold secrets: {}",
            list(&found.secrets)
        ));
    }
    if !found.skipped.is_empty() {
        say(&format!(
            "not sent, links or unusual names: {}",
            list(&found.skipped)
        ));
    }
    job.files = found.files.clone();

    let (socket, out, input) = connect(&Request {
        os,
        project,
        packs: packs.iter().map(|p| (p.sha256.clone(), p.size)).collect(),
        probe: false,
    })?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let c = cancelled.clone();
    // Closing the connection is what stops the worker, so killing this program does too.
    ctrlc::set_handler(move || {
        c.store(true, Ordering::SeqCst);
        let _ = socket.shutdown(Shutdown::Both);
        if let Some(p) = PART.lock().unwrap().take() {
            let _ = fs::remove_file(p);
        }
        say("cancelled");
        std::process::exit(CANCELLED);
    })
    .map_err(text)?;
    let done = serve(o, &home, &dir, &packs, &job, &found, &out, input);
    if cancelled.load(Ordering::SeqCst) {
        return Ok(CANCELLED);
    }
    done
}

fn relative(top: &Path, dir: &Path) -> Result<String, String> {
    let r = dir.strip_prefix(top).map_err(text)?;
    r.to_str()
        .map(Into::into)
        .ok_or("the folder's name isn't text".into())
}

fn list(all: &[String]) -> String {
    let more = all.len().saturating_sub(5);
    let first = all[..all.len() - more].join(", ");
    if more > 0 {
        format!("{first} and {more} more")
    } else {
        first
    }
}

/// Answers whatever the worker asks, until the command has ended.
#[allow(clippy::too_many_arguments)]
fn serve(
    o: &Options,
    home: &Path,
    dir: &Path,
    packs: &[Pack],
    job: &Job,
    found: &Sources,
    out: &Out,
    mut input: In,
) -> Result<i32, String> {
    loop {
        let (kind, data) = input
            .recv()
            .map_err(|_| "the connection to the worker was lost")?;
        let answered = match kind {
            Msg::NeedJob => send_job(out, job),
            Msg::NeedPack => {
                let p = data.first().and_then(|i| packs.get(*i as usize));
                let p = p.ok_or("the worker asked for an unknown pack")?;
                let t = Instant::now();
                say(&format!("sending a pack, {} MB", p.size >> 20));
                let sent = send_pack(out, &toolchain::pack_path(home, &p.sha256));
                let s = t.elapsed().as_secs_f64();
                say(&format!(
                    "sent in {s:.1} s, {:.0} MB/s",
                    p.size as f64 / 1e6 / s
                ));
                sent
            }
            Msg::NeedFiles => send_files(out, found, &data),
            Msg::Out => io::stdout()
                .write_all(&data)
                .and_then(|()| io::stdout().flush()),
            Msg::Err => io::stderr().write_all(&data),
            Msg::Note => {
                say(&String::from_utf8_lossy(&data));
                Ok(())
            }
            Msg::Exit => {
                let code = data[..].try_into().map_or(1, i32::from_le_bytes);
                return Ok(finish(o, dir, code, &mut input));
            }
            Msg::Refused => return Err(String::from_utf8_lossy(&data).into_owned()),
            // `Started` and `Stopped` belong to CI jobs.
            Msg::Ack | Msg::Chunk | Msg::End | Msg::Started | Msg::Stopped => {
                Err(io::Error::other("unexpected message"))
            }
        };
        if let Err(e) = answered {
            // It may have said why it hung up.
            while let Ok((kind, why)) = input.recv() {
                if kind == Msg::Refused {
                    return Err(String::from_utf8_lossy(&why).into_owned());
                }
            }
            return Err(e.to_string());
        }
    }
}

fn send_job(out: &Out, job: &Job) -> io::Result<()> {
    let mut z = zstd::Encoder::new(out.bulk(), 3)?;
    serde_json::to_writer(&mut z, job)?;
    z.finish()?.finish()
}

fn send_pack(out: &Out, path: &Path) -> io::Result<()> {
    let mut b = out.bulk();
    io::copy(&mut fs::File::open(path)?, &mut b)?;
    b.finish()
}

fn send_files(out: &Out, found: &Sources, need: &[u8]) -> io::Result<()> {
    let wanted = |i: usize| need.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0);
    let files: Vec<_> = (0..found.files.len()).filter(|i| wanted(*i)).collect();
    let bytes: u64 = files.iter().map(|i| found.files[*i].size).sum();
    let t = Instant::now();
    let mut w = pack::Writer::new(zstd::Encoder::new(out.bulk(), 3)?);
    for i in &files {
        let f = &found.files[*i];
        w.file(
            &f.path,
            f.exec,
            f.size,
            fs::File::open(found.top.join(&f.path))?,
        )?;
    }
    w.finish()?.finish()?.finish()?;
    say(&format!(
        "sent {} of {} source files, {:.1} MB, in {:.1} s",
        files.len(),
        found.files.len(),
        bytes as f64 / 1e6,
        t.elapsed().as_secs_f32()
    ));
    Ok(())
}

fn finish(o: &Options, dir: &Path, code: i32, input: &mut In) -> i32 {
    let mut b: BulkIn = input.bulk();
    let took = zstd::Decoder::new(&mut b)
        .and_then(|z| receive(z, dir, &o.outputs, o.max_out.saturating_mul(1 << 20)));
    match took {
        Err(e) => {
            say(&format!(
                "the command ended with code {code}, but its output was refused: {e}"
            ));
            if code == 0 {
                NO_OUTPUT
            } else {
                code
            }
        }
        Ok(got) => {
            let missing: Vec<_> = got
                .iter()
                .filter(|g| g.1 == 0)
                .map(|g| g.0.clone())
                .collect();
            if code == 0 && !missing.is_empty() {
                say(&format!("the command made no {}", list(&missing)));
                return NO_OUTPUT;
            }
            code
        }
    }
}

/// Writes returned files, trusting nothing: only below what was asked for, never through a link,
/// never more than `max` bytes. Says how many files each output had.
fn receive(
    from: impl Read,
    dir: &Path,
    outputs: &[String],
    max: u64,
) -> io::Result<Vec<(String, usize)>> {
    let refuse = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
    let mut got: Vec<_> = outputs.iter().map(|o| (o.clone(), 0)).collect();
    let (mut left, mut files) = (max, 0u64);
    let mut all = pack::Reader::new(from);
    while let Some(e) = all.entry()? {
        // `entry` already refused `..`, absolute paths and the like.
        let rel = pack::inside(&e.path).ok_or_else(|| refuse("unusable path".into()))?;
        let owner = got.iter_mut().find(|(o, _)| rel.starts_with(o));
        let Some((root, n)) = owner else {
            return Err(refuse(format!("{:?} was not asked for", e.path)));
        };
        if rel
            .components()
            .any(|c| c == Component::Normal(".git".as_ref()))
        {
            return Err(refuse(format!("{:?} is inside .git", e.path)));
        }
        files += 1;
        if e.size > left || files > MAX_FILES {
            return Err(refuse(format!(
                "more than {} MB or {MAX_FILES} files",
                max >> 20
            )));
        }
        left -= e.size;
        *n += 1;
        let to = dir.join(&rel);
        no_links(dir, &rel, Path::new(root))?;
        let parent = to.parent().unwrap();
        fs::create_dir_all(parent)?;
        let name = to.file_name().unwrap().to_string_lossy();
        let part = parent.join(format!(".{name:.100}.{}.frogg-part", std::process::id()));
        *PART.lock().unwrap() = Some(part.clone());
        let mut write = || -> io::Result<()> {
            // Fails if it exists, link or not.
            let mut f = fs::File::options()
                .write(true)
                .create_new(true)
                .open(&part)?;
            if io::copy(&mut all.data(), &mut f)? != e.size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // Replaces a link itself, not what it points to.
            fs::rename(&part, &to)
        };
        let done = write();
        *PART.lock().unwrap() = None;
        if done.is_err() {
            let _ = fs::remove_file(&part);
            done?;
        }
    }
    Ok(got)
}

/// Folders inside an output must be real ones. Above it, a linked `target` is the user's choice.
fn no_links(dir: &Path, rel: &Path, root: &Path) -> io::Result<()> {
    let mut p = dir.join(root);
    let below = rel.strip_prefix(root).unwrap_or(Path::new(""));
    let parents: Vec<_> = below.components().collect();
    for c in parents.iter().take(parents.len().saturating_sub(1)) {
        p.push(c);
        if p.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            let why = format!("{} is not a plain folder", p.display());
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = pack::Writer::new(Vec::new());
        for (path, data) in files {
            w.file(path, true, data.len() as u64, *data).unwrap();
        }
        w.finish().unwrap()
    }

    /// Skips the writer's own check, as a hostile sandbox would.
    fn raw(path: &str, size: u64) -> Vec<u8> {
        let mut b = (path.len() as u16).to_le_bytes().to_vec();
        b.extend_from_slice(path.as_bytes());
        b.push(0);
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(b"data\0\0");
        b
    }

    #[test]
    fn writes_only_what_was_asked_for() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("project");
        fs::create_dir(&dir).unwrap();
        let outs = ["target/app".to_string(), "dist".to_string()];
        let take = |b: &[u8], max| receive(b, &dir, &outs, max);
        let good = archive(&[("target/app", b"x"), ("dist/a/b", b"yy")]);
        let got = take(&good, 3).unwrap();
        assert_eq!(got, [("target/app".into(), 1), ("dist".into(), 1)]);
        assert_eq!(fs::read(dir.join("dist/a/b")).unwrap(), b"yy");
        assert_eq!(take(&archive(&[]), 3).unwrap()[0].1, 0);
        for bad in [
            "target/other",
            "target/app2",
            "src/main.rs",
            "dist2",
            "dist/.git/hooks/x",
        ] {
            assert!(take(&archive(&[(bad, b"x")]), 100).is_err(), "{bad}");
        }
        for bad in [
            "dist/../../evil",
            "/tmp/evil",
            "../evil",
            "dist\\..\\evil",
            "C:/evil",
        ] {
            assert!(take(&raw(bad, 4), 100).is_err(), "{bad}");
        }
        assert!(!d.path().join("evil").exists());
    }

    #[test]
    fn stops_at_the_size_limit_and_leaves_no_partial_file() {
        let d = tempfile::tempdir().unwrap();
        let outs = ["out".to_string()];
        let big = archive(&[("out/a", &[1; 60]), ("out/b", &[2; 60])]);
        assert!(receive(&big[..], d.path(), &outs, 100).is_err());
        // Announces a huge file, or sends less than it says.
        assert!(receive(&raw("out/c", u64::MAX)[..], d.path(), &outs, 100).is_err());
        assert!(receive(&raw("out/c", 50)[..], d.path(), &outs, 100).is_err());
        let left: Vec<_> = fs::read_dir(d.path().join("out"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(left.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_link() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = tempfile::tempdir().unwrap();
        let (dir, away) = (d.path().join("p"), d.path().join("away"));
        fs::create_dir_all(dir.join("out")).unwrap();
        fs::create_dir(&away).unwrap();
        fs::write(away.join("keep"), "mine").unwrap();
        symlink(&away, dir.join("out/dir")).unwrap();
        symlink(away.join("keep"), dir.join("out/file")).unwrap();
        let outs = ["out".to_string()];
        assert!(receive(&archive(&[("out/dir/new", b"x")])[..], &dir, &outs, 100).is_err());
        receive(&archive(&[("out/file", b"x")])[..], &dir, &outs, 100).unwrap();
        assert_eq!(fs::read(away.join("keep")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(&away).unwrap().count(), 1);
        let m = fs::symlink_metadata(dir.join("out/file")).unwrap();
        assert!(m.is_file() && m.permissions().mode() & 0o111 == 0);
    }

    #[test]
    fn refuses_outputs_outside_the_folder() {
        let ask = |out: &str| {
            let args = ["--out", out, "--", "true"].map(String::from);
            parse(&args).map(|o| o.outputs)
        };
        assert_eq!(ask("./target/x/").unwrap(), ["target/x"]);
        for bad in ["..", "../x", "/etc", ".", "", "a/../../b", ".git/hooks"] {
            assert!(ask(bad).is_err(), "{bad}");
        }
        assert!(parse(&["cargo".into(), "build".into()]).is_err());
    }
}
