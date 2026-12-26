use super::*;
use crate::workspaces::git;
use crate::workspaces::storage::{s, AgentInfo, Project, Workspace};
use crate::workspaces::testutil::{sh, temp_dir, temp_repo};
use std::time::{Duration, SystemTime};

struct Fixture {
    home: PathBuf,
    repo: PathBuf,
    wt: PathBuf,
    target: PathBuf,
    deps: Deps,
}

fn set_age(path: &Path, hours: u64) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            set_age(&entry.unwrap().path(), hours);
        }
    }
    let at = SystemTime::now() - Duration::from_secs(hours * 3600);
    std::fs::File::open(path).unwrap().set_modified(at).unwrap();
}

/// Everything about the worktree is `hours` old, its git state too.
fn age(f: &Fixture, hours: u64) {
    set_age(&f.wt, hours);
    let git_dir = storage::read_git_dir(&f.wt).unwrap();
    set_age(&git_dir.join("HEAD"), hours);
    set_age(&git_dir.join("index"), hours);
}

/// An open workspace's worktree with a build from ten days ago.
fn fixture() -> Fixture {
    let home = temp_dir().canonicalize().unwrap();
    let repo = temp_repo().canonicalize().unwrap();
    let wt = home.join("worktrees/abcd1234/feat");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    sh(&repo, &["worktree", "add", "-q", "-b", "feat", &s(&wt)]);
    std::fs::create_dir_all(wt.join("app")).unwrap();
    std::fs::write(wt.join("app/Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(wt.join(".gitignore"), "target\n").unwrap();
    sh(&wt, &["add", "."]);
    let commit = std::process::Command::new("git")
        .args(["commit", "-qm", "app"])
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .current_dir(&wt)
        .status();
    assert!(commit.unwrap().success());
    let target = wt.join("app/target");
    std::fs::create_dir_all(target.join("debug/deps")).unwrap();
    std::fs::write(
        target.join("CACHEDIR.TAG"),
        format!("{CACHE_TAG}\n# This file is a cache directory tag created by cargo.\n"),
    )
    .unwrap();
    std::fs::write(target.join("debug/.cargo-lock"), "").unwrap();
    std::fs::write(target.join("debug/deps/a.rlib"), "x").unwrap();
    let ctx = git::Ctx::for_home(home.clone());
    let deps = Deps {
        home: home.clone(),
        worktrees_base: ctx.worktrees_root.clone(),
        ctx: std::sync::Arc::new(ctx),
        projects: vec![Project {
            project_id: "p".into(),
            root: s(&repo),
            name: "p".into(),
            archived: false,
        }],
        workspaces: vec![Workspace {
            workspace_id: "w".into(),
            cwd: s(&wt),
            worktree_root: None,
            title: None,
            display_name: "w".into(),
            base_branch: None,
            main_repo_root: None,
            open: true,
            pinned: true,
        }],
        agents: Vec::new(),
        live_ids: Default::default(),
        docker: false,
        account_dirs: Vec::new(),
        // An idle agent is held but not working.
        busy: vec![wt.clone()],
        working: Vec::new(),
        terminals: Vec::new(),
        unknown: None,
        reload: None,
    };
    let f = Fixture {
        home,
        repo,
        wt,
        target,
        deps,
    };
    age(&f, 240);
    f
}

fn configure(f: &Fixture, text: &str) {
    std::fs::write(f.home.join("config.json"), text).unwrap();
}

fn agent(cwd: &Path, last: i64) -> AgentInfo {
    AgentInfo {
        id: "a".into(),
        provider: "claude".into(),
        cwd: s(cwd),
        title: None,
        archived: false,
        last_activity_at: Some(last),
        record_path: None,
    }
}

#[tokio::test]
async fn an_open_idle_worktree_loses_only_its_build_output() {
    let f = fixture();
    assert_eq!(sweep(&f.deps).await, [f.target.clone()]);
    assert!(!f.target.exists());
    assert!(f.wt.join("app/Cargo.toml").exists());
}

#[tokio::test]
async fn build_output_in_use_or_not_cargos_stays() {
    type Change = fn(&mut Fixture);
    let cases: [(&str, Change); 15] = [
        ("working agent", |f| f.deps.working.push(f.wt.join("app"))),
        ("terminal", |f| f.deps.terminals.push(f.wt.clone())),
        ("recent chat", |f| {
            f.deps.agents.push(agent(&f.wt, now_ms() - 3_600_000))
        }),
        ("recent build", |f| {
            set_age(&f.target.join("debug/deps/a.rlib"), 1)
        }),
        ("recent git activity", |f| {
            set_age(&storage::read_git_dir(&f.wt).unwrap().join("index"), 1)
        }),
        ("no cache tag", |f| {
            std::fs::remove_file(f.target.join("CACHEDIR.TAG")).unwrap();
            age(f, 240);
        }),
        ("no manifest", |f| {
            std::fs::remove_file(f.wt.join("app/Cargo.toml")).unwrap();
            age(f, 240);
        }),
        ("not ignored", |f| {
            std::fs::write(f.wt.join(".gitignore"), "").unwrap();
            age(f, 240);
        }),
        ("a link", |f| {
            let real = f.home.join("real-target");
            std::fs::rename(&f.target, &real).unwrap();
            std::os::unix::fs::symlink(&real, &f.target).unwrap();
            age(f, 240);
        }),
        ("locked worktree", |f| {
            sh(&f.repo, &["worktree", "lock", &s(&f.wt)])
        }),
        ("not Frogg's worktree", |f| {
            f.deps.worktrees_base = f.home.join("elsewhere")
        }),
        ("unknown agents", |f| f.deps.unknown = Some("x".into())),
        ("off", |f| {
            configure(f, r#"{"daemon":{"buildOutputRetentionDays":0}}"#)
        }),
        ("worktree sweep off", |f| {
            configure(f, r#"{"daemon":{"worktreeRetentionDays":0}}"#)
        }),
        ("unreadable settings", |f| configure(f, "{")),
    ];
    for (name, change) in cases {
        let mut f = fixture();
        change(&mut f);
        assert!(sweep(&f.deps).await.is_empty(), "{name}");
        assert!(f.target.join("debug/deps/a.rlib").exists(), "{name}");
    }
}

#[tokio::test]
async fn a_running_build_keeps_its_folder() {
    let f = fixture();
    let held = lock_builds(&f.target).unwrap();
    assert_eq!(held.len(), 1);
    assert!(sweep(&f.deps).await.is_empty());
    drop(held);
    assert_eq!(sweep(&f.deps).await.len(), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_program_started_from_it_keeps_its_folder() {
    let f = fixture();
    let exe = f.target.join("debug/app");
    std::fs::copy("/bin/sleep", &exe).unwrap();
    age(&f, 240);
    let mut child = tokio::process::Command::new(&exe)
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    assert!(sweep(&f.deps).await.is_empty());
    child.kill().await.unwrap();
    assert_eq!(sweep(&f.deps).await.len(), 1);
}

#[tokio::test]
async fn an_agent_that_starts_during_the_sweep_keeps_it() {
    let mut f = fixture();
    let mut later = f.deps.clone();
    later.working.push(f.wt.clone());
    f.deps.reload = Some(std::sync::Arc::new(move || later.clone()));
    assert!(sweep(&f.deps).await.is_empty());
    assert!(f.target.exists());
}

// Read directly: a sweep on a host that is low on space waits half a day whatever is set.
#[test]
fn the_wait_follows_the_setting() {
    let f = fixture();
    assert_eq!(idle_days(&f.home), Some(DEFAULT_IDLE_DAYS));
    for (value, want) in [("9", Some(9.0)), ("0", None), ("-1", None), ("\"2\"", None)] {
        configure(
            &f,
            &format!(r#"{{"daemon":{{"buildOutputRetentionDays":{value}}}}}"#),
        );
        assert_eq!(idle_days(&f.home), want, "{value}");
    }
}

#[test]
fn low_space() {
    let gib = 1u64 << 30;
    let disk = |free: u64| serde_json::json!({ "freeBytes": free * gib, "totalBytes": 500 * gib });
    assert!(is_low(&disk(49)));
    assert!(!is_low(&disk(51)));
    assert!(!is_low(&Value::Null));
}
