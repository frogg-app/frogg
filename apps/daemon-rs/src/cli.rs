//! Command line. Without arguments the binary is the standalone front (env-configured, see
//! `config`). `--supervise` makes it the daemon: it supervises the Node worker in place of
//! `packages/server/scripts/supervisor-entrypoint.ts`. It is the default daemon on the Frogg
//! Next line (`<PREFIX>_RS_FRONT=0` opts out):
//!
//!   frogg-daemond --supervise --node <node> [--node-arg <arg>]... --worker <daemon-worker.js>
//!                 [-- <worker args>...]
//!
//! Inside a daemon bundle `--node` and `--worker` default to the bundled runtime and worker,
//! so a service unit can run `<bundle>/bin/frogg-daemond --supervise` with no Node CLI around it.
//!
//! `--pair-page` runs the standalone pairing-page service instead (`pair_page.rs`, the port
//! of `pair-page-cli.ts`), configured by `<PREFIX>_PAIR_HOST`, `<PREFIX>_PAIR_PORT`,
//! `<PREFIX>_PAIRING_BASE_URL` and `<PREFIX>_PAIR_ROOT_REDIRECT`.

use std::path::PathBuf;

pub struct Cli {
    pub supervise: Option<SuperviseArgs>,
    pub pair_page: bool,
}

pub struct SuperviseArgs {
    pub node: PathBuf,
    pub node_args: Vec<String>,
    pub worker: PathBuf,
    pub worker_args: Vec<String>,
    /// `--no-worker`: the daemon without the Node worker (`standalone.rs`). The Node runtime
    /// and worker build are still resolved, for the Claude, speech and plugin sidecars.
    pub no_worker: bool,
}

impl Cli {
    pub fn parse(args: impl IntoIterator<Item = String>) -> anyhow::Result<Self> {
        let mut args = args.into_iter();
        let mut supervise = false;
        let mut pair_page = false;
        let mut node = None;
        let mut node_args = Vec::new();
        let mut worker = None;
        let mut worker_args = Vec::new();
        let mut no_worker = false;
        while let Some(arg) = args.next() {
            let mut value = |name: &str| {
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("{name} needs a value"))
            };
            match arg.as_str() {
                "--supervise" => supervise = true,
                "--pair-page" => pair_page = true,
                "--no-worker" => no_worker = true,
                "--node" => node = Some(PathBuf::from(value("--node")?)),
                "--node-arg" => node_args.push(value("--node-arg")?),
                "--worker" => worker = Some(PathBuf::from(value("--worker")?)),
                "--" => {
                    worker_args.extend(args.by_ref());
                    break;
                }
                "--version" => {
                    println!("{}", env!("CARGO_PKG_VERSION"));
                    std::process::exit(0);
                }
                other => anyhow::bail!("unknown argument {other:?}"),
            }
        }
        if pair_page && supervise {
            anyhow::bail!("--pair-page and --supervise are separate modes");
        }
        if !supervise {
            if node.is_some() || worker.is_some() || !worker_args.is_empty() || no_worker {
                anyhow::bail!(
                    "--node, --worker, --no-worker and worker arguments need --supervise"
                );
            }
            return Ok(Self {
                supervise: None,
                pair_page,
            });
        }
        // A bare `--supervise` (how a service unit starts a daemon bundle) takes the bundled
        // Node runtime and worker next to this binary.
        let bundle = if node.is_none() || worker.is_none() {
            std::env::current_exe()
                .ok()
                .and_then(|exe| bundle_layout(&exe, cfg!(windows)))
        } else {
            None
        };
        if node.is_none() && node_args.is_empty() && bundle.is_some() {
            // The bundle launcher passes the same flag.
            node_args.push("--disable-warning=DEP0040".into());
        }
        let (bundle_node, bundle_worker) = bundle.unzip();
        Ok(Self {
            supervise: Some(SuperviseArgs {
                node: node.or(bundle_node).ok_or_else(|| {
                    anyhow::anyhow!("--supervise needs --node outside a daemon bundle")
                })?,
                node_args,
                worker: worker.or(bundle_worker).ok_or_else(|| {
                    anyhow::anyhow!("--supervise needs --worker outside a daemon bundle")
                })?,
                worker_args,
                no_worker,
            }),
            pair_page: false,
        })
    }
}

