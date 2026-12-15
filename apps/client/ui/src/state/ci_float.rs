//! Floating CI job cards (ui-next `ci/floating.ts`, `ci/face.ts`): the daemon watches the
//! checkout's own CI runs and pushes `checkout.ci.watched_runs.update`; this holds that set per
//! cwd, which cards the user closed and where they dragged them. Pure card text lives here too.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use frogg_client_core::Event;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::json;

use super::ci::{dur, CiState, Run};
use super::config;

pub fn is_run_active(run: &Run) -> bool {
    !CiState::of(&run.status).done()
}

/// Cards to draw: every watched run the user has not closed.
pub fn visible_runs(runs: &[Run], dismissed: &HashSet<String>) -> Vec<Run> {
    runs.iter()
        .filter(|r| !dismissed.contains(&r.id))
        .cloned()
        .collect()
}

/// Whether the ⋯ menu offers "Show floating CI jobs": a run still going whose card was closed.
pub fn has_hidden_active(runs: &[Run], dismissed: &HashSet<String>) -> bool {
    runs.iter()
        .any(|r| dismissed.contains(&r.id) && is_run_active(r))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Run,
    Ok,
    Fail,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CardFace {
    pub title: String,
    pub sub: String,
    pub tone: Tone,
    /// 0..1 for the ring; finished runs read as a closed ring.
    pub progress: f64,
    /// Percent label, only while running.
    pub pct: Option<String>,
}

/// What a card shows: `Release · b623de07` over `7/12 jobs · 6m` or `android failed`.
/// `elapsed` is seconds since the run started; `took` its full duration once finished.
pub fn card_face(run: &Run, elapsed: Option<f64>, took: Option<f64>) -> CardFace {
    let st = CiState::of(&run.status);
    let sha = run.head_sha.as_ref().or(run.sha.as_ref());
    let reference = match (sha, run.number) {
        (Some(s), _) => s.chars().take(8).collect(),
        (None, Some(n)) => format!("#{n}"),
        _ => String::new(),
    };
    let title = if reference.is_empty() {
        run.pipeline.clone()
    } else {
        format!("{} · {reference}", run.pipeline)
    };
    let total = run.jobs.len();
    let done = run
        .jobs
        .iter()
        .filter(|j| CiState::of(&j.status).done())
        .count();
    if !st.done() {
        let progress = run.progress().clamp(0.0, 1.0);
        let mut parts = vec![if total > 0 {
            format!("{done}/{total} jobs")
        } else if st == CiState::Wait {
            "queued".into()
        } else {
            "running".into()
        }];
        if let Some(e) = elapsed {
            parts.push(dur(e).split(' ').next().unwrap_or_default().to_owned());
        }
        return CardFace {
            title,
            sub: parts.join(" · "),
            tone: Tone::Run,
            progress,
            pct: Some(format!("{}%", (progress * 100.0).round())),
        };
    }
    let (sub, tone) = match st {
        CiState::Fail => {
            let failed: Vec<_> = run
                .jobs
                .iter()
                .filter(|j| CiState::of(&j.status) == CiState::Fail)
                .collect();
            let sub = match failed.len() {
                0 => "failed".into(),
                1 => format!("{} failed", failed[0].name),
                n => format!("{n} jobs failed"),
            };
            (sub, Tone::Fail)
        }
        CiState::Cancel => ("cancelled".into(), Tone::Cancel),
        _ => (
            took.map(|t| format!("passed · {}", dur(t)))
                .unwrap_or_else(|| "passed".into()),
            Tone::Ok,
        ),
    };
    CardFace {
        title,
        sub,
        tone,
        progress: 1.0,
        pct: None,
    }
}

/// One job row in a card's expanded details.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailJob {
    pub name: String,
    pub state: CiState,
    /// Failing step for a failed job, current step for a running one.
    pub step: Option<String>,
    /// Seconds the job has run (or took).
    pub secs: Option<f64>,
    pub url: Option<String>,
}

/// A card's expanded details: failed jobs first, then running (slowest first), then queued;
/// passed and skipped jobs fold into a count.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Detail {
    pub failed: Vec<DetailJob>,
    pub running: Vec<DetailJob>,
    pub queued: Vec<DetailJob>,
    pub passed: usize,
}

