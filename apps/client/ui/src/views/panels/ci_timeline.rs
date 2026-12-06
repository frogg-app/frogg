//! A CI run as a timeline (mockup `docs/plans/ci-timeline-inspector.html`): every job as a bar
//! against wall-clock with queued time hatched and running jobs projected to their estimate, matrix
//! variants folded under one row, and an inspector that slides in for the picked job.

use std::collections::HashSet;

use leptos::prelude::*;

use super::prs::{current_step, eta, secs, CiGlyph, Now};
use crate::components::{Ico, Icon};
use crate::state::ci::{dur, CiState, Job, Run};

/// `build (linux-x64)` → `build`; jobs without a matrix suffix are their own group.
fn group_key(name: &str) -> &str {
    match name.rfind(" (") {
        Some(i) if name.ends_with(')') => &name[..i],
        _ => name,
    }
}

/// Jobs grouped by matrix key, in order of first appearance.
pub(crate) fn groups(jobs: &[Job]) -> Vec<(String, Vec<Job>)> {
    let mut out: Vec<(String, Vec<Job>)> = Vec::new();
    for j in jobs {
        let k = group_key(&j.name);
        match out.iter_mut().find(|(g, _)| g == k) {
            Some((_, v)) => v.push(j.clone()),
            None => out.push((k.to_owned(), vec![j.clone()])),
        }
    }
    out
}

/// The worst state in a group: failure, then running, then queued, then done.
fn group_state(jobs: &[Job]) -> CiState {
    let s: Vec<CiState> = jobs.iter().map(|j| CiState::of(&j.status)).collect();
    [
        CiState::Fail,
        CiState::Run,
        CiState::Wait,
        CiState::Cancel,
        CiState::Ok,
    ]
    .into_iter()
    .find(|w| s.contains(w))
    .unwrap_or(CiState::Skip)
}

fn ms(iso: Option<&str>) -> Option<f64> {
    let v = js_sys::Date::parse(iso?);
    v.is_finite().then_some(v)
}

/// One job's spans on the clock (ms): queued from, running from, ended (or now), projected end.
#[derive(Clone, Copy)]
struct Span {
    wait: Option<(f64, f64)>,
    run: Option<(f64, f64)>,
    proj: Option<(f64, f64)>,
}

fn span(job: &Job, t0: f64, now: f64) -> Span {
    let st = CiState::of(&job.status);
    let start = ms(job.started_at.as_deref());
    let end = ms(job.completed_at.as_deref()).unwrap_or(now);
    match (st, start) {
        (CiState::Wait, _) | (_, None) if !st.done() => Span {
            wait: Some((t0, now)),
            run: None,
            proj: None,
        },
        (_, Some(s)) => {
            let left = (st == CiState::Run)
                .then(|| eta(Some((now - s) / 1000.0), job.progress))
                .flatten();
            Span {
                wait: None,
                run: Some((s, end.max(s))),
                proj: left.map(|l| (now, now + l * 1000.0)),
            }
        }
        _ => Span {
            wait: None,
            run: None,
            proj: None,
        },
    }
}

fn job_secs(j: &Job, now: f64) -> Option<f64> {
    secs(j.started_at.as_deref(), j.completed_at.as_deref(), now)
}

/// The run's clock: where it starts, the furthest point any bar (or projection) reaches.
fn clock(run: &Run, now: f64) -> (f64, f64) {
    let starts = run.jobs.iter().filter_map(|j| ms(j.started_at.as_deref()));
    let t0 = ms(run.started_at.as_deref())
        .into_iter()
        .chain(starts)
        .fold(f64::INFINITY, f64::min);
    let t0 = if t0.is_finite() { t0 } else { now };
    let live = run.completed_at.is_none();
    let t1 = run
        .jobs
        .iter()
        .flat_map(|j| {
            let s = span(j, t0, now);
            [s.run.map(|r| r.1), s.proj.map(|p| p.1), s.wait.map(|w| w.1)]
        })
        .flatten()
        .chain(live.then_some(now))
        .chain(ms(run.completed_at.as_deref()))
        .fold(t0 + 60_000.0, f64::max);
    (t0, t1)
}

/// Five evenly spaced axis ticks in whole minutes where the run is long enough.
fn ticks(len_s: f64) -> Vec<f64> {
    (0..5).map(|i| len_s * i as f64 / 4.0).collect()
}

fn tick_label(s: f64) -> String {
    if s < 90.0 {
        format!("{}s", s.round())
    } else {
        format!("{}m", (s / 60.0).round())
    }
}

