use super::super::testutil::*;
use super::*;

const DAY: i64 = 24 * HOUR_MS;

fn agent(id: &str, cwd: &Path, last_ms: i64) -> Activity {
    Activity {
        id: id.into(),
        cwd: storage::s(cwd),
        last_ms,
        ..Default::default()
    }
}

fn workspace(id: &str, root: &Path) -> storage::Workspace {
    storage::Workspace {
        workspace_id: id.into(),
        cwd: storage::s(root),
        worktree_root: Some(storage::s(root)),
        title: Some(id.into()),
        display_name: id.into(),
        base_branch: Some("main".into()),
        main_repo_root: None,
        open: true,
        pinned: false,
    }
}

fn deps(home: &Path, workspaces: Vec<storage::Workspace>) -> storage::Deps {
    let ctx = git::Ctx::for_home(home.to_path_buf());
    storage::Deps {
        home: home.to_path_buf(),
        worktrees_base: ctx.worktrees_root.clone(),
        ctx: Arc::new(ctx),
        projects: Vec::new(),
        workspaces,
        agents: Vec::new(),
        live_ids: Default::default(),
        docker: false,
        account_dirs: Vec::new(),
        busy: Vec::new(),
        working: Vec::new(),
        terminals: Vec::new(),
        unknown: None,
        reload: None,
    }
}

fn item(kind: &'static str, subject: &str, path: &Path, since: i64) -> Item {
    Item {
        kind,
        workspace_id: Some(subject.into()),
        agent_id: Some(subject.into()),
        title: subject.into(),
        path: storage::s(path),
        branch: None,
        since,
        base: None,
        ahead: 0,
        conflicts: None,
        files: Vec::new(),
        uncommitted: 0,
        terminals: 0,
    }
}

fn commit(dir: &Path, file: &str, body: &str) {
    std::fs::write(dir.join(file), body).unwrap();
    sh(dir, &["add", "."]);
    sh(dir, &["commit", "-qm", file]);
}

#[tokio::test]
async fn idle_worktrees_are_sorted_by_what_is_left_to_do() {
    let repo = temp_repo();
    let parent = repo.parent().unwrap().to_path_buf();
    let add = |name: &str| {
        let path = parent.join(name);
        sh(
            &repo,
            &["worktree", "add", "-qb", name, path.to_str().unwrap()],
        );
        path
    };
    let (done, loose, ahead, clash, squashed, busy) = (
        add("done"),
        add("loose"),
        add("ahead"),
        add("clash"),
        add("squashed"),
        add("busy"),
    );
    std::fs::write(loose.join("notes.md"), "x").unwrap();
    commit(&ahead, "new.txt", "new");
    commit(&clash, "a.txt", "theirs");
    commit(&squashed, "one.txt", "1");
    commit(&squashed, "two.txt", "2");
    sh(&repo, &["merge", "-q", "--squash", "squashed"]);
    sh(&repo, &["commit", "-qm", "squashed"]);
    commit(&repo, "a.txt", "ours");

    let mut workspaces: Vec<_> = [
        ("done", &done),
        ("loose", &loose),
        ("ahead", &ahead),
        ("clash", &clash),
        ("squashed", &squashed),
        ("busy", &busy),
        // The main checkout is not a worktree to clean up.
        ("main", &repo),
    ]
    .iter()
    .map(|(id, p)| workspace(id, p))
    .collect();
    let home = temp_dir();
    let now = storage::now_ms() + 2 * DAY;
    let agents = vec![
        Activity {
            working: true,
            ..agent("b", &busy, 0)
        },
        agent("d", &done, 5),
    ];
    let all = check(&deps(&home, workspaces.clone()), &agents, DAY, now).await;
    let by = |id: &str| all.iter().find(|i| i.workspace_id.as_deref() == Some(id));
    assert_eq!(by("done").unwrap().kind, "merged");
    assert_eq!(by("done").unwrap().agent_id.as_deref(), Some("d"));
    assert_eq!(by("squashed").unwrap().kind, "merged");
    let l = by("loose").unwrap();
    assert_eq!((l.kind, l.uncommitted), ("uncommitted", 1));
    assert_eq!(l.files, ["notes.md"]);
    let a = by("ahead").unwrap();
    assert_eq!((a.kind, a.ahead, a.conflicts), ("unmerged", 1, Some(false)));
    assert_eq!(a.base.as_deref(), Some("main"));
    assert_eq!(by("clash").unwrap().conflicts, Some(true));
    assert!(by("busy").is_none() && by("main").is_none());

    // Not idle for long enough, pinned, or archived: nothing to say.
    let soon = check(&deps(&home, workspaces.clone()), &agents, 3 * DAY, now).await;
    assert!(soon.is_empty());
    workspaces
        .iter_mut()
        .for_each(|w| w.pinned = w.workspace_id == "done");
    workspaces
        .iter_mut()
        .for_each(|w| w.open = w.workspace_id != "loose");
    let left = check(&deps(&home, workspaces), &agents, DAY, now).await;
    let ids: Vec<_> = left
        .iter()
        .filter_map(|i| i.workspace_id.as_deref())
        .collect();
    assert_eq!(ids, ["ahead", "clash", "squashed"]);
}

