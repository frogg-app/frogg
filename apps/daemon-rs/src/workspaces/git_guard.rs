//! Keeps a repository's own config from running commands during the git calls the daemon
//! makes by itself. A `.git` folder that came from someone else (an unpacked archive, a shared
//! drive) can name a program for almost anything git does, so just opening it would run one.
//!
//! Every git call turns `core.fsmonitor` off. A call nobody asked for (`Opts::by_user` false)
//! also runs no hooks, and each command named by the repository's config, or by one of its
//! submodules, is replaced with the value from the user's own (global or system) config, or
//! with git's default. Values that can only start a well-known helper stay. Calls that carry
//! out what the user asked for (commit, push, pull, checkout) keep the whole config.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Submodules looked into; past this, git is told not to look inside them either.
const MAX_SUBMODULES: usize = 200;

/// What a hardened call adds to git's command line and environment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Guard {
    /// `(key, value)` overrides, in the order git must read them.
    overrides: Vec<(String, String)>,
    /// The repository names diff programs; those cannot be blanked, only switched off.
    plain_diff: bool,
    /// `core.gitProxy`: the first value wins, so only the environment can undo it.
    no_git_proxy: bool,
    /// The repository says what a remote runs; there too the first value wins, so no remote
    /// is contacted.
    no_remotes: bool,
    skip_submodules: bool,
}

/// A config key as git prints it: section and variable in lower case, subsection as written.
fn parts(key: &str) -> (&str, Option<&str>, &str) {
    let section_end = key.find('.').unwrap_or(key.len());
    let var_start = key.rfind('.').map_or(key.len(), |i| i + 1);
    let sub = (var_start > section_end + 1).then(|| &key[section_end + 1..var_start - 1]);
    (&key[..section_end], sub, &key[var_start..])
}

/// Git's own behaviour for a key that names a command, or None when the key does not.
fn default_for(key: &str) -> Option<&'static str> {
    Some(match parts(key) {
        ("core", None, "sshcommand") => "ssh",
        ("core", None, "askpass" | "gitproxy") => "",
        // Has to be a program: "no alternates".
        ("core", None, "alternaterefscommand") => "true",
        ("filter", Some(_), "clean" | "smudge" | "process") => "",
        ("filter", Some(_), "required") => "false",
        ("diff", None, "external") => "",
        ("diff", Some(_), "command" | "textconv") => "",
        ("merge", Some(_), "driver") => "git merge-file -q %A %O %B",
        ("gpg", _, "program" | "defaultkeycommand") => "false",
        ("credential", _, "helper") => "",
        ("remote", Some(_), "uploadpack" | "vcs") => "",
        ("protocol", None | Some("ext"), "allow") => "never",
        ("gc", None, "recentobjectshook") => "",
        ("tar", Some(_), "command") => "false",
        ("lfs", Some(_), "clean" | "smudge" | "path" | "args") => "",
        ("lfs", _, "standalonetransferagent") => "",
        _ => return None,
    })
}