/// `secs(started, completed)` gives a job's seconds; injected so tests need no clock.
pub fn card_detail(run: &Run, secs: impl Fn(Option<&str>, Option<&str>) -> Option<f64>) -> Detail {
    let mut d = Detail::default();
    for j in &run.jobs {
        let state = CiState::of(&j.status);
        let step = |want: fn(CiState) -> bool| {
            j.steps
                .iter()
                .find(|s| want(CiState::of(&s.status)))
                .map(|s| s.name.clone())
        };
        let row = |step| DetailJob {
            name: j.name.clone(),
            state,
            step,
            secs: secs(j.started_at.as_deref(), j.completed_at.as_deref()),
            url: j.url.clone(),
        };
        match state {
            CiState::Fail => d.failed.push(row(step(|s| s == CiState::Fail))),
            CiState::Run => d.running.push(row(step(|s| s == CiState::Run))),
            CiState::Wait => d.queued.push(row(None)),
            _ => d.passed += 1,
        }
    }
    d.running
        .sort_by(|a, b| b.secs.unwrap_or(0.0).total_cmp(&a.secs.unwrap_or(0.0)));
    d
}

#[derive(Clone, Copy)]
pub struct FloatingCi {
    /// Watched runs per cwd: active ones plus ones that finished in the last few minutes.
    pub runs: RwSignal<HashMap<String, Vec<Run>>>,
    /// Run ids whose card the user closed. A rerun keeps its id, so it stays closed too.
    pub dismissed: RwSignal<HashSet<String>>,
    /// Drag offset per run id, from the card's resting slot.
    pub offset: RwSignal<HashMap<String, (f64, f64)>>,
    /// Run ids whose card is expanded to show its jobs.
    pub expanded: RwSignal<HashSet<String>>,
}

thread_local! {
    static STORE: Cell<Option<FloatingCi>> = const { Cell::new(None) };
    /// (host id, listener id) of the push listener.
    static LISTENER: RefCell<Option<(String, u64)>> = const { RefCell::new(None) };
}

