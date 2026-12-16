//! Per-connection native terminal sessions, keyed by the slot byte in the
//! binary frame protocol.
//!
//! Scope note: this owns the *stream* half of a terminal (input, resize,
//! snapshot, output). The registry half - persistence, workspace binding,
//! naming, restore modes - still lives in the Node daemon, so native terminals
//! are opt-in via FROGG_RS_NATIVE_TERMINALS until that is ported too.

use crate::frames::{self, TerminalOpcode};
use crate::pty::{PtySession, Spawn};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Debug, Deserialize)]
struct ResizePayload {
    rows: u16,
    cols: u16,
}

/// What a terminal runs: the program and its argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
}

/// Host facts the launch resolution depends on, so tests can fake any platform.
pub struct HostShell<'a> {
    pub windows: bool,
    pub shell: Option<String>,
    pub comspec: Option<String>,
    pub find_executable: &'a dyn Fn(&str) -> Option<String>,
}

impl HostShell<'_> {
    fn default_shell(&self) -> String {
        if self.windows {
            self.comspec
                .clone()
                .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_string())
        } else {
            self.shell.clone().unwrap_or_else(|| "/bin/sh".to_string())
        }
    }
}

fn quote_posix_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Resolves a `create_terminal_request` into a launch. An explicit `command`
/// wins; otherwise a `startCommand` runs in the host's shell, which stays open
/// afterwards (Unix: `$SHELL -c '<cmd>\nexec $SHELL'`; Windows: PowerShell
/// `-NoExit -Command`, else `cmd /K`); otherwise a plain shell.
pub fn resolve_launch(
    command: Option<&str>,
    args: &[String],
    start_command: Option<&str>,
    host: &HostShell<'_>,
) -> Launch {
    if let Some(command) = command.filter(|c| !c.is_empty()) {
        return Launch {
            command: command.to_string(),
            args: args.to_vec(),
        };
    }
    let Some(start) = start_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return Launch {
            command: host.default_shell(),
            args: Vec::new(),
        };
    };
    if host.windows {
        for candidate in ["pwsh", "powershell"] {
            if let Some(path) = (host.find_executable)(candidate) {
                return Launch {
                    command: path,
                    args: vec![
                        "-NoLogo".into(),
                        "-NoExit".into(),
                        "-Command".into(),
                        start.to_string(),
                    ],
                };
            }
        }
        return Launch {
            command: host.default_shell(),
            args: vec!["/K".into(), start.to_string()],
        };
    }
    let shell = host.default_shell();
    // A newline rather than `;` so a trailing `&` or `# comment` cannot swallow the exec.
    let script = format!("{start}\nexec {}", quote_posix_word(&shell));
    Launch {
        command: shell,
        args: vec!["-c".into(), script],
    }
}

/// Searches PATH for `name`, trying `.exe` on Windows.
fn find_on_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|candidate| candidate.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// [`resolve_launch`] against the running host.
pub fn resolve_launch_for_host(
    command: Option<&str>,
    args: &[String],
    start_command: Option<&str>,
) -> Launch {
    let host = HostShell {
        windows: cfg!(windows),
        shell: std::env::var("SHELL").ok().filter(|s| !s.is_empty()),
        comspec: std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .ok(),
        find_executable: &find_on_path,
    };
    resolve_launch(command, args, start_command, &host)
}

pub struct Terminals {
    sessions: HashMap<u8, Arc<PtySession>>,
    /// terminalId -> slot, so subscribe can find the session create made.
    by_id: HashMap<String, u8>,
    /// Frames destined for the client, produced by output pumps.
    outbound: mpsc::Sender<Vec<u8>>,
}

impl Terminals {
    pub fn new(outbound: mpsc::Sender<Vec<u8>>) -> Self {
        Self {
            sessions: HashMap::new(),
            by_id: HashMap::new(),
            outbound,
        }
    }

    /// The lowest unused slot, or None when all 256 are taken.
    fn free_slot(&self) -> Option<u8> {
        (0u8..=255).find(|slot| !self.sessions.contains_key(slot))
    }

    /// Creates a terminal for a `create_terminal_request`, returning its id and
    /// slot. The id is ours alone - the Node registry knows nothing about it.
    pub fn create(
        &mut self,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
        launch: &Launch,
    ) -> anyhow::Result<(String, u8)> {
        let slot = self
            .free_slot()
            .ok_or_else(|| anyhow::anyhow!("no free terminal slots"))?;
        self.open(slot, cwd, rows, cols, launch)?;
        let id = format!("rs-{}", uuid::Uuid::new_v4());
        self.by_id.insert(id.clone(), slot);
        Ok((id, slot))
    }

    pub fn owns_slot(&self, slot: u8) -> bool {
        self.sessions.contains_key(&slot)
    }

    pub fn slot_for(&self, terminal_id: &str) -> Option<u8> {
        self.by_id.get(terminal_id).copied()
    }