#[test]
fn stuck_sessions_wait_or_go_silent() {
    let now = 100 * HOUR_MS;
    let dir = Path::new("/w");
    let waiting = |h: i64| Activity {
        waiting_since: Some(now - h * HOUR_MS),
        working: true,
        ..agent("w", dir, 0)
    };
    let working = |h: i64| Activity {
        working: true,
        ..agent("s", dir, now - h * HOUR_MS)
    };
    let kinds = |a: Activity| stuck(&[a], now).first().map(|i| i.kind);
    assert_eq!(kinds(waiting(4)), Some("waiting"));
    // Waiting for you is not silence, however long ago it last spoke.
    assert_eq!(kinds(waiting(3)), None);
    assert_eq!(kinds(working(1)), Some("silent"));
    assert_eq!(kinds(working(0)), None);
    assert_eq!(kinds(agent("i", dir, 0)), None);
}

#[test]
fn the_list_drops_what_no_longer_holds() {
    let home = temp_dir();
    let now = 100 * DAY;
    let (a, b) = (Path::new("/t/a"), Path::new("/t/b"));
    let found = vec![
        item("merged", "a", a, now - 5 * DAY),
        item("unmerged", "b", b, now - 2 * DAY),
    ];
    let mut d = deps(&home, vec![workspace("a", a), workspace("b", b)]);
    d.terminals = vec![a.join("src")];
    let mut saved = Saved::default();
    let ids = |s: &Saved, d: &storage::Deps, agents: &[Activity]| -> Vec<String> {
        let items = visible(s, &found, d, agents, now);
        items.iter().map(Item::id).collect()
    };
    assert_eq!(ids(&saved, &d, &[]), ["unmerged:b", "merged:a"]);
    assert_eq!(visible(&saved, &found, &d, &[], now)[1].terminals, 1);

    // Used again since the check.
    let used = [agent("x", b, now - HOUR_MS)];
    assert_eq!(ids(&saved, &d, &used), ["merged:a"]);
    // Snoozed, until the time is up or something happened after it.
    let snooze = |until, since| Snooze { until, since };
    let key = "merged:a".to_string();
    saved
        .snoozed
        .insert(key.clone(), snooze(now + 1, now - 5 * DAY));
    assert_eq!(ids(&saved, &d, &[]), ["unmerged:b"]);
    saved
        .snoozed
        .insert(key.clone(), snooze(now - 1, now - 5 * DAY));
    assert_eq!(ids(&saved, &d, &[]).len(), 2);
    saved.snoozed.insert(key, snooze(now + 1, now - 6 * DAY));
    assert_eq!(ids(&saved, &d, &[]).len(), 2);

    d.workspaces[0].open = false;
    assert_eq!(ids(&saved, &d, &[]), ["unmerged:b"]);
    saved.settings.idle_hours = 72;
    assert!(ids(&saved, &d, &[]).is_empty());
    saved.settings.enabled = false;
    d.workspaces[0].open = true;
    assert!(ids(&saved, &d, &[]).is_empty());
}

#[test]
fn a_digest_is_daily_by_day_and_only_for_news() {
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let now = 100 * DAY;
    let last = |ago, ids: &[&str]| Digest {
        at: now - ago,
        ids: set(ids),
    };
    assert!(digest_due(&Digest::default(), &set(&["a"]), now, 12));
    assert!(!digest_due(&Digest::default(), &set(&[]), now, 12));
    assert!(!digest_due(&Digest::default(), &set(&["a"]), now, 3));
    assert!(!digest_due(&last(HOUR_MS, &[]), &set(&["a"]), now, 12));
    assert!(digest_due(&last(DAY, &["a"]), &set(&["a", "b"]), now, 12));
    assert!(!digest_due(&last(DAY, &["a", "b"]), &set(&["a"]), now, 12));
    assert!(digest_due(&last(7 * DAY, &["a"]), &set(&["a"]), now, 12));

    let p = Path::new("/t");
    let items = [item("merged", "a", p, 0), item("silent", "b", p, 0)];
    let (title, body) = digest_text(&items);
    assert_eq!(title, "2 sessions may need you");
    assert_eq!(body, "1 stuck · 1 to clean up");
}

#[test]
fn settings_and_snoozes_are_saved() {
    let home = temp_dir();
    let items = [item("merged", "a", Path::new("/t"), 7)];
    let ask = |kind: &str, extra: Value| {
        let mut m =
            json!({ "type": format!("workspace.forgotten.{kind}.request"), "requestId": "r" });
        m.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        m
    };
    let snooze = ask("snooze", json!({ "id": "merged:a", "hours": 24 }));
    let set = ask(
        "update_settings",
        json!({ "settings": { "idleHours": 72 } }),
    );
    for m in [&snooze, &set, &ask("get_list", json!({}))] {
        assert!(claims(m));
        apply(&home, m, &items, 1000).unwrap();
    }
    let saved = load(&home);
    assert_eq!(saved.settings.idle_hours, 72);
    assert!(saved.settings.enabled);
    let z = &saved.snoozed["merged:a"];
    assert_eq!((z.until, z.since), (1000 + DAY, 7));
    for bad in [
        ask("snooze", json!({ "id": "x", "hours": 0 })),
        ask("update_settings", json!({ "settings": { "idleHours": 0 } })),
        ask("update_settings", json!({ "settings": { "enabled": 1 } })),
    ] {
        assert!(!claims(&bad), "{bad}");
    }
}
