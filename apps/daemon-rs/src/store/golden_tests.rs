//! Golden files under `tests/fixtures/store`. The timeline cases are checked
//! against the TS store by `scripts/verify-timeline-goldens.ts`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::timeline::{FetchOptions, Timeline};
use super::{migrations, Layout, Owner, Snapshot};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store")
}

#[test]
fn timeline_fetch_matches_ts_goldens() {
    let dir = fixtures().join("timeline");
    let mut count = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let fixture: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let timeline: Timeline = serde_json::from_value(fixture["seed"].clone()).unwrap();
        let options: FetchOptions = serde_json::from_value(fixture["options"].clone()).unwrap();
        let got = serde_json::to_value(timeline.fetch(&options)).unwrap();
        assert_eq!(got, fixture["expected"], "{}", path.display());
        count += 1;
    }
    assert!(count >= 9);
}

/// A throwaway copy so migrations never touch the checked-in fixture.
fn copy_home() -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let home = std::env::temp_dir().join(format!("frogg-store-golden-{}", uuid::Uuid::new_v4()));
    copy(&fixtures().join("home"), &home);
    // Kept out of the fixture tree so the repo's JSON formatter accepts it.
    std::fs::write(home.join("agents/home-dev-app/broken.json"), "not json").unwrap();
    home
}

#[test]
fn snapshot_reads_the_node_layout() {
    let home = copy_home();
    let snapshot = Snapshot::load(&Layout::new(&home));
    assert_eq!(
        snapshot.agents.records.keys().collect::<Vec<_>>(),
        ["a0", "a1"]
    );
    assert_eq!(snapshot.agents.skipped.len(), 2, "bad.json and broken.json");
    assert_eq!(
        snapshot.agents.get("a0").unwrap().fields["labels"]["role"],
        "reviewer"
    );
    assert_eq!(snapshot.agents.list_by_workspace("w-app").count(), 1);
    assert_eq!(snapshot.projects.len(), 1);

    let expected: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join("expected/workspaces.normalized.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&snapshot.workspaces).unwrap(),
        expected
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn migrations_only_plan_while_node_owns_state() {
    let home = copy_home();
    let layout = Layout::new(&home);
    let before = std::fs::read(home.join("agents/home-dev-app/a1.json")).unwrap();
    let report = migrations::run(&layout, Owner::Node, Path::new("/home/dev")).unwrap();
    assert_eq!(report.planned, vec![("backfill-workspace-id", 1)]);
    assert_eq!(report.applied, 0);
    assert_eq!(
        std::fs::read(home.join("agents/home-dev-app/a1.json")).unwrap(),
        before
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn backfill_writes_node_identical_bytes_and_is_idempotent() {
    let home = copy_home();
    let layout = Layout::new(&home);
    let user_home = Path::new("/home/dev");

    let first = migrations::run(&layout, Owner::Rust, user_home).unwrap();
    assert_eq!(first.applied, 1);
    // Node writes a record under the directory named for its cwd and removes
    // the old file, so a misplaced legacy record moves.
    assert!(!home.join("agents/home-dev-app/a1.json").exists());
    let written = std::fs::read_to_string(home.join("agents/home-dev-app-src/a1.json")).unwrap();
    // The checked-in golden ends with a newline for the formatter; Node writes none.
    let expected = std::fs::read_to_string(fixtures().join("expected/a1.migrated.json")).unwrap();
    let expected = expected.trim_end_matches('\n').to_string();
    assert_eq!(written, expected);

    let second = migrations::run(&layout, Owner::Rust, user_home).unwrap();
    assert_eq!(second.planned, vec![("backfill-workspace-id", 0)]);
    assert_eq!(second.applied, 0);
    assert_eq!(
        std::fs::read_to_string(home.join("agents/home-dev-app-src/a1.json")).unwrap(),
        expected
    );
    std::fs::remove_dir_all(home).unwrap();
}
