//! Shell calls that open with `cd <dir> &&` show the real command; the directory moves to a small
//! line above the call, repeated only when the directory changes within a run of calls.

use std::collections::HashMap;

use leptos::prelude::*;
use serde_json::Value;

use crate::state::timeline::Row;

/// The tool name daemons give a background task's notice.
pub const TASK_NOTICE: &str = "task_notification";

/// A background task's notice, read back from its label (`Background command "…" completed (exit
/// code 0)`; some carry only the command).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// The label wraps or is a shell command, not a sentence about one.
    pub command: bool,
    /// How it ended, when that is not a plain success: `exit 1`, `stopped`.
    pub outcome: Option<String>,
}

pub fn notice(label: &str) -> Notice {
    let label = label
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&");
    let label = label.trim();
    // The command may hold quotes of its own: the last one closes it.
    if let Some((cmd, tail)) = label
        .strip_prefix("Background command \"")
        .and_then(|x| x.rsplit_once('"'))
    {
        let code = tail
            .split_once("exit code ")
            .map(|(_, c)| c.chars().take_while(char::is_ascii_digit).collect())
            .filter(|c: &String| !c.is_empty() && c != "0");
        return Notice {
            text: cmd.trim().to_owned(),
            command: true,
            outcome: code
                .map(|c| format!("exit {c}"))
                .or_else(|| tail.contains("stopped").then(|| "stopped".to_owned())),
        };
    }
    Notice {
        text: label
            .strip_prefix("Background ")
            .unwrap_or(label)
            .to_owned(),
        command: split_cd(label).is_some(),
        outcome: None,
    }
}

/// Splits a leading `cd <dir> &&` / `cd <dir>;` off `cmd`: `(dir, rest)`. `None` when there is no
/// such prefix.
pub fn split_cd(cmd: &str) -> Option<(String, String)> {
    let c = cmd.trim();
    let after = c.strip_prefix("cd")?;
    if !after.starts_with([' ', '\t']) {
        return None;
    }
    let after = after.trim_start();
    let (dir, tail) = match after.chars().next()? {
        q @ ('"' | '\'') => {
            let end = after[1..].find(q)? + 1;
            (&after[1..end], &after[end + 1..])
        }
        _ => {
            let end = after
                .find(|ch: char| ch.is_whitespace() || ch == ';' || ch == '&')
                .unwrap_or(after.len());
            (&after[..end], &after[end..])
        }
    };
    let tail = tail.trim_start();
    let rest = tail
        .strip_prefix("&&")
        .or_else(|| tail.strip_prefix(';'))?
        .trim();
    if dir.is_empty() || rest.is_empty() {
        return None;
    }
    Some((dir.to_owned(), rest.to_owned()))
}

/// `(head, root, rest)`: the full path split around the repo / worktree root segment (shown in
/// violet). `root` is empty when no root is found; the three always join back to the full path.
pub fn split_root(dir: &str, workspace: Option<&str>) -> (String, String, String) {
    let dir = if dir.len() > 1 {
        dir.trim_end_matches('/')
    } else {
        dir
    };
    let split = |start: usize, end: usize| {
        (
            dir[..start].to_owned(),
            dir[start..end].to_owned(),
            dir[end..].to_owned(),
        )
    };
    if let Some(ws) = workspace
        .map(|w| w.trim_end_matches('/'))
        .filter(|w| !w.is_empty())
    {
        if dir == ws || dir.starts_with(&format!("{ws}/")) {
            let start = ws.rfind('/').map_or(0, |i| i + 1);
            return split(start, ws.len());
        }
    }
    // Heuristic: the last segment that names a worktree.
    let mut pos = 0;
    let mut root: Option<(usize, usize)> = None;
    for seg in dir.split('/') {
        let end = pos + seg.len();
        if seg.starts_with("wt-") || seg.ends_with(".git") {
            root = Some((pos, end));
        }
        pos = end + 1;
    }
    if let Some((s, e)) = root {
        return split(s, e);
    }
    (dir.to_owned(), String::new(), String::new())
}

/// Where a call's directory shows.
#[derive(Clone, Debug, PartialEq)]
pub enum CwdShow {
    /// A line above the row (the first call in a new directory within a run, or a lone call).
    Above(String),
}

/// A shell call's cd directory, if it has one.
pub fn entry_cwd(item: &Value) -> Option<String> {
    if item.get("type").and_then(Value::as_str) != Some("tool_call") {
        return None;
    }
    let d = item.get("detail")?;
    let field = |k: &str| d.get(k).and_then(Value::as_str);
    let split = match field("type")? {
        "shell" => split_cd(field("command")?),
        "plain_text" if item.get("name").and_then(Value::as_str) == Some(TASK_NOTICE) => {
            split_cd(&notice(field("label")?).text)
        }
        _ => None,
    };
    split.map(|(dir, _)| dir)
}

/// Placement per row: `rows` are `(is_tool_call, cwd)` in order.
pub fn place(rows: &[(bool, Option<String>)]) -> Vec<Option<CwdShow>> {
    let mut out = vec![None; rows.len()];
    let mut i = 0;
    while i < rows.len() {
        if !rows[i].0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < rows.len() && rows[i].0 {
            i += 1;
        }
        let mut prev: Option<&String> = None;
        for k in (start..i).filter(|&k| rows[k].1.is_some()) {
            let c = rows[k].1.as_ref();
            if c != prev {
                out[k] = c.cloned().map(CwdShow::Above);
            }
            prev = c;
        }
    }
    out
}