/// A repository value that can only start a well-known helper, in the forms their own setup
/// commands and guides write.
fn harmless(key: &str, value: &str) -> bool {
    let plain = |w: &str, extra: &str| {
        !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    let words: Vec<&str> = value.split_whitespace().collect();
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    match parts(key) {
        ("filter", _, "required") => true,
        ("filter", ..) | ("diff", _, "textconv") => {
            let program = program.trim_matches('"');
            let name = ["/usr/bin/", "/usr/local/bin/", "/opt/homebrew/bin/"]
                .iter()
                .find_map(|dir| program.strip_prefix(dir))
                .unwrap_or(program);
            matches!(name, "git-lfs" | "git-crypt") && args.iter().all(|a| plain(a, "%-_="))
        }
        // `store --file=...` would hand credentials to a file the repository chose.
        ("credential", ..) => {
            plain(program, "-")
                && args.iter().all(|a| {
                    a.strip_prefix("--timeout=")
                        .or_else(|| a.strip_prefix("--timeout"))
                        .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
                        || plain(a, "") && a.chars().all(|c| c.is_ascii_digit())
                })
        }
        // A deploy key. Any other option may name a command (`ProxyCommand`, `-F`).
        ("core", None, "sshcommand") => {
            let mut args = args.iter();
            *program == "ssh"
                && loop {
                    match args.next() {
                        None => break true,
                        Some(&"-i") if args.next().is_some_and(|p| plain(p, "/._-~@+")) => {}
                        Some(&"-p") if args.next().is_some_and(|p| plain(p, "")) => {}
                        Some(&"-o")
                            if args.next().is_some_and(|o| {
                                matches!(
                                    *o,
                                    "IdentitiesOnly=yes"
                                        | "BatchMode=yes"
                                        | "StrictHostKeyChecking=accept-new"
                                )
                            }) => {}
                        _ => break false,
                    }
                }
        }
        ("remote", _, "uploadpack") => value == "git-upload-pack",
        ("gpg", ..) => matches!(value, "gpg" | "gpg2" | "ssh-keygen" | "gpgsm"),
        _ => false,
    }
}

#[derive(Default)]
struct Config {
    /// From the repository (its config, its worktree config and what they include).
    repo: Vec<(String, String)>,
    /// From the user, the system or the daemon's environment.
    user: Vec<(String, String)>,
    files: Vec<PathBuf>,
}

fn git(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = crate::command::quick_std("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
    ])
    .args(args)
    .current_dir(cwd)
    .env("GIT_OPTIONAL_LOCKS", "0")
    .stdin(std::process::Stdio::null());
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// Reading the config runs nothing.
fn read_config(cwd: &Path) -> Config {
    let mut config = Config::default();
    let entry = |record: &str| {
        let (key, value) = record.split_once('\n').unwrap_or((record, "true"));
        (key.to_string(), value.to_string())
    };
    let listed = git(
        cwd,
        &["config", "--list", "-z", "--show-scope", "--show-origin"],
    );
    if let Some(out) = listed {
        let out = String::from_utf8_lossy(&out).into_owned();
        let mut fields = out.split('\0');
        while let (Some(scope), Some(origin), Some(record)) =
            (fields.next(), fields.next(), fields.next())
        {
            if let Some(file) = origin.strip_prefix("file:") {
                let file = cwd.join(file);
                if !config.files.contains(&file) {
                    config.files.push(file);
                }
            }
            match scope {
                "local" | "worktree" | "submodule" => config.repo.push(entry(record)),
                _ => config.user.push(entry(record)),
            }
        }
        return config;
    }
    // Git before 2.26 cannot say where a value came from.
    let list = |scope: &str| -> Vec<(String, String)> {
        let out = git(cwd, &["config", scope, "--includes", "--list", "-z"]).unwrap_or_default();
        String::from_utf8_lossy(&out)
            .split('\0')
            .filter(|r| !r.is_empty())
            .map(entry)
            .collect()
    };
    config.repo = list("--local");
    config.user = list("--system");
    config.user.extend(list("--global"));
    config
}

/// A file's identity, to notice when it changed.
type Stamp = Option<(std::time::SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct Repo {
    /// Where paths in the index start.
    top: PathBuf,
    git_dir: PathBuf,
    common: PathBuf,
}

/// The repository `cwd` is in, found the way git does.
fn find_repo(cwd: &Path) -> Option<Repo> {
    for dir in cwd.ancestors() {
        let dot = dir.join(".git");
        let git_dir = if dot.is_dir() {
            dot
        } else if let Ok(text) = std::fs::read_to_string(&dot) {
            dir.join(text.trim().strip_prefix("gitdir:")?.trim())
        } else if dir.join("HEAD").is_file() && dir.join("objects").is_dir() {
            dir.to_path_buf()
        } else {
            continue;
        };
        let common = std::fs::read_to_string(git_dir.join("commondir"))
            .map_or_else(|_| git_dir.clone(), |c| git_dir.join(c.trim()));
        return Some(Repo {
            top: dir.to_path_buf(),
            git_dir,
            common,
        });
    }
    None
}

/// The git dir all worktrees of `cwd`'s repository share, resolved.
pub fn common_dir(cwd: &Path) -> Option<PathBuf> {
    let common = find_repo(cwd)?.common;
    Some(crate::realpath::canonicalize(&common).unwrap_or(common))
}

/// Checked-out submodules. Their entries carry mode 160000, so an index without those bytes
/// has none and git need not be asked.
fn submodules(repo: &Repo) -> Vec<PathBuf> {
    let Ok(index) = std::fs::read(repo.git_dir.join("index")) else {
        return Vec::new();
    };
    let split = index.windows(4).any(|w| w == b"link");
    if !split && !index.windows(4).any(|w| w == [0, 0, 0xE0, 0]) {
        return Vec::new();
    }
    let out = git(&repo.top, &["ls-files", "-s", "-z"]).unwrap_or_default();
    out.split(|b| *b == 0)
        .filter(|e| e.starts_with(b"160000 "))
        .filter_map(|e| e.splitn(2, |b| *b == b'\t').nth(1))
        .map(|p| repo.top.join(String::from_utf8_lossy(p).as_ref()))
        .filter(|p| p.join(".git").exists())
        .collect()
}

fn build(repo_keys: &[(String, String)], user: &[(String, String)]) -> Guard {
    let mut guard = Guard::default();
    let mut named: BTreeMap<&str, &'static str> = BTreeMap::new();
    for (key, value) in repo_keys {
        if let Some(default) = default_for(key).filter(|_| !harmless(key, value)) {
            named.insert(key, default);
        }
    }
    let mut helpers = false;
    for (key, default) in named {
        let own = user.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v);
        match parts(key) {
            // A list across all scopes: emptied, then the user's own again.
            ("credential", ..) => {
                helpers = true;
                continue;
            }
            ("diff", ..) => {
                guard.plain_diff = true;
                // Blanking a diff program makes git fail; blanking a converter does not.
                if !key.ends_with(".textconv") {
                    continue;
                }
            }
            ("core", None, "gitproxy") => {
                guard.no_git_proxy = true;
                continue;
            }
            ("remote", ..) => {
                guard.no_remotes = true;
                continue;
            }
            ("filter", Some(name), "clean" | "smudge" | "process") if own.is_none() => {
                // A required filter that is blank would fail the whole command.
                let required = (format!("filter.{name}.required"), "false".to_string());
                if !guard.overrides.contains(&required) {
                    guard.overrides.push(required);
                }
            }
            _ => {}
        }
        let value = own.cloned().unwrap_or_else(|| default.to_string());
        guard.overrides.push((key.to_string(), value));
    }
    if helpers {
        guard
            .overrides
            .push(("credential.helper".into(), String::new()));
        let own = user
            .iter()
            .filter(|(k, _)| matches!(parts(k), ("credential", _, "helper")));
        guard.overrides.extend(own.cloned());
    }
    guard
}

type Cached = (PathBuf, Vec<(PathBuf, Stamp)>, Guard);
static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);