#[derive(Clone, Copy)]
struct Scale {
    t0: f64,
    len: f64,
}

impl Scale {
    fn pct(self, t: f64) -> f64 {
        ((t - self.t0) / self.len * 100.0).clamp(0.0, 100.0)
    }
    fn seg(self, (a, b): (f64, f64), class: &str) -> impl IntoView {
        let l = self.pct(a);
        let w = (self.pct(b) - l).max(0.35);
        view! { <span class=format!("ci-seg {class}") style=format!("left:{l:.3}%;width:{w:.3}%")></span> }
    }
}

/// The job (or group) whose bar ends last: what the run is waiting on.
fn gating(run: &Run, t0: f64, now: f64) -> Option<String> {
    if run.completed_at.is_some() {
        return None;
    }
    run.jobs
        .iter()
        .filter(|j| !CiState::of(&j.status).done())
        .max_by(|a, b| {
            let end = |j: &Job| {
                let s = span(j, t0, now);
                s.proj.or(s.run).or(s.wait).map(|x| x.1).unwrap_or(now)
            };
            end(a).total_cmp(&end(b))
        })
        .map(|j| j.id.clone())
}

fn bars(job: &Job, sc: Scale, now: f64, gate: bool) -> impl IntoView {
    let st = CiState::of(&job.status);
    let s = span(job, sc.t0, now);
    let c = if gate { " gate" } else { "" };
    view! {
        {s.wait.map(|w| sc.seg(w, "wait"))}
        {s.run.map(|r| sc.seg(r, &format!("{}{c}", st.class())))}
        {s.proj.map(|p| sc.seg(p, &format!("proj{c}")))}
    }
}

fn job_dur(j: &Job, now: f64) -> String {
    match CiState::of(&j.status) {
        CiState::Skip => "skipped".into(),
        CiState::Wait => "queued".into(),
        _ => job_secs(j, now).map(dur).unwrap_or_default(),
    }
}

/// The timeline with its inspector. `pick` holds the inspected job; none hides the inspector.
#[component]
pub fn CiTimeline(
    run: Memo<Option<Run>>,
    now: Now,
    pick: RwSignal<Option<String>>,
    open: RwSignal<HashSet<String>>,
) -> impl IntoView {
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && pick.get_untracked().is_some() {
            pick.set(None);
        }
    });
    on_cleanup(move || handle.remove());

    let rows = move || {
        let Some(run) = run.get() else {
            return ().into_any();
        };
        let now = now.0.get();
        let (t0, t1) = clock(&run, now);
        let sc = Scale { t0, len: t1 - t0 };
        let gate = gating(&run, t0, now);
        let sel = pick.get();
        let now_pct = sc.pct(now);
        let live = run.completed_at.is_none();
        let now_line = move || {
            live.then(|| view! { <span class="ci-now" style=format!("left:{now_pct:.3}%")></span> })
        };
        let gate_r = gate.clone();
        let row = move |j: Job, sub: bool| {
            let st = CiState::of(&j.status);
            let id = j.id.clone();
            let on = sel.as_ref() == Some(&j.id);
            let g = gate_r.as_ref() == Some(&j.id);
            let label = if sub {
                j.name
                    .rsplit_once(" (")
                    .map(|(_, v)| v.trim_end_matches(')').to_owned())
                    .unwrap_or(j.name.clone())
            } else {
                j.name.clone()
            };
            view! {
                <div class="ci-row" class:sub=sub class:on=on role="button"
                    on:click=move |_| pick.update(|p| *p = if p.as_ref() == Some(&id) { None } else { Some(id.clone()) })>
                    <div class="ci-nm">
                        <span class="ci-caret"></span>
                        <CiGlyph state=st />
                        <span class="ci-n" class:faint=matches!(st, CiState::Skip | CiState::Wait | CiState::Cancel)>{label}</span>
                        <span class="t-mono pn-small faint ci-d">{job_dur(&j, now)}</span>
                    </div>
                    <div class="ci-tl">{bars(&j, sc, now, g)}{now_line()}</div>
                </div>
            }
            .into_any()
        };
        let axis = ticks(sc.len / 1000.0)
            .into_iter()
            .map(|s| view! { <span>{tick_label(s)}</span> })
            .collect_view();
        let body = groups(&run.jobs)
            .into_iter()
            .map(|(key, jobs)| {
                if jobs.len() == 1 {
                    return row(jobs.into_iter().next().unwrap(), false);
                }
                let st = group_state(&jobs);
                let done = jobs.iter().filter(|j| CiState::of(&j.status).done()).count();
                let expanded = open.with(|o| o.contains(&key));
                let g = jobs.iter().any(|j| gate.as_ref() == Some(&j.id));
                let k2 = key.clone();
                let head = view! {
                    <div class="ci-row group" role="button"
                        on:click=move |_| open.update(|o| if !o.remove(&k2) { o.insert(k2.clone()); })>
                        <div class="ci-nm">
                            <span class="ci-caret">{if expanded { "▾" } else { "▸" }}</span>
                            <CiGlyph state=st />
                            <span class="ci-n">{key.clone()}</span>
                            <span class="t-mono pn-small faint ci-d">{format!("{done}/{}", jobs.len())}</span>
                        </div>
                        <div class="ci-tl">
                            {jobs.iter().map(|j| bars(j, sc, now, g)).collect_view()}
                            {now_line()}
                        </div>
                    </div>
                };
                let kids = expanded.then(|| jobs.into_iter().map(|j| row(j, true)).collect_view());
                view! { {head}{kids} }.into_any()
            })
            .collect_view();
        view! {
            <div class="ci-axis t-mono pn-small faint"><span class="ci-axis-pad"></span><div>{axis}</div></div>
            {body}
        }
        .into_any()
    };

    let inspector = move || {
        let id = pick.get()?;
        let run = run.get()?;
        let job = run.jobs.iter().find(|j| j.id == id)?.clone();
        Some(view! { <Inspector job=job run=run now=now pick=pick /> })
    };

    view! {
        <div class="ci-body" class:open=move || pick.with(|p| p.is_some())>
            <div class="ci-gantt">
                {rows}
                <div class="ci-legend t-mono pn-small faint">
                    <span><i class="ci-key wait"></i>"queued"</span>
                    <span><i class="ci-key proj"></i>"projected"</span>
                    <span><i class="ci-key now"></i>"now"</span>
                    <span><i class="ci-key gate"></i>"holding the run"</span>
                </div>
            </div>
            <aside class="ci-inspector">{inspector}</aside>
        </div>
    }
}