pub fn store() -> FloatingCi {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    // The store lives for the whole app: keep its root owner alive, or dropping it disposes the
    // signals and the next read panics.
    let owner = crate::state::app_root();
    let s = owner.with(|| FloatingCi {
        runs: RwSignal::new(HashMap::new()),
        dismissed: RwSignal::new(HashSet::new()),
        offset: RwSignal::new(HashMap::new()),
        expanded: RwSignal::new(HashSet::new()),
    });
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

impl FloatingCi {
    pub fn runs_for(self, cwd: &str) -> Vec<Run> {
        self.runs.with(|m| m.get(cwd).cloned().unwrap_or_default())
    }

    pub fn set_runs(self, cwd: String, runs: Vec<Run>) {
        self.runs.update(|m| {
            m.insert(cwd, runs);
        });
    }

    pub fn dismiss(self, id: &str) {
        self.dismissed.update(|d| {
            d.insert(id.to_owned());
        });
    }

    pub fn toggle_expanded(self, id: &str) {
        self.expanded.update(|e| {
            if !e.remove(id) {
                e.insert(id.to_owned());
            }
        });
    }

    pub fn moved(self, id: &str, x: f64, y: f64) {
        self.offset.update(|o| {
            o.insert(id.to_owned(), (x, y));
        });
    }

    /// Brings back every dismissed card for `cwd`, at its resting slot.
    pub fn show(self, cwd: &str) {
        let ids: Vec<String> = self.runs_for(cwd).into_iter().map(|r| r.id).collect();
        self.dismissed.update(|d| {
            ids.iter().for_each(|i| {
                d.remove(i);
            })
        });
        self.offset.update(|o| {
            ids.iter().for_each(|i| {
                o.remove(i);
            })
        });
    }

    pub fn hidden_active(self, cwd: &str) -> bool {
        let runs = self.runs_for(cwd);
        self.dismissed.with(|d| has_hidden_active(&runs, d))
    }
}

fn parse_runs(v: &serde_json::Value) -> Vec<Run> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| serde_json::from_value(r.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Watches `cwd`'s CI runs on the active host; returns an unwatch closure. Hosts without
/// `ciRunWatch` get no cards; nothing falls back to polling.
pub fn watch(cwd: String) -> Option<impl FnOnce()> {
    if config::feature_untracked("ciRunWatch") != Some(true) {
        return None;
    }
    let app = super::get();
    let client = app.conn.client()?;
    let host = app.hosts.active_id.get_untracked()?;
    let has = LISTENER.with(|l| l.borrow().as_ref().is_some_and(|(h, _)| *h == host));
    if !has {
        if let Some((_, old)) = LISTENER.with(|l| l.borrow_mut().take()) {
            client.unsubscribe(old);
        }
        let id = client.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind != "checkout.ci.watched_runs.update" {
                return;
            }
            #[derive(Deserialize)]
            struct P {
                cwd: String,
                #[serde(default)]
                runs: serde_json::Value,
            }
            let Ok(p) = f.payload::<P>() else { return };
            store().set_runs(p.cwd, parse_runs(&p.runs));
        });
        LISTENER.with(|l| *l.borrow_mut() = Some((host, id)));
    }
    let c = client.clone();
    let cwd2 = cwd.clone();
    let live = std::rc::Rc::new(Cell::new(true));
    let live2 = live.clone();
    spawn_local(async move {
        let Ok(v) = config::ns(&c, "checkout.ci.watch_runs.request", json!({ "cwd": cwd2 })).await
        else {
            return;
        };
        // An update can beat the response; only seed from it when it carries something.
        let runs = parse_runs(&v["runs"]);
        if live2.get() && !runs.is_empty() {
            store().set_runs(cwd2, runs);
        }
    });
    Some(move || {
        live.set(false);
        spawn_local(async move {
            let _ = config::ns(
                &client,
                "checkout.ci.unwatch_runs.request",
                json!({ "cwd": cwd }),
            )
            .await;
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(status: &str, jobs: &[(&str, &str)]) -> Run {
        serde_json::from_value(json!({
            "id": "r1", "provider": "github", "pipeline": "Release", "status": status,
            "headSha": "b623de07aa", "number": 12,
            "jobs": jobs.iter().enumerate().map(|(i, (n, s))| json!({"id": i.to_string(), "name": n, "status": s})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn running_face() {
        let f = card_face(
            &run("in_progress", &[("a", "success"), ("b", "in_progress")]),
            Some(370.0),
            None,
        );
        assert_eq!(f.title, "Release · b623de07");
        assert_eq!(f.sub, "1/2 jobs · 6m");
        assert_eq!(f.tone, Tone::Run);
        assert_eq!(f.pct.as_deref(), Some("50%"));
    }

    #[test]
    fn finished_faces() {
        let f = card_face(
            &run("failure", &[("android", "failure"), ("b", "success")]),
            None,
            None,
        );
        assert_eq!((f.sub.as_str(), f.tone), ("android failed", Tone::Fail));
        let f = card_face(&run("success", &[]), None, Some(182.0));
        assert_eq!(f.sub, "passed · 3m 02s");
        assert_eq!(f.progress, 1.0);
        let f = card_face(&run("cancelled", &[]), None, None);
        assert_eq!(f.tone, Tone::Cancel);
    }

    #[test]
    fn hidden_active_only_counts_running() {
        let mut d = HashSet::new();
        d.insert("r1".to_owned());
        assert!(has_hidden_active(&[run("queued", &[])], &d));
        assert!(!has_hidden_active(&[run("success", &[])], &d));
        assert!(visible_runs(&[run("queued", &[])], &d).is_empty());
    }

    #[test]
    fn detail_orders_jobs() {
        let mut r = run(
            "in_progress",
            &[
                ("a", "success"),
                ("slow", "in_progress"),
                ("fast", "in_progress"),
                ("q", "queued"),
                ("x", "failure"),
                ("s", "skipped"),
            ],
        );
        r.jobs[1].started_at = Some("100".into());
        r.jobs[2].started_at = Some("10".into());
        r.jobs[4].steps = serde_json::from_value(json!([{"name": "setup", "status": "success"}, {"name": "Gradle assemble", "status": "failure"}])).unwrap();
        let d = card_detail(&r, |a, _| a.and_then(|v| v.parse().ok()));
        assert_eq!(d.passed, 2);
        assert_eq!(d.failed[0].step.as_deref(), Some("Gradle assemble"));
        assert_eq!(
            d.running
                .iter()
                .map(|j| j.name.as_str())
                .collect::<Vec<_>>(),
            ["slow", "fast"]
        );
        assert_eq!(d.queued[0].name, "q");
    }
}