/// The guard for a call in `cwd`. Blocking: git is asked again only when a config or the
/// index changed.
pub fn guard(cwd: &Path) -> Guard {
    let Some(repo) = find_repo(cwd) else {
        // Not a repository, or one only git can find.
        let config = read_config(cwd);
        return build(&config.repo, &config.user);
    };
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((git_dir, stamps, guard)) = cache.as_ref().and_then(|c| c.get(cwd)) {
            if *git_dir == repo.git_dir && stamps.iter().all(|(path, was)| stamp(path) == *was) {
                return guard.clone();
            }
        }
    }
    let mut config = Config::default();
    let git_dir = repo.git_dir.clone();
    let mut stamps: Vec<(PathBuf, Stamp)> = Vec::new();
    let mut queue = vec![repo];
    let mut seen = HashSet::new();
    let mut skip_submodules = false;
    while let Some(repo) = queue.pop() {
        if !seen.insert(repo.top.clone()) {
            continue;
        }
        if seen.len() > MAX_SUBMODULES {
            skip_submodules = true;
            break;
        }
        let files = [
            repo.common.join("config"),
            repo.git_dir.join("config.worktree"),
            repo.git_dir.join("HEAD"),
            repo.git_dir.join("index"),
        ];
        // Stamped before they are read, so a change while reading is noticed next time.
        stamps.extend(files.into_iter().map(|f| {
            let was = stamp(&f);
            (f, was)
        }));
        let read = read_config(&repo.top);
        stamps.extend(read.files.into_iter().map(|f| {
            let was = stamp(&f);
            (f, was)
        }));
        config.repo.extend(read.repo);
        if seen.len() == 1 {
            config.user = read.user;
        }
        queue.extend(submodules(&repo).iter().filter_map(|p| find_repo(p)));
    }
    let mut guard = build(&config.repo, &config.user);
    guard.skip_submodules = skip_submodules;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if cache.len() >= 1000 {
        cache.clear();
    }
    cache.insert(cwd.to_path_buf(), (git_dir, stamps, guard.clone()));
    guard
}

