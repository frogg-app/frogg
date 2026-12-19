use super::*;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/suggestions")
}

fn read_json(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join(name)).unwrap()).unwrap()
}

/// Builds the spec tree the TS generator builds, under a fresh temp dir.
fn build_tree(spec: &Value) -> String {
    let base = std::env::temp_dir().join(format!("frogg-suggest-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let root = std::fs::canonicalize(&base).unwrap();
    for node in spec["tree"].as_array().unwrap() {
        let target = root.join(node["path"].as_str().unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        match node["kind"].as_str().unwrap() {
            "file" => std::fs::write(&target, node["content"].as_str().unwrap_or("")).unwrap(),
            "dir" => std::fs::create_dir_all(&target).unwrap(),
            _ => std::os::unix::fs::symlink(node["target"].as_str().unwrap(), &target).unwrap(),
        }
    }
    if spec["git"].as_bool() == Some(true) {
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }
    root.to_string_lossy().into_owned()
}

fn options_for(spec: &Value, case: &Value, root: &str) -> Options {
    let mut merged = spec[case["profile"].as_str().unwrap()]
        .as_object()
        .unwrap()
        .clone();
    for (k, v) in case.as_object().unwrap() {
        merged.insert(k.clone(), v.clone());
    }
    let strings = |k: &str| -> Vec<String> {
        merged
            .get(k)
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
    };
    let flag = |k: &str| merged.get(k).and_then(Value::as_bool);
    Options {
        root: root.to_string(),
        query: merged["query"].as_str().unwrap().replace("<root>", root),
        absolute: merged["pathFormat"] == "absolute",
        include_files: flag("includeFiles"),
        include_directories: flag("includeDirectories"),
        include_hidden_directories: flag("includeHiddenDirectories"),
        suffix: merged.get("matchMode").and_then(Value::as_str) == Some("suffix"),
        rooted_policy: merged["pathQueryPolicy"] == "rooted",
        root_aliases: strings("rootAliases"),
        blank_children: merged["blankQueryBehavior"] == "children",
        traversable_hidden: strings("traversableHiddenDirectoryNames"),
        limit: merged.get("limit").and_then(Value::as_f64),
        max_depth: None,
        max_entries_scanned: None,
        confident_threshold: merged
            .get("confidentResultScanThreshold")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        respect_git_ignore: flag("respectGitIgnore").unwrap_or(false),
    }
}

#[test]
fn search_matches_ts_goldens() {
    let spec = read_json("spec.json");
    let expected = read_json("expected.json");
    let root = build_tree(&spec);
    let cases = spec["cases"].as_array().unwrap();
    assert_eq!(cases.len(), expected.as_array().unwrap().len());
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let got: Vec<Value> = search(&options_for(&spec, case, &root))
            .into_iter()
            .map(|e| json!({ "path": e.path.replace(&root, "<root>"), "kind": e.kind.as_str() }))
            .collect();
        if Value::Array(got.clone()) != expected[i] {
            failures.push(format!(
                "case {i} {case}\n  got      {}\n  expected {}",
                json!(got),
                expected[i]
            ));
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn scan_budget_and_depth_limits() {
    let spec = read_json("spec.json");
    let root = build_tree(&spec);
    let base = Options {
        root: root.clone(),
        query: "leaf".into(),
        include_files: Some(true),
        traversable_hidden: Vec::new(),
        blank_children: true,
        ..Options::default()
    };
    assert_eq!(search(&base).len(), 1);
    assert!(search(&Options {
        max_depth: Some(3),
        ..base.clone()
    })
    .is_empty());
    assert!(search(&Options {
        max_entries_scanned: Some(0),
        ..base.clone()
    })
    .is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn text_match_tiers() {
    let s = |q: &str, t: &str| score_path_match(q, t).map(|m| (m.tier, m.offset, m.spread));
    assert_eq!(s("src", "src"), Some((0, 0, None)));
    assert_eq!(s("src", "a/src/b"), Some((1, 2, None)));
    assert_eq!(s("sr", "src/x"), Some((2, 0, None)));
    assert_eq!(s("ut", "src/utils"), Some((3, 4, None)));
    assert_eq!(s("til", "src/utils"), Some((4, 5, None)));
    assert_eq!(s("sx", "src/x"), Some((5, 0, Some(5))));
    // Compact fallback maps offsets back into the original string.
    assert_eq!(s("a b", "x/ab"), Some((4, 2, None)));
    assert_eq!(s("zz", "src"), None);
}

#[test]
fn claims_only_well_formed_requests() {
    let ok = json!({"type":"directory_suggestions_request","query":"x","requestId":"r"});
    assert!(claims(&ok));
    let mut bad = ok.clone();
    bad["limit"] = json!(101);
    assert!(!claims(&bad));
    let mut bad = ok.clone();
    bad["matchMode"] = json!("regex");
    assert!(!claims(&bad));
    assert!(!claims(
        &json!({"type":"directory_suggestions_request","requestId":"r"})
    ));
}

#[test]
fn viewers_must_search_inside_a_workspace() {
    let home = std::env::temp_dir().join(format!("frogg-suggest-home-{}", uuid::Uuid::new_v4()));
    let workspace = home.join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let ws = workspace.to_string_lossy().into_owned();
    std::fs::create_dir_all(home.join("projects")).unwrap();
    std::fs::write(
        home.join("projects/workspaces.json"),
        json!([{ "workspaceId": "w", "projectId": "p", "cwd": format!("{}/../ws-other", ws), "kind": "directory",
            "displayName": "w", "createdAt": "c", "updatedAt": "u", "archivedAt": null }])
        .to_string(),
    )
    .unwrap();
    let ctx = FilesCtx::for_test(&home.join("daemon"));
    let request = json!({"type":"directory_suggestions_request","query":"","requestId":"r1"});
    let reply = handle(&request, Role::Viewer, &ctx);
    assert_eq!(
        reply["message"]["payload"]["error"],
        files::VIEWER_OUTSIDE_WORKSPACE
    );
    assert_eq!(reply["message"]["payload"]["requestId"], "r1");

    let request =
        json!({"type":"directory_suggestions_request","query":"","requestId":"r2","cwd": ws});
    // An operator is not limited to workspaces.
    let reply = handle(&request, Role::Developer, &ctx);
    let payload = &reply["message"]["payload"];
    assert_eq!(payload["error"], Value::Null);
    assert_eq!(payload["directories"], json!(["src"]));
    assert_eq!(
        payload["entries"],
        json!([{ "path": "src", "kind": "directory" }])
    );
    // The registry lives under the daemon home, which has no workspace here.
    let reply = handle(&request, Role::Viewer, &ctx);
    assert_eq!(
        reply["message"]["payload"]["error"],
        files::VIEWER_OUTSIDE_WORKSPACE
    );
    std::fs::remove_dir_all(&home).unwrap();
}
