//! `!cmd` in a prompt, as in Claude Code's bash mode (`agent/shell-escape.ts`): the daemon runs
//! the command in the agent's folder, shows it as a shell tool call, and hands the output to the
//! model with the next prompt. Only for a device that may use terminals ([`super::Conn::shell`]).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{procs, Hub};

/// Marks a prompt from such a device; set by the dispatcher, never taken from a client.
pub const KEY: &str = "_shell";

/// Output kept per stream; the tail is what matters for a failing command.
const MAX_OUTPUT: usize = 30_000;
const TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// What an agent's shell commands left for its next prompt.
#[derive(Default)]
pub struct Pending {
    outputs: Vec<String>,
    /// A clean cut's summary that was waiting for the user's next prompt when a command came.
    pub summary: Option<String>,
}

impl Pending {
    /// The prompt with the output ahead of it; the output is then handed over. A slash command
    /// must stay first in its prompt, so the output waits for the one after.
    pub fn take(&mut self, prompt: String) -> String {
        if self.outputs.is_empty() || prompt.trim_start().starts_with('/') {
            return prompt;
        }
        let outputs = std::mem::take(&mut self.outputs).join("\n\n");
        format!("{outputs}\n\n{prompt}")
    }
}

/// The command of a `!cmd` message with nothing attached. A space after the `!` makes it text,
/// as the client says while it is typed.
pub fn command(message: &Value) -> Option<String> {
    let attached = |key: &str| {
        let list = message.get(key).and_then(Value::as_array);
        list.is_some_and(|a| !a.is_empty())
    };
    if message.get(KEY) != Some(&json!(true)) || attached("images") || attached("attachments") {
        return None;
    }
    let command = message.get("text")?.as_str()?.trim().strip_prefix('!')?;
    (!command.is_empty() && !command.starts_with(char::is_whitespace)).then(|| command.to_string())
}

#[derive(Debug, Default)]
struct Output {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    timed_out: bool,
}

/// Keeps the end of an over-long output, with a note of what was dropped.
fn cap(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_OUTPUT {
        return text.to_string();
    }
    let dropped = count - MAX_OUTPUT;
    let tail: String = text.chars().skip(dropped).collect();
    format!("[… {dropped} earlier characters dropped]\n{tail}")
}

/// Reads to the end, holding little more than [`cap`] keeps.
async fn read(mut from: impl AsyncRead + Unpin, into: &std::sync::Mutex<Vec<u8>>) {
    let mut buffer = [0u8; 8192];
    while let Ok(n @ 1..) = from.read(&mut buffer).await {
        let mut kept = into.lock().unwrap();
        kept.extend_from_slice(&buffer[..n]);
        let extra = kept.len().saturating_sub(MAX_OUTPUT * 8);
        if extra > MAX_OUTPUT {
            kept.drain(..extra);
        }
    }
}

async fn run(command: &str, cwd: &str, timeout: Duration) -> Output {
    let mut shell = if cfg!(windows) {
        let mut shell = crate::command::hidden("powershell");
        shell.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy"]);
        shell.args(["Bypass", "-Command", command]);
        shell
    } else {
        let mut shell = crate::command::hidden("bash");
        shell.args(["-c", command]);
        shell
    };
    shell
        .current_dir(cwd)
        .env_remove("BASH_ENV")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::command::without_daemon_env(&mut shell);
    let mut child = match procs::spawn(shell) {
        Ok(child) => child,
        Err(error) => {
            return Output {
                stderr: format!("{error}\n"),
                ..Default::default()
            }
        }
    };
    procs::track(child.id(), "shell command");
    let (stdout, stderr) = Default::default();
    let status = {
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        // Done when its output is: what it left in the background may still be writing.
        let done = async {
            tokio::join!(read(out, &stdout), read(err, &stderr));
            child.wait().await
        };
        tokio::time::timeout(timeout, done).await
    };
    if status.is_err() {
        procs::kill_tree(&mut child).await;
    }
    let text = |bytes: std::sync::Mutex<Vec<u8>>| {
        cap(&String::from_utf8_lossy(&bytes.into_inner().unwrap()))
    };
    Output {
        stdout: text(stdout),
        stderr: text(stderr),
        exit_code: status.as_ref().ok().and_then(|s| s.as_ref().ok()?.code()),
        timed_out: status.is_err(),
    }
}