    /// Starts `launch` on `slot`, replacing any session already there.
    pub fn open(
        &mut self,
        slot: u8,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
        launch: &Launch,
    ) -> anyhow::Result<()> {
        let session = PtySession::spawn(Spawn {
            command: &launch.command,
            args: &launch.args,
            cwd,
            rows,
            cols,
        })?;

        if let Some(previous) = self.sessions.insert(slot, session.clone()) {
            previous.kill();
        }

        // Pump this session's output to the client as 0x01 frames.
        let mut rx = session.subscribe();
        let outbound = self.outbound.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(chunk) => {
                        let frame = frames::encode_terminal(TerminalOpcode::Output, slot, &chunk);
                        if outbound.send(frame).await.is_err() {
                            break;
                        }
                    }
                    // Lagged means we dropped chunks under load; the stream is
                    // still usable, so keep going rather than tearing down.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(slot, dropped = n, "terminal output lagged");
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(())
    }

    /// Handles a decoded terminal frame. Returns false when the frame was not
    /// for us and should be forwarded upstream instead.
    pub async fn handle(&mut self, opcode: TerminalOpcode, slot: u8, payload: &[u8]) -> bool {
        let Some(session) = self.sessions.get(&slot).cloned() else {
            return false;
        };
        match opcode {
            TerminalOpcode::Input => {
                if let Err(err) = session.write_input(payload) {
                    tracing::warn!(slot, error = %err, "terminal input failed");
                }
            }
            TerminalOpcode::Resize => match serde_json::from_slice::<ResizePayload>(payload) {
                Ok(size) => {
                    if let Err(err) = session.resize(size.rows, size.cols) {
                        tracing::warn!(slot, error = %err, "terminal resize failed");
                    }
                }
                Err(err) => tracing::warn!(slot, error = %err, "undecodable resize payload"),
            },
            TerminalOpcode::Snapshot | TerminalOpcode::Restore => {
                let frame =
                    frames::encode_terminal(TerminalOpcode::Snapshot, slot, &session.snapshot());
                let _ = self.outbound.send(frame).await;
            }
            // Output is server-to-client only; a client sending it is a no-op.
            TerminalOpcode::Output => {}
        }
        true
    }

    /// Kills a terminal this connection created. None when the id is not ours.
    pub fn kill(&mut self, terminal_id: &str) -> Option<()> {
        let slot = self.by_id.remove(terminal_id)?;
        if let Some(session) = self.sessions.remove(&slot) {
            session.kill();
        }
        Some(())
    }

    /// The screen text of a terminal this connection created, as lines, sliced
    /// like `capture_terminal_request` (`start`/`end` are line indexes; negative
    /// counts from the end, `end` is inclusive). Returns (lines, total line count).
    pub fn capture(
        &self,
        terminal_id: &str,
        start: Option<i64>,
        end: Option<i64>,
    ) -> Option<(Vec<String>, usize)> {
        let session = self.sessions.get(self.by_id.get(terminal_id)?)?;
        let all: Vec<String> = session
            .visible_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        Some((slice_lines(&all, start, end), all.len()))
    }

    pub fn close_all(&mut self) {
        for (_, session) in self.sessions.drain() {
            session.kill();
        }
        self.by_id.clear();
    }
}