/// Where the git command's own name is in `args`, past global options.
fn subcommand(args: &[&str]) -> Option<usize> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match *arg {
            "-c" | "-C" => i += 2,
            a if a.starts_with('-') => i += 1,
            _ => return Some(i),
        }
    }
    None
}

impl Guard {
    /// Adds the git arguments to `cmd`, with what this guard needs around them.
    fn apply(&self, cmd: &mut std::process::Command, args: &[&str]) {
        cmd.args(["-c", "core.hooksPath=/dev/null"])
            .args(["-c", "log.showSignature=false"]);
        let mut env: Vec<(&str, &str)> = Vec::new();
        for (key, value) in &self.overrides {
            // `-c` splits at the first `=`, and a credential helper may hold a secret, which
            // the process list would show.
            if key.contains('=') || key.starts_with("credential.") {
                env.push((key, value));
            } else {
                cmd.arg("-c").arg(format!("{key}={value}"));
            }
        }
        if !env.is_empty() {
            let had = std::env::var("GIT_CONFIG_COUNT").ok();
            let had = had.and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
            for (i, (key, value)) in env.iter().enumerate() {
                cmd.env(format!("GIT_CONFIG_KEY_{}", had + i), key);
                cmd.env(format!("GIT_CONFIG_VALUE_{}", had + i), value);
            }
            cmd.env("GIT_CONFIG_COUNT", (had + env.len()).to_string());
        }
        if self.no_git_proxy {
            cmd.env("GIT_PROXY_COMMAND", "");
        }
        if self.no_remotes {
            cmd.env("GIT_ALLOW_PROTOCOL", "none");
        }
        let Some(at) = subcommand(args) else {
            cmd.args(args);
            return;
        };
        cmd.args(&args[..=at]);
        let diffs = matches!(
            args[at],
            "diff" | "show" | "log" | "diff-tree" | "diff-index" | "diff-files" | "format-patch"
        );
        if self.plain_diff && diffs {
            cmd.args(["--no-ext-diff", "--no-textconv"]);
        }
        if self.plain_diff && args[at] == "blame" {
            cmd.arg("--no-textconv");
        }
        if self.skip_submodules && matches!(args[at], "status" | "diff") {
            cmd.arg("--ignore-submodules=dirty");
        }
        cmd.args(&args[at + 1..]);
    }
}

/// `git <args>` in `cwd`. Blocking when not `by_user` (see [`guard`]).
pub fn command(cwd: &Path, args: &[&str], by_user: bool) -> std::process::Command {
    // What the user asked for may run hooks, and those a build.
    let mut cmd = if by_user {
        crate::command::hidden_std("git")
    } else {
        crate::command::quick_std("git")
    };
    // Paths as they are, not octal-escaped: `é.txt` rather than `"\\303\\251.txt"`.
    cmd.args(["-c", "core.quotepath=false", "-c", "core.fsmonitor=false"])
        .current_dir(cwd);
    if by_user {
        cmd.args(args);
    } else {
        guard(cwd).apply(&mut cmd, args);
    }
    cmd
}

/// A read-only call the daemon makes by itself.
pub fn read_command(cwd: &Path, args: &[&str]) -> std::process::Command {
    let mut cmd = command(cwd, args, false);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null());
    cmd
}