/// Run totals for the header strip: elapsed, job counts by state, summed runner time.
#[component]
pub fn CiStats(run: Memo<Option<Run>>, now: Now) -> impl IntoView {
    move || {
        let run = run.get()?;
        let now = now.0.get();
        let count = |w: CiState| {
            run.jobs
                .iter()
                .filter(|j| CiState::of(&j.status) == w)
                .count()
        };
        let runner: f64 = run.jobs.iter().filter_map(|j| job_secs(j, now)).sum();
        let elapsed = secs(run.started_at.as_deref(), run.completed_at.as_deref(), now);
        let (_, t1) = clock(&run, now);
        let left = (run.completed_at.is_none() && t1 > now + 1000.0).then(|| (t1 - now) / 1000.0);
        let stat = |k: &'static str, v: AnyView| view! { <div class="ci-stat"><span class="t-label">{k}</span><b>{v}</b></div> };
        Some(view! {
            <div class="ci-stats">
                {stat("Elapsed", elapsed.map(dur).unwrap_or_default().into_any())}
                {left.map(|l| stat("ETA", view! { <span class="run">{format!("~{}", dur(l))}</span> }.into_any()))}
                {stat("Jobs", view! {
                    {format!("{}/{} ", run.jobs.iter().filter(|j| CiState::of(&j.status).done()).count(), run.jobs.len())}
                    {[(CiState::Ok, "✓"), (CiState::Fail, "✕"), (CiState::Run, "●"), (CiState::Wait, "○"), (CiState::Skip, "⊘")]
                        .into_iter()
                        .filter_map(|(s, g)| { let n = count(s); (n > 0).then(|| view! { <span class=format!("t-mono pn-small {}", s.class())>{format!("{g}{n} ")}</span> }) })
                        .collect_view()}
                }.into_any())}
                {stat("Runner time", dur(runner).into_any())}
            </div>
        })
    }
}

