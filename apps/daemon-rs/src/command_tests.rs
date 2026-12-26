use super::*;

struct Dir(PathBuf);

impl Dir {
    fn new(files: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("frogg-command-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn windows_finds_what_npm_installed_and_never_its_unix_script() {
    let npm = Dir::new(&["codex", "codex.cmd", "codex.ps1", "only-unix"]);
    let native = Dir::new(&["codex.exe", "claude.exe", "claude.cmd"]);
    let find = |name: &str| find_windows(name, &[npm.0.clone(), native.0.clone()], None);
    // PATH order wins over the kind of file, and .exe over .cmd in one directory.
    assert_eq!(find("codex"), Some(npm.0.join("codex.cmd")));
    assert_eq!(find("claude"), Some(native.0.join("claude.exe")));
    assert_eq!(find("codex.exe"), Some(native.0.join("codex.exe")));
    assert_eq!(find("only-unix"), None);
    assert_eq!(find("codex.ps1"), None);
    // Written as a path: with or without the extension.
    let path = npm.0.join("codex").to_string_lossy().into_owned();
    assert_eq!(find(&path), Some(npm.0.join("codex.cmd")));
    assert_eq!(find(&format!("{path}.cmd")), Some(npm.0.join("codex.cmd")));
    // A name with a dot of its own still gets an extension.
    let dotted = Dir::new(&["tool-1.2.exe"]);
    assert_eq!(
        find_windows("tool-1.2", &[dotted.0.clone()], None),
        Some(dotted.0.join("tool-1.2.exe"))
    );
}

#[test]
fn windows_looks_in_winget_packages_last() {
    let local = Dir::new(&["Microsoft/WinGet/Packages/OpenAI.Codex_x/codex.exe"]);
    let path = Dir::new(&["gh.exe"]);
    let find = |name: &str| find_windows(name, &[path.0.clone()], Some(&local.0));
    assert!(find("codex").unwrap().starts_with(&local.0));
    assert_eq!(find("gh"), Some(path.0.join("gh.exe")));
    assert_eq!(find("absent"), None);
}

#[test]
fn unix_lookup_is_by_exact_name() {
    let dir = Dir::new(&["codex", "claude.cmd"]);
    let dirs = [dir.0.clone()];
    assert_eq!(find_unix("codex", &dirs), Some(dir.0.join("codex")));
    assert_eq!(find_unix("claude", &dirs), None);
    let path = dir.0.join("codex").to_string_lossy().into_owned();
    assert_eq!(find_unix(&path, &[]), Some(dir.0.join("codex")));
    assert_eq!(find_in("  ", &dirs), None);
}

#[test]
fn line_breaks_are_flattened_for_batch_scripts_only() {
    let built = |program: &str| {
        let mut command = Command::new(program);
        args(&mut command, ["a\r\nb\nc", "d"]);
        let args = command.as_std().get_args().map(OsStr::to_owned);
        args.collect::<Vec<_>>()
    };
    assert_eq!(built("/x/claude.CMD"), ["a b c", "d"]);
    assert_eq!(built("/x/claude.exe"), ["a\r\nb\nc", "d"]);
}

/// The strings Node's `escapeCmdExeArgument` gives.
#[test]
fn batch_arguments_are_escaped_like_node() {
    assert_eq!(escape_argument("plain"), r#"^^^"plain^^^""#);
    assert_eq!(escape_argument("a b"), r#"^^^"a^^^ b^^^""#);
    assert_eq!(escape_argument(r"C:\dir\"), r#"^^^"C:\dir\\^^^""#);
    assert_eq!(escape_argument(r#"x\"y"#), r#"^^^"x\\\^^^"y^^^""#);
    assert_eq!(
        escape_argument("%PATH%&calc"),
        r#"^^^"^^^%PATH^^^%^^^&calc^^^""#
    );
    assert_eq!(escape_argument("one\ntwo"), escape_argument("one two"));
    assert_eq!(
        batch_line(r"C:\Program Files\x.cmd", &["-p"]),
        r#"C:\Program^ Files\x.cmd ^^^"-p^^^""#
    );
}

/// A plain `Command::new` flashes a console window on Windows, which no test here can see.
#[test]
fn every_command_is_made_here() {
    fn visit(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, found);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            // `launch.rs` is for Linux only.
            let exempt = ["command.rs", "launch.rs"].contains(&name.as_str());
            if !name.ends_with(".rs") || name.ends_with("tests.rs") || exempt {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Test modules close their files.
            let code = ["mod ", "pub mod ", "pub(crate) mod "]
                .iter()
                .flat_map(|m| ["test", "all(test, unix)"].map(|c| format!("#[cfg({c})]\n{m}")))
                .filter_map(|m| text.find(&m))
                .min()
                .map_or(&text[..], |at| &text[..at]);
            if code.contains("Command::new(") {
                found.push(path.display().to_string());
            }
        }
    }
    let mut found = Vec::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    visit(&src, &mut found);
    assert!(found.is_empty(), "use crate::command in: {found:#?}");
}

#[test]
fn other_programs_do_not_get_the_daemons_private_variables() {
    for key in ["FROGG_RS_NATIVE_AGENTS", "CLAUDECODE", "FROGG_SUPERVISED"] {
        assert!(is_daemon_env(key, "FROGG"), "{key}");
    }
    // Stock Frogg's own CLI finds its daemon through these; a fork's must not.
    for key in ["FROGG_HOME", "FROGG_LISTEN"] {
        assert!(!is_daemon_env(key, "FROGG"), "{key}");
        assert!(is_daemon_env(key, "ACME"), "{key}");
    }
    assert!(!is_daemon_env("ACME_HOME", "ACME"));
    assert!(!is_daemon_env("FROGG_NEXT_HOME", "FROGG_NEXT"));
    assert!(!is_daemon_env("PATH", "ACME"));
}

#[cfg(unix)]
#[tokio::test]
async fn variables_set_on_purpose_are_kept() {
    std::env::set_var("FROGG_RS_ENV_TEST_A", "daemon");
    std::env::set_var("FROGG_RS_ENV_TEST_B", "daemon");
    let mut command = hidden("env");
    command.env("FROGG_RS_ENV_TEST_B", "asked");
    without_daemon_env(&mut command);
    let out = String::from_utf8(command.output().await.unwrap().stdout).unwrap();
    assert!(!out.contains("FROGG_RS_ENV_TEST_A"), "{out}");
    assert!(out.contains("FROGG_RS_ENV_TEST_B=asked"), "{out}");
}

#[cfg(unix)]
#[test]
fn the_client_is_the_launcher_beside_the_daemon() {
    let dir = std::env::temp_dir().join(format!("frogg-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(cli_in(&dir), None);
    std::fs::write(dir.join("frogg"), "").unwrap();
    assert_eq!(cli_in(&dir), Some(dir.join("frogg")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn project_commands_run_in_powershell_on_windows() {
    assert_eq!(project_shell_args(false), ("bash", &["-c"][..]));
    let (shell, args) = project_shell_args(true);
    assert_eq!((shell, args.last()), ("powershell", Some(&"-Command")));
    let command = project_shell("npm ci");
    let mut envs = command.as_std().get_envs();
    assert!(envs.any(|(key, value)| key == "BASH_ENV" && value.is_none()));
    assert_eq!(command.as_std().get_args().last(), Some("npm ci".as_ref()));
}