/// [`command`] for async callers.
pub async fn command_async(
    cwd: &Path,
    args: &[&str],
    by_user: bool,
) -> std::io::Result<tokio::process::Command> {
    let cwd = cwd.to_path_buf();
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let cmd = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        command(&cwd, &args, by_user)
    })
    .await
    .map_err(std::io::Error::other)?;
    Ok(cmd.into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::git::{self, Opts, PROBE, READ, WRITE};
    use super::super::testutil::*;
    use super::*;

    fn list(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(k, v): &(&str, &str)| (k.to_string(), v.to_string());
        entries.iter().map(own).collect()
    }

    fn get<'a>(g: &'a Guard, key: &str) -> Vec<&'a str> {
        let of = g.overrides.iter().filter(|(k, _)| k == key);
        of.map(|(_, v)| v.as_str()).collect()
    }

    #[test]
    fn the_users_own_values_replace_the_repositorys() {
        let user = list(&[
            ("credential.helper", "!mine"),
            ("credential.https://a.b.helper", "other"),
            ("filter.nb.clean", "strip"),
            ("core.sshcommand", "ssh -F mine"),
            ("diff.external", "difft"),
        ]);
        let g = build(&[], &user);
        assert_eq!(g, Guard::default());
        let repo = list(&[
            ("user.name", "x"),
            ("credential.helper", "!evil"),
            ("filter.nb.clean", "evil"),
            ("filter.nb.smudge", "evil"),
            ("core.sshcommand", "evil"),
        ]);
        let g = build(&repo, &user);
        assert_eq!(get(&g, "credential.helper"), ["", "!mine"]);
        assert_eq!(get(&g, "credential.https://a.b.helper"), ["other"]);
        assert_eq!(get(&g, "filter.nb.clean"), ["strip"]);
        assert_eq!(get(&g, "filter.nb.smudge"), [""]);
        assert_eq!(get(&g, "filter.nb.required"), ["false"]);
        assert_eq!(get(&g, "core.sshcommand"), ["ssh -F mine"]);
        assert!(!g.plain_diff && get(&g, "user.name").is_empty());
    }

    #[test]
    fn known_helpers_set_up_per_repository_stay() {
        for (key, value) in [
            ("filter.lfs.clean", "git-lfs clean -- %f"),
            ("filter.lfs.process", "git-lfs filter-process"),
            ("filter.lfs.required", "true"),
            ("filter.git-crypt.smudge", "\"git-crypt\" smudge"),
            (
                "filter.k.clean",
                "\"/usr/bin/git-crypt\" clean --key-name=k",
            ),
            ("diff.git-crypt.textconv", "\"git-crypt\" diff"),
            ("credential.helper", "store"),
            ("credential.helper", "cache --timeout=3600"),
            ("credential.helper", "cache --timeout 3600"),
            (
                "core.sshcommand",
                "ssh -i ~/.ssh/deploy_key -o IdentitiesOnly=yes",
            ),
        ] {
            assert!(harmless(key, value), "{key}={value}");
        }
        for (key, value) in [
            ("filter.lfs.clean", "git-lfs clean -- %f; evil"),
            ("filter.x.clean", "./git-lfs clean"),
            ("filter.x.clean", ""),
            ("credential.helper", "!evil"),
            ("credential.helper", "/tmp/evil"),
            ("credential.helper", "store --file=/tmp/x"),
            ("core.sshcommand", "ssh -o ProxyCommand=evil"),
            ("core.sshcommand", "ssh -i $(evil)"),
            ("core.sshcommand", "ssh -F x"),
            ("diff.git-lfs.command", "git-lfs"),
        ] {
            assert!(!harmless(key, value), "{key}={value}");
        }
    }

    /// Names a script that leaves a mark for every command key; `ran` lists the marks.
    fn booby_trap(repo: &Path, marks: &Path) {
        let evil = |name: &str| format!("sh -c 'echo {name} >> {}; cat' ", marks.display());
        for key in [
            "core.fsmonitor",
            "core.sshCommand",
            "core.askPass",
            "core.gitProxy",
            "core.alternateRefsCommand",
            "filter.x.clean",
            "filter.x.smudge",
            "filter.x.process",
            "filter.a=b.clean",
            "diff.external",
            "diff.x.command",
            "diff.x.textconv",
            "diff.a=b.textconv",
            "merge.x.driver",
            "gpg.program",
            "credential.helper",
            "remote.origin.uploadpack",
            "gc.recentObjectsHook",
        ] {
            sh(repo, &["config", key, &evil(key)]);
        }
        sh(repo, &["config", "filter.x.required", "true"]);
        sh(repo, &["config", "log.showSignature", "true"]);
        let hooks = PathBuf::from(sh_out(repo, &["rev-parse", "--absolute-git-dir"])).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for hook in ["post-index-change", "reference-transaction", "pre-commit"] {
            use std::os::unix::fs::PermissionsExt;
            let path = hooks.join(hook);
            let body = format!("#!/bin/sh\necho hook-{hook} >> {}\n", marks.display());
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn ran(marks: &Path) -> String {
        let text = std::fs::read_to_string(marks).unwrap_or_default();
        let _ = std::fs::remove_file(marks);
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        lines.dedup();
        lines.join(" ")
    }

    #[tokio::test]
    async fn a_repository_cannot_run_commands_by_being_looked_at() {
        let repo = temp_repo();
        let root = repo.parent().unwrap().to_path_buf();
        let marks = root.join("marks");
        // A submodule, an origin with something new, two diverged branches.
        let inner = temp_repo();
        let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
        sh(
            &repo,
            &[&add[..], &[&inner.to_string_lossy(), "sub"]].concat(),
        );
        configure(&repo.join("sub"));
        let text = "* filter=x diff=x merge=x\na=b.txt filter=a=b diff=a=b\n";
        std::fs::write(repo.join(".gitattributes"), text).unwrap();
        std::fs::write(repo.join("a=b.txt"), "one\n").unwrap();
        std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "base"]);
        sh(&repo, &["checkout", "-qb", "topic"]);
        std::fs::write(repo.join("a.txt"), "one t\ntwo\nthree\nfour\n").unwrap();
        sh(&repo, &["commit", "-qam", "t"]);
        sh(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\nfour m\n").unwrap();
        sh(&repo, &["commit", "-qam", "m"]);
        let origin = root.join("origin.git");
        let origin = origin.to_string_lossy().into_owned();
        sh(&repo, &["clone", "-q", "--bare", ".", &origin]);
        sh(&repo, &["remote", "add", "origin", &origin]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\n3\nfour m\n").unwrap();
        std::fs::write(repo.join("a=b.txt"), "changed\n").unwrap();
        let sub = repo.join("sub");
        std::fs::write(sub.join(".gitattributes"), "* filter=y\n").unwrap();
        std::fs::write(sub.join("a.txt"), "two").unwrap();
        let evil = format!("sh -c 'echo sub >> {}; cat'", marks.display());
        sh(&sub, &["config", "filter.y.clean", &evil]);
        booby_trap(&repo, &marks);
        ran(&marks);

        let cwd = repo.to_string_lossy().into_owned();
        // The trap works: git left alone runs commands.
        let _ = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&repo)
            .output();
        assert!(ran(&marks).contains("core.fsmonitor"));

        let status = git::run(&cwd, &["status", "--porcelain"], READ)
            .await
            .unwrap();
        assert!(status.stdout.contains(" M a.txt"), "{}", status.stdout);
        assert!(status.stdout.contains("sub"), "{}", status.stdout);
        let diff = git::run(&cwd, &["diff", "HEAD"], READ).await.unwrap();
        assert!(diff.stdout.contains("-three\n+3\n"), "{}", diff.stdout);
        assert!(diff.stdout.contains("+changed"), "{}", diff.stdout);
        for args in [
            &["log", "-p", "-3"][..],
            &["show", "HEAD"],
            &["show", "HEAD:a.txt"],
            &["diff", "--numstat", "topic...main"],
        ] {
            git::run(&cwd, args, READ).await.unwrap();
        }
        let merge = ["merge-tree", "--write-tree", "main", "topic"];
        let merged = git::run(&cwd, &merge, PROBE).await.unwrap();
        let blob = format!("{}:a.txt", merged.stdout.lines().next().unwrap());
        let merged = git::run(&cwd, &["show", &blob], READ).await.unwrap();
        assert_eq!(merged.stdout, "one t\ntwo\nthree\nfour m\n");
        let automatic = Opts {
            by_user: false,
            ..WRITE
        };
        let refused = git::run(&cwd, &["fetch", "origin"], automatic).await;
        assert!(refused.unwrap_err().to_string().contains("not allowed"));
        sh(&repo, &["config", "--unset", "remote.origin.uploadpack"]);
        git::run(&cwd, &["fetch", "origin"], automatic)
            .await
            .unwrap();
        assert!(git::ref_exists(&cwd, "refs/remotes/origin/topic").await);
        assert_eq!(ran(&marks), "");

        // A change to the config is noticed, and what the user asks for still runs hooks.
        sh(&repo, &["config", "filter.late.clean", "evil"]);
        assert_eq!(get(&guard(&repo), "filter.late.clean"), [""]);
        sh(&repo, &["config", "--remove-section", "filter.x"]);
        sh(&repo, &["config", "--remove-section", "filter.a=b"]);
        let _ = git::run(&cwd, &["commit", "-m", "x", "--allow-empty"], WRITE).await;
        let ran = ran(&marks);
        assert!(ran.contains("hook-pre-commit"), "{ran}");
        assert!(!ran.contains("core.fsmonitor"), "{ran}");
        let _ = std::fs::remove_dir_all(root);
    }
}