/// The daemon bundle around `<root>/bin/frogg-daemond` (see `scripts/release/build-daemon-bundle.mjs`):
/// `<root>/node/bin/node` (`<root>/node/node.exe` on Windows) and the built worker under
/// `<root>/daemon/packages/server`. `None` unless both exist.
pub fn bundle_layout(exe: &std::path::Path, windows: bool) -> Option<(PathBuf, PathBuf)> {
    let root = exe.parent()?.parent()?;
    let node = if windows {
        root.join("node").join("node.exe")
    } else {
        root.join("node").join("bin").join("node")
    };
    let worker = root
        .join("daemon/packages/server/dist/server/server")
        .join("daemon-worker.js");
    (node.is_file() && worker.is_file()).then_some((node, worker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundled_runtime_and_worker() {
        let root = std::env::temp_dir().join(format!("frogg-bundle-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = root.join("bin/frogg-daemond");
        assert!(bundle_layout(&exe, false).is_none());
        let worker = root.join("daemon/packages/server/dist/server/server/daemon-worker.js");
        std::fs::create_dir_all(worker.parent().unwrap()).unwrap();
        std::fs::write(&worker, "").unwrap();
        std::fs::create_dir_all(root.join("node/bin")).unwrap();
        std::fs::write(root.join("node/bin/node"), "").unwrap();
        std::fs::write(root.join("node/node.exe"), "").unwrap();
        assert_eq!(
            bundle_layout(&exe, false),
            Some((root.join("node/bin/node"), worker.clone()))
        );
        assert_eq!(
            bundle_layout(&exe, true),
            Some((root.join("node").join("node.exe"), worker))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn parse(args: &[&str]) -> anyhow::Result<Cli> {
        Cli::parse(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn no_arguments_is_the_standalone_front() {
        assert!(parse(&[]).unwrap().supervise.is_none());
    }

    #[test]
    fn parses_a_supervised_launch() {
        let cli = parse(&[
            "--supervise",
            "--node",
            "/n",
            "--node-arg",
            "--disable-warning=DEP0040",
            "--worker",
            "/w.js",
            "--",
            "--no-relay",
            "--web-ui",
        ])
        .unwrap();
        let spec = cli.supervise.unwrap();
        assert_eq!(spec.node, PathBuf::from("/n"));
        assert_eq!(spec.node_args, ["--disable-warning=DEP0040"]);
        assert_eq!(spec.worker, PathBuf::from("/w.js"));
        assert_eq!(spec.worker_args, ["--no-relay", "--web-ui"]);
    }

    #[test]
    fn pair_page_is_its_own_mode() {
        let cli = parse(&["--pair-page"]).unwrap();
        assert!(cli.pair_page && cli.supervise.is_none());
        assert!(!parse(&[]).unwrap().pair_page);
        assert!(parse(&[
            "--pair-page",
            "--supervise",
            "--node",
            "/n",
            "--worker",
            "/w"
        ])
        .is_err());
        assert!(parse(&["--pair-page", "--worker", "/w"]).is_err());
    }

    #[test]
    fn rejects_incomplete_or_unknown_arguments() {
        assert!(parse(&["--supervise", "--node", "/n"]).is_err());
        assert!(parse(&["--worker", "/w.js"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--no-worker"]).is_err());
        let cli = parse(&[
            "--supervise",
            "--no-worker",
            "--node",
            "/n",
            "--worker",
            "/w.js",
        ])
        .unwrap();
        assert!(cli.supervise.unwrap().no_worker);
        assert!(parse(&["--node"]).is_err());
    }
}