/// The output as the model sees it, in Claude Code's bash-mode tags.
fn context(command: &str, output: &Output) -> String {
    let note = match output.timed_out {
        true => format!("\n[stopped after {}s]", TIMEOUT.as_secs()),
        false => String::new(),
    };
    format!(
        "<bash-input>{command}</bash-input>\n<bash-stdout>{}</bash-stdout><bash-stderr>{}{note}</bash-stderr>",
        output.stdout, output.stderr
    )
}

/// The tool call the timeline shows, first as running.
fn item(call_id: &str, command: &str, cwd: &str, output: Option<&Output>) -> Value {
    let mut item = json!({ "type": "tool_call", "callId": call_id, "name": "Bash",
        "status": "running", "error": null,
        "detail": { "type": "shell", "command": command, "cwd": cwd } });
    let Some(output) = output else { return item };
    let both = [&output.stdout, &output.stderr].map(String::as_str);
    let both: Vec<&str> = both.into_iter().filter(|s| !s.is_empty()).collect();
    item["detail"]["output"] = json!(both.join("\n"));
    item["detail"]["exitCode"] = json!(output.exit_code);
    if output.exit_code == Some(0) && !output.timed_out {
        item["status"] = json!("completed");
        return item;
    }
    item["status"] = json!("failed");
    item["error"] = json!(match (output.timed_out, output.exit_code) {
        (true, _) => format!("Stopped after {}s", TIMEOUT.as_secs()),
        (_, Some(code)) => format!("Exited with {code}"),
        _ => "Exited with an error".into(),
    });
    item
}

impl Hub {
    /// Runs `command` beside whatever the agent is doing.
    pub(super) async fn shell_escape(self: Arc<Self>, id: String, command: String, cwd: String) {
        let call_id = format!("shell-escape-{}", uuid::Uuid::new_v4());
        let show = |output: Option<&Output>| {
            let item = item(&call_id, &command, &cwd, output);
            self.apply_stream(&id, "", json!({ "type": "timeline", "item": item }));
        };
        show(None);
        let output = run(&command, &cwd, TIMEOUT).await;
        show(Some(&output));
        if let Some(agent) = self.state.lock().unwrap().agents.get_mut(&id) {
            agent.shell.outputs.push(context(&command, &output));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_permitted_bare_command_runs() {
        let of = |text: &str, extra: Value| {
            let mut message = json!({ "text": text, KEY: true });
            for (k, v) in extra.as_object().unwrap() {
                message[k] = v.clone();
            }
            command(&message)
        };
        assert_eq!(of("  !ls -la\n", json!({})).as_deref(), Some("ls -la"));
        for text in ["! ls", "!", "hi !ls", ""] {
            assert_eq!(of(text, json!({})), None, "{text}");
        }
        assert_eq!(of("!ls", json!({ KEY: false })), None);
        assert_eq!(of("!ls", json!({ "images": [{}] })), None);
        assert_eq!(command(&json!({ "text": "!ls" })), None);
    }

    #[tokio::test]
    async fn long_output_and_long_runs_are_cut() {
        let long = run("yes | head -c 200000; echo end >&2; exit 3", "/", TIMEOUT).await;
        assert!(long.stdout.starts_with("[… 170000 earlier"));
        assert_eq!((long.stderr.as_str(), long.exit_code), ("end\n", Some(3)));
        assert_eq!(item("c", "x", "/", Some(&long))["error"], "Exited with 3");
        let started = std::time::Instant::now();
        // The background process holds the output open: it is stopped too.
        let slow = run(
            "echo a; sleep 60 & sleep 60",
            "/",
            Duration::from_millis(300),
        )
        .await;
        assert!(slow.timed_out && started.elapsed() < Duration::from_secs(20));
        assert_eq!(slow.stdout, "a\n");
        assert!(context("x", &slow).contains("[stopped after 120s]"));
        let nowhere = run("ls", "/no/such/folder", TIMEOUT).await;
        assert!(!nowhere.stderr.is_empty() && nowhere.exit_code.is_none());
    }
}