fn slice_lines(lines: &[String], start: Option<i64>, end: Option<i64>) -> Vec<String> {
    let len = lines.len() as i64;
    let index = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) };
    let from = start.map(index).unwrap_or(0);
    let to = end.map(|e| (index(e) + 1).min(len)).unwrap_or(len);
    if from >= to {
        return Vec::new();
    }
    lines[from as usize..to as usize].to_vec()
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn shell() -> Launch {
        resolve_launch_for_host(None, &[], None)
    }

    fn unix_host<'a>(find: &'a dyn Fn(&str) -> Option<String>) -> HostShell<'a> {
        HostShell {
            windows: false,
            shell: Some("/bin/zsh".into()),
            comspec: None,
            find_executable: find,
        }
    }

    fn windows_host<'a>(find: &'a dyn Fn(&str) -> Option<String>) -> HostShell<'a> {
        HostShell {
            windows: true,
            shell: None,
            comspec: Some(r"C:\Windows\cmd.exe".into()),
            find_executable: find,
        }
    }

    #[test]
    fn explicit_command_and_args_are_honoured() {
        let none = |_: &str| None;
        let launch = resolve_launch(
            Some("htop"),
            &["-d".into(), "5".into()],
            Some("ignored"),
            &unix_host(&none),
        );
        assert_eq!(
            launch,
            Launch {
                command: "htop".into(),
                args: vec!["-d".into(), "5".into()]
            }
        );
    }

    #[test]
    fn no_command_opens_the_plain_host_shell() {
        let none = |_: &str| None;
        assert_eq!(
            resolve_launch(None, &[], Some("  "), &unix_host(&none)),
            Launch {
                command: "/bin/zsh".into(),
                args: vec![]
            }
        );
        assert_eq!(
            resolve_launch(None, &[], None, &windows_host(&none)).command,
            r"C:\Windows\cmd.exe"
        );
    }

    #[test]
    fn unix_start_command_runs_in_shell_then_execs_it() {
        let none = |_: &str| None;
        let launch = resolve_launch(None, &[], Some("npm run dev &"), &unix_host(&none));
        assert_eq!(launch.command, "/bin/zsh");
        assert_eq!(
            launch.args,
            vec![
                "-c".to_string(),
                "npm run dev &\nexec '/bin/zsh'".to_string()
            ]
        );
    }

    #[test]
    fn windows_start_command_prefers_powershell_then_cmd() {
        let pwsh = |name: &str| (name == "pwsh").then(|| r"C:\pwsh.exe".to_string());
        let launch = resolve_launch(None, &[], Some("npm run dev"), &windows_host(&pwsh));
        assert_eq!(launch.command, r"C:\pwsh.exe");
        assert_eq!(
            launch.args,
            ["-NoLogo", "-NoExit", "-Command", "npm run dev"]
        );

        let legacy = |name: &str| (name == "powershell").then(|| r"C:\powershell.exe".to_string());
        assert_eq!(
            resolve_launch(None, &[], Some("x"), &windows_host(&legacy)).command,
            r"C:\powershell.exe"
        );

        let none = |_: &str| None;
        let launch = resolve_launch(None, &[], Some("npm run dev"), &windows_host(&none));
        assert_eq!(launch.command, r"C:\Windows\cmd.exe");
        assert_eq!(launch.args, ["/K", "npm run dev"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_command_output_streams_and_the_shell_stays_open() {
        let (tx, mut rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        let launch = resolve_launch_for_host(None, &[], Some("echo START_RAN"));
        terminals.open(1, Some("/tmp"), 24, 80, &launch).unwrap();
        assert!(collect_output(&mut rx, "START_RAN").await);
        // The exec'd shell keeps accepting input after the command finished.
        assert!(
            terminals
                .handle(TerminalOpcode::Input, 1, b"echo STILL_OPEN\n")
                .await
        );
        assert!(collect_output(&mut rx, "STILL_OPEN").await);
        terminals.close_all();
    }

    async fn collect_output(rx: &mut mpsc::Receiver<Vec<u8>>, needle: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Some(frame)) => {
                    assert_eq!(frame[0], TerminalOpcode::Output as u8);
                    seen.extend_from_slice(&frame[2..]);
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return true;
                    }
                }
                Ok(None) => return false,
                Err(_) => {}
            }
        }
        false
    }

    #[tokio::test]
    async fn opens_a_shell_and_streams_output_as_frames() {
        let (tx, mut rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        terminals.open(3, Some("/tmp"), 24, 80, &shell()).unwrap();

        assert!(
            terminals
                .handle(TerminalOpcode::Input, 3, b"echo FRAMED_OK\n")
                .await
        );
        assert!(collect_output(&mut rx, "FRAMED_OK").await);
        terminals.close_all();
    }

    #[tokio::test]
    async fn create_allocates_distinct_slots_and_resolves_ids() {
        let (tx, _rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        let (first_id, first_slot) = terminals.create(Some("/tmp"), 24, 80, &shell()).unwrap();
        let (second_id, second_slot) = terminals.create(Some("/tmp"), 24, 80, &shell()).unwrap();
        assert_ne!(first_slot, second_slot);
        assert_eq!(terminals.slot_for(&first_id), Some(first_slot));
        assert_eq!(terminals.slot_for(&second_id), Some(second_slot));
        assert_eq!(terminals.slot_for("nope"), None);
        terminals.close_all();
        assert_eq!(terminals.slot_for(&first_id), None);
    }

    #[tokio::test]
    async fn frames_for_an_unknown_slot_are_left_for_upstream() {
        let (tx, _rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        assert!(
            !terminals.handle(TerminalOpcode::Input, 9, b"x").await,
            "an unopened slot must fall through to the Node daemon"
        );
    }

    #[tokio::test]
    async fn resize_is_applied_and_bad_payloads_do_not_panic() {
        let (tx, _rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        terminals.open(0, Some("/tmp"), 24, 80, &shell()).unwrap();

        assert!(
            terminals
                .handle(TerminalOpcode::Resize, 0, br#"{"rows":40,"cols":100}"#)
                .await
        );
        assert!(
            terminals
                .handle(TerminalOpcode::Resize, 0, b"not json")
                .await
        );
        terminals.close_all();
    }

    #[tokio::test]
    async fn snapshot_requests_are_answered_with_a_snapshot_frame() {
        let (tx, mut rx) = mpsc::channel(256);
        let mut terminals = Terminals::new(tx);
        terminals.open(1, Some("/tmp"), 24, 80, &shell()).unwrap();
        terminals
            .handle(TerminalOpcode::Input, 1, b"echo SNAP\n")
            .await;
        assert!(collect_output(&mut rx, "SNAP").await);

        terminals.handle(TerminalOpcode::Snapshot, 1, b"").await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            {
                if frame[0] == TerminalOpcode::Snapshot as u8 {
                    assert_eq!(frame[1], 1, "snapshot must carry the slot");
                    assert!(String::from_utf8_lossy(&frame[2..]).contains("SNAP"));
                    terminals.close_all();
                    return;
                }
            }
        }
        panic!("no snapshot frame arrived");
    }
}