#[component]
fn Inspector(job: Job, run: Run, now: Now, pick: RwSignal<Option<String>>) -> impl IntoView {
    let st = CiState::of(&job.status);
    let t0 = clock(&run, now.0.get_untracked()).0;
    let key = group_key(&job.name).to_owned();
    let siblings: Vec<Job> = run
        .jobs
        .iter()
        .filter(|j| group_key(&j.name) == key)
        .cloned()
        .collect();
    let step = current_step(&job);
    let url = job.url.clone();
    let runner = job.runner.as_ref().map(|r| {
        let mut s = r.name.clone();
        if !r.labels.is_empty() {
            s = format!("{s} · {}", r.labels.join(", "));
        }
        if r.hosted {
            s.push_str(" · hosted");
        }
        s
    });
    let started = ms(job.started_at.as_deref()).map(|s| format!("+{}", dur((s - t0) / 1000.0)));
    let j2 = job.clone();
    let j3 = job.clone();
    let kv = move |k: &'static str, v: Option<String>| {
        v.map(|v| view! { <span>{k}</span><span>{v}</span> })
    };
    view! {
        <div class="ci-insp">
            <div class="ci-insp-head">
                <CiGlyph state=st />
                <span class="t-display ci-insp-title">{job.name.clone()}</span>
                <span class="t-mono pn-small faint">{move || job_dur(&j2, now.0.get())}</span>
                <button class="icon-btn" aria-label="Close inspector" on:click=move |_| pick.set(None)>
                    <Icon ico=Ico::X size=14.0 />
                </button>
            </div>
            <div class="ci-kv t-mono pn-small">
                {kv("runner", runner)}
                {kv("started", started)}
                {move || {
                    let n = now.0.get();
                    let left = (st == CiState::Run)
                        .then(|| eta(job_secs(&j3, n), j3.progress))
                        .flatten();
                    kv("eta", left.map(|l| format!("~{} left", dur(l))))
                }}
                {kv("attempt", job.attempt.map(|a| format!("{a}")))}
                {kv("progress", job.progress.filter(|_| st == CiState::Run).map(|p| format!("{}%", (p * 100.0).round())))}
            </div>
            {(siblings.len() > 1).then(|| view! {
                <div>
                    <span class="t-label">"matrix"</span>
                    <div class="ci-chips">
                        {siblings.into_iter().map(|s| {
                            let sid = s.id.clone();
                            let on = s.id == job.id;
                            let label = s.name.rsplit_once(" (").map(|(_, v)| v.trim_end_matches(')').to_owned()).unwrap_or(s.name.clone());
                            view! {
                                <button class="ci-chip" class:on=on on:click=move |_| pick.set(Some(sid.clone()))>
                                    <CiGlyph state=CiState::of(&s.status) />{label}
                                </button>
                            }
                        }).collect_view()}
                    </div>
                </div>
            })}
            <div>
                <span class="t-label">{format!("steps{}", step.as_ref().map(|(n, of, _)| format!(" · {n}/{of}")).unwrap_or_default())}</span>
                <div class="ci-steps">
                    {if job.steps.is_empty() {
                        view! { <span class="pn-muted pn-small">{match st { CiState::Skip => "Skipped", CiState::Wait => "Not started", _ => "No steps reported" }}</span> }.into_any()
                    } else {
                        job.steps.iter().enumerate().map(|(i, s)| {
                            let ss = CiState::of(&s.status);
                            view! {
                                <div class="ci-step" class:cur=ss == CiState::Run || ss == CiState::Fail>
                                    <span class="t-mono pn-small faint pn-step-n">{i + 1}</span>
                                    <CiGlyph state=ss />
                                    <span class="pn-line-text">{s.name.clone()}</span>
                                </div>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            </div>
            {url.map(|u| view! {
                <div class="ci-insp-actions">
                    <button class="ci-chip" on:click=move |_| crate::native::open_external(&u)>
                        <Icon ico=Ico::ExternalLink size=12.0 />"Open log on forge"
                    </button>
                </div>
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(name: &str) -> Job {
        Job {
            id: name.into(),
            name: name.into(),
            status: "success".into(),
            progress: None,
            started_at: None,
            completed_at: None,
            url: None,
            steps: vec![],
            attempt: None,
            runner: None,
        }
    }

    #[test]
    fn matrix_groups_fold() {
        let js = [
            job("plan"),
            job("bundle (linux)"),
            job("check"),
            job("bundle (mac)"),
            job("a (b) c"),
        ];
        let g = groups(&js);
        let keys: Vec<_> = g.iter().map(|(k, v)| (k.as_str(), v.len())).collect();
        assert_eq!(
            keys,
            [("plan", 1), ("bundle", 2), ("check", 1), ("a (b) c", 1)]
        );
    }

    #[test]
    fn worst_state_wins() {
        let mut a = job("x (1)");
        let mut b = job("x (2)");
        b.status = "in_progress".into();
        assert_eq!(group_state(&[a.clone(), b.clone()]), CiState::Run);
        a.status = "failure".into();
        assert_eq!(group_state(&[a, b]), CiState::Fail);
    }
}
