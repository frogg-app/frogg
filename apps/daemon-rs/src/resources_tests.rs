use super::*;

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("frogg-res-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn jobs_and_setups_follow_the_host() {
    for (cores, ram, jobs) in [
        (12, 26, 3),
        (12, 27, 3),
        (1, 1, 2),
        (4, 64, 2),
        (16, 16, 2),
        (13, 64, 4),
        (128, 512, 8),
    ] {
        assert_eq!(auto_jobs(cores, ram), jobs, "{cores} cores, {ram} GB");
    }
    let setups = [8, 15, 16, 31, 32, 63, 64, 512].map(auto_setups);
    assert_eq!(setups, [1, 1, 2, 2, 3, 3, 4, 4]);
}

#[test]
fn settings_that_do_not_fit_are_defaults() {
    let defaults =
        json!({ "buildJobs": "auto", "lowerAgentPriority": true, "maxConcurrentSetups": "auto" });
    assert_eq!(resolve(None), defaults);
    let bad = json!({ "buildJobs": 0, "lowerAgentPriority": "no", "maxConcurrentSetups": "off" });
    assert_eq!(resolve(Some(&bad)), defaults);
    let good = json!({ "buildJobs": "off", "lowerAgentPriority": false, "maxConcurrentSetups": 5 });
    assert_eq!(resolve(Some(&good)), good);
    assert_eq!(build_jobs(&json!("off")), None);
    assert_eq!(build_jobs(&json!(7)), Some(7));
    assert!((2..=8).contains(&build_jobs(&json!("auto")).unwrap()));
}

#[test]
fn cargo_config_forms() {
    for text in [
        "[build]\njobs = 4",
        "[net]\nretry = 1\n[ build ] # c\n  \"jobs\"=4",
        "build.jobs = 2",
        "build = { rustflags = [], jobs = 2 }",
    ] {
        assert!(sets_build_jobs(text), "{text}");
    }
    for text in [
        "",
        "[build]\n# jobs = 4\ntarget-dir = \"jobs = 2\"",
        "[term]\njobs = 4",
        "[build]\nincremental = true\n[alias]\njobs = \"x\"",
        "build = { incremental = true }",
    ] {
        assert!(!sets_build_jobs(text), "{text}");
    }
}

#[test]
fn a_value_the_user_has_is_never_overridden() {
    let root = dir();
    let work = root.join("repo/crate");
    let home = root.join("cargo-home");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let keys = |set: &[&str]| -> Vec<String> {
        cap(3, &work, |k| set.contains(&k), Some(&home))
            .into_iter()
            .map(|(k, v)| {
                assert_eq!(v, "3");
                k
            })
            .collect()
    };
    assert_eq!(keys(&[]), [CARGO_JOBS, CMAKE_JOBS]);
    assert_eq!(keys(&[CARGO_JOBS]), [CMAKE_JOBS]);
    assert_eq!(keys(&[CMAKE_JOBS]), [CARGO_JOBS]);
    // A parent folder's config, then Cargo's own folder.
    let parent = root.join("repo/.cargo");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::write(parent.join("config.toml"), "[build]\njobs = 9\n").unwrap();
    assert_eq!(keys(&[]), [CMAKE_JOBS]);
    std::fs::remove_dir_all(&parent).unwrap();
    assert_eq!(keys(&[]).len(), 2);
    std::fs::write(home.join("config.toml"), "build.jobs = 9\n").unwrap();
    assert_eq!(keys(&[]), [CMAKE_JOBS]);
    let _ = std::fs::remove_dir_all(&root);
}

/// What a command run by a shell the real helper started sees: the caps and the priority.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_grandchild_is_capped_and_nice() {
    let work = dir();
    let script = format!("sh -c 'echo ${CARGO_JOBS} ${CMAKE_JOBS}; cat /proc/self/stat'; :");
    let run = |env: Vec<(&'static str, String)>| {
        let mut command = crate::command::project_shell(&script);
        command
            .current_dir(&work)
            .stdout(std::process::Stdio::piped())
            .env("CARGO_HOME", &work)
            .envs(env);
        async move {
            let out = spawn(command).unwrap().wait_with_output().await.unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            let (vars, stat) = text.split_once('\n').unwrap();
            // Field 19 is the nice value, the 17th after the command name.
            let rest = stat.rsplit_once(')').unwrap().1;
            let nice: i32 = rest.split_whitespace().nth(16).unwrap().parse().unwrap();
            (vars.to_string(), nice)
        }
    };
    let (vars, nice) = run(vec![(CARGO_JOBS, "77".into()), (CMAKE_JOBS, "78".into())]).await;
    assert_eq!(vars, "77 78");
    // SAFETY: a plain question about this process.
    let own = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    assert_eq!(nice, own.max(NICE));
    if std::env::var_os(CMAKE_JOBS).is_none() {
        let (vars, _) = run(Vec::new()).await;
        let jobs = auto_jobs(cores(), ram_gb()).to_string();
        assert!(vars.ends_with(&format!(" {jobs}")), "{vars}");
    }
    let _ = std::fs::remove_dir_all(&work);
}