/// Per-row directory placement for the visible rows, keyed by row uid.
#[derive(Clone, Copy)]
pub struct ToolCwd {
    pub map: Memo<HashMap<u64, CwdShow>>,
    pub workspace: Signal<Option<String>>,
}

pub fn provide(rows: Signal<Vec<Row>>, workspace: Signal<Option<String>>) {
    let map = Memo::new(move |_| {
        rows.with(|r| {
            let info: Vec<(u64, bool, Option<String>)> = r
                .iter()
                .map(|x| {
                    x.entry.with(|e| {
                        (
                            x.uid,
                            e.item.get("type").and_then(Value::as_str) == Some("tool_call"),
                            entry_cwd(&e.item),
                        )
                    })
                })
                .collect();
            let flat: Vec<_> = info.iter().map(|(_, t, c)| (*t, c.clone())).collect();
            info.iter()
                .zip(place(&flat))
                .filter_map(|((uid, _, _), p)| p.map(|p| (*uid, p)))
                .collect()
        })
    });
    provide_context(ToolCwd { map, workspace });
}

/// The directory as `root` (violet) + rest (faint).
#[component]
pub fn CwdPath(dir: String, workspace: Option<String>) -> impl IntoView {
    let (head, root, rest) = split_root(&dir, workspace.as_deref());
    view! {
        <span class="cwd-path t-mono" title=dir>
            <span class="cwd-rest">{head}</span>
            <span class="cwd-root">{root}</span>
            <span class="cwd-rest">{rest}</span>
        </span>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_cd_prefix() {
        assert_eq!(
            split_cd("cd /home/u/wt-x/apps/ui && cargo check"),
            Some(("/home/u/wt-x/apps/ui".into(), "cargo check".into()))
        );
        assert_eq!(
            split_cd("cd '/a b/c'; ls -la"),
            Some(("/a b/c".into(), "ls -la".into()))
        );
        assert_eq!(
            split_cd("cd \"/x\"&&git status && git log"),
            Some(("/x".into(), "git status && git log".into()))
        );
        assert_eq!(split_cd("cd /x"), None);
        assert_eq!(split_cd("cdx /x && y"), None);
        assert_eq!(split_cd("ls && cd /x && y"), None);
        assert_eq!(split_cd("cd /x || y"), None);
    }

    #[test]
    fn reads_background_notices() {
        let n = |l: &str| {
            let n = notice(l);
            (n.text, n.command, n.outcome)
        };
        assert_eq!(
            n("Background command \"cd /r &amp;&amp; echo \"a\" | tail\" completed (exit code 0)"),
            ("cd /r && echo \"a\" | tail".into(), true, None)
        );
        assert_eq!(
            n("Background command \"npm test\" failed with exit code 144"),
            ("npm test".into(), true, Some("exit 144".into()))
        );
        assert_eq!(
            n("Background command \"npm test\" was stopped"),
            ("npm test".into(), true, Some("stopped".into()))
        );
        assert_eq!(n("cd /r && ls"), ("cd /r && ls".into(), true, None));
        assert_eq!(
            n("Agent \"Fix\" finished"),
            ("Agent \"Fix\" finished".into(), false, None)
        );
    }

    #[test]
    fn background_notices_have_a_directory() {
        let item = |name: &str, label: &str| {
            serde_json::json!({
                "type": "tool_call", "name": name,
                "detail": { "type": "plain_text", "label": label },
            })
        };
        let wrapped = "Background command \"cd /r/wt-a && npm test\" completed (exit code 0)";
        assert_eq!(
            entry_cwd(&item(TASK_NOTICE, wrapped)),
            Some("/r/wt-a".into())
        );
        assert_eq!(
            entry_cwd(&item(TASK_NOTICE, "cd /tmp && ls")),
            Some("/tmp".into())
        );
        assert_eq!(entry_cwd(&item("other", "cd /tmp && ls")), None);
    }

    #[test]
    fn splits_full_path() {
        let w = "/home/u/.frogg/wt-p3-registry";
        let j = |p: (String, String, String)| (p.1.clone(), format!("{}{}{}", p.0, p.1, p.2));
        assert_eq!(
            split_root("/home/u/.frogg/wt-p3-registry/packages/server/src", Some(w)),
            (
                "/home/u/.frogg/".into(),
                "wt-p3-registry".into(),
                "/packages/server/src".into()
            )
        );
        assert_eq!(
            j(split_root("/home/u/x/wt-other/apps/", Some(w))),
            ("wt-other".into(), "/home/u/x/wt-other/apps".into())
        );
        assert_eq!(
            split_root("/home/u/projects/foo/src", None),
            ("/home/u/projects/foo/src".into(), "".into(), "".into())
        );
        assert_eq!(split_root("/tmp/x", None).0, "/tmp/x");
    }

    #[test]
    fn places_by_run() {
        let a = Some("/a".to_owned());
        let b = Some("/b".to_owned());
        let rows = vec![
            (false, None),
            (true, a.clone()), // lone in its run: still a line above
            (false, None),
            (true, a.clone()),
            (true, None),
            (true, a.clone()),
            (true, b.clone()),
            (true, a.clone()),
        ];
        let p = place(&rows);
        assert_eq!(p[1], Some(CwdShow::Above("/a".into())));
        assert_eq!(p[3], Some(CwdShow::Above("/a".into())));
        assert_eq!(p[4], None);
        assert_eq!(p[5], None);
        assert_eq!(p[6], Some(CwdShow::Above("/b".into())));
        assert_eq!(p[7], Some(CwdShow::Above("/a".into())));
    }
}
