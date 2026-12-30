//! The composer's mic (classic `components/dictation-controls.tsx`): records with the device
//! microphone, streams 16 kHz PCM to the host's dictation backend (`dictation_stream_*`) and
//! splices the transcript into the draft (and sends it, with the pref `dictationAutoSend`).
//! Shown only when the host offers dictation (`capabilities.voice.dictation`) and the device
//! pref `dictation` is on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::toast_err;
use crate::components::{Ico, Icon};
use crate::native::mic::Mic;
use crate::state::dictation::{self as dict, Chunker, Ev, Phase};
use crate::state::Conn;

/// How long to wait for a transcript once recording stops, when the host names no timeout.
const FINAL_TIMEOUT: Duration = Duration::from_secs(90);

struct Run {
    id: String,
    client: DaemonClient,
    mic: Option<Mic>,
    sub: u64,
    /// Chunks sent so far (the next seq).
    sent: Rc<Cell<u64>>,
    chunker: Rc<RefCell<Option<Chunker>>>,
    timer: Option<TimeoutHandle>,
}

impl Run {
    fn end(mut self, cancel: bool) {
        if let Some(m) = self.mic.take() {
            m.stop();
        }
        if let Some(t) = self.timer.take() {
            t.clear();
        }
        self.client.unsubscribe(self.sub);
        if cancel {
            let _ = self.client.dictation_cancel(&self.id);
        }
    }
}

/// Whether the mic shows, with the reason it is unavailable otherwise. Reactive.
fn gate() -> Result<(), String> {
    let app = crate::state::get();
    if !app.prefs.flag("dictation") {
        return Err("Dictation is off in Settings".into());
    }
    if app.conn.active_link().conn != Conn::Online {
        return Err("Not connected".into());
    }
    let info = app.conn.client().and_then(|c| c.server_info());
    match info {
        Some(i) => dict::host_capability(&i.raw),
        None => Err("Not connected".into()),
    }
}

fn new_id() -> String {
    format!(
        "dict-{:x}-{:x}",
        js_sys::Date::now() as u64,
        (js_sys::Math::random() * 1e9) as u64
    )
}

#[component]
pub fn Dictation(
    text: RwSignal<String>,
    /// Sends the draft once a transcript lands, when the pref `dictationAutoSend` is on.
    on_auto_send: Callback<()>,
) -> impl IntoView {
    let auto_send = move || crate::state::get().prefs.flag("dictationAutoSend");
    let phase = RwSignal::new(Phase::Idle);
    let partial = RwSignal::new(String::new());
    let secs = RwSignal::new(0u32);
    let run: StoredValue<Option<Run>, LocalStorage> = StoredValue::new_local(None);

    let fire = move |ev: Ev| phase.update(|p| *p = p.step(ev));
    let finish_run = move |cancel: bool| {
        if let Some(r) = run.try_update_value(Option::take).flatten() {
            r.end(cancel);
        }
        partial.set(String::new());
    };
    let fail = move |msg: String| {
        finish_run(true);
        if msg == crate::native::mic::DENIED && crate::native::mic::can_open_settings() {
            use crate::shell::toast::{Toast, ToastKind};
            crate::state::get().toasts.push(
                Toast::new(ToastKind::Error, "Dictation")
                    .detail(msg.clone())
                    .sticky()
                    .action("Allow microphone", || {
                        spawn_local(async {
                            crate::native::mic::open_settings().await;
                        })
                    }),
            );
        } else {
            toast_err("Dictation", &msg);
        }
        fire(Ev::Error(msg));
    };

    let start = move || {
        if let Err(e) = untrack(gate) {
            toast_err("Dictation", e);
            return;
        }
        let Some(client) = crate::state::get().conn.client() else {
            return;
        };
        fire(Ev::Start);
        secs.set(0);
        let id = new_id();
        let id2 = id.clone();
        let sub = client.subscribe(move |event| {
            let Event::Session(f) = event else { return };
            if !f.kind.starts_with("dictation_stream_") {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            if p["dictationId"].as_str() != Some(id2.as_str()) {
                return;
            }
            match f.kind.as_str() {
                "dictation_stream_partial" => {
                    let _ = partial.try_set(p["text"].as_str().unwrap_or_default().to_owned());
                }
                "dictation_stream_final" => {
                    let t = p["text"].as_str().unwrap_or_default().to_owned();
                    text.update(|d| *d = dict::insert(d, &t));
                    finish_run(false);
                    fire(Ev::Final);
                    // Last: sending can unmount the composer. Silence sends nothing.
                    if !t.trim().is_empty() && untrack(auto_send) {
                        on_auto_send.run(());
                    }
                }
                "dictation_stream_error" => fail(dict::error_text(&p)),
                _ => {}
            }
        });
        let sent = Rc::new(Cell::new(0u64));
        let chunker = Rc::new(RefCell::new(None::<Chunker>));
        run.set_value(Some(Run {
            id: id.clone(),
            client: client.clone(),
            mic: None,
            sub,
            sent: sent.clone(),
            chunker: chunker.clone(),
            timer: None,
        }));
        spawn_local(async move {
            let (c2, id3, sent2, chunker2) =
                (client.clone(), id.clone(), sent.clone(), chunker.clone());
            let mic = Mic::start(move |block| {
                let chunks = match chunker2.borrow_mut().as_mut() {
                    Some(c) => c.push(block),
                    None => return,
                };
                for audio in chunks {
                    let _ = c2.dictation_chunk(&id3, sent2.get(), &audio, dict::FORMAT);
                    sent2.set(sent2.get() + 1);
                }
            })
            .await;
            // Cancelled (or superseded) while the permission prompt was up.
            let current = run.with_value(|r| r.as_ref().map(|r| r.id == id)) == Some(true);
            match mic {
                Ok(m) if current => {
                    *chunker.borrow_mut() = Some(Chunker::new(m.rate));
                    if let Err(e) = client.dictation_start(&id, dict::FORMAT) {
                        m.stop();
                        fail(e.to_string());
                        return;
                    }
                    run.update_value(|r| {
                        if let Some(r) = r {
                            r.mic = Some(m);
                        }
                    });
                    fire(Ev::MicReady);
                }
                Ok(m) => m.stop(),
                Err(e) if current => fail(e),
                Err(_) => {}
            }
        });
    };

    let stop = move || {
        if phase.get_untracked() != Phase::Recording {
            return;
        }
        let Some((client, id, last)) = run
            .try_update_value(|r| {
                let r = r.as_mut()?;
                if let Some(m) = r.mic.take() {
                    m.stop();
                }
                let tail = r.chunker.borrow_mut().as_mut().and_then(Chunker::flush);
                if let Some(audio) = tail {
                    let _ = r
                        .client
                        .dictation_chunk(&r.id, r.sent.get(), &audio, dict::FORMAT);
                    r.sent.set(r.sent.get() + 1);
                }
                Some((r.client.clone(), r.id.clone(), r.sent.get()))
            })
            .flatten()
        else {
            return;
        };
        if last == 0 {
            // Nothing was heard: drop the stream quietly.
            finish_run(true);
            fire(Ev::Cancel);
            return;
        }
        if let Err(e) = client.dictation_finish(&id, last - 1) {
            fail(e.to_string());
            return;
        }
        fire(Ev::Stop);
        let timer = set_timeout_with_handle(
            move || {
                if phase.try_get_untracked() == Some(Phase::Transcribing) {
                    fail("The host took too long to transcribe".into());
                }
            },
            FINAL_TIMEOUT,
        )
        .ok();
        run.update_value(|r| {
            if let Some(r) = r {
                r.timer = timer;
            }
        });
    };

    let cancel = move || {
        finish_run(true);
        fire(Ev::Cancel);
    };

    // Recording clock.
    if let Ok(h) = set_interval_with_handle(
        move || {
            if phase.get_untracked() == Phase::Recording {
                secs.update(|s| *s += 1);
            }
        },
        Duration::from_secs(1),
    ) {
        on_cleanup(move || h.clear());
    }
    // Leaving the session (or the host dropping) ends the recording.
    on_cleanup(move || {
        if let Some(r) = run.try_update_value(Option::take).flatten() {
            r.end(true);
        }
    });
    Effect::new(move |_| {
        if gate().is_err() && phase.get_untracked().busy() {
            cancel();
        }
    });

    let clock = move || {
        let s = secs.get();
        format!("{}:{:02}", s / 60, s % 60)
    };

    move || {
        if gate().is_err() {
            return ().into_any();
        }
        match phase.get() {
            Phase::Idle | Phase::Failed(_) => view! {
                <button
                    class="icon-btn dict-mic"
                    aria-label="Dictate"
                    title=move || if auto_send() {
                        "Dictate: speak, then confirm to send"
                    } else {
                        "Dictate: speak, then confirm to insert the text"
                    }
                    on:click=move |_| start()
                >
                    <Icon ico=Ico::Mic size=15.0 />
                </button>
            }
            .into_any(),
            p => {
                let recording = p == Phase::Recording;
                let label = move || match phase.get() {
                    Phase::Starting => "Waiting for the microphone".to_owned(),
                    Phase::Transcribing => "Transcribing".to_owned(),
                    _ => {
                        let t = partial.get();
                        if t.is_empty() {
                            clock()
                        } else {
                            t
                        }
                    }
                };
                view! {
                    <span class="dict-live" class:rec=recording role="status" aria-live="polite">
                        <button class="icon-btn" aria-label="Cancel dictation" title="Cancel" on:click=move |_| cancel()>
                            <Icon ico=Ico::X size=13.0 />
                        </button>
                        <span class="dict-dot"></span>
                        <span class="dict-label t-mono">{label}</span>
                        <button
                            class="icon-btn dict-ok"
                            aria-label=move || if auto_send() { "Send dictation" } else { "Insert dictation" }
                            title=move || if auto_send() { "Stop and send" } else { "Stop and insert the text" }
                            disabled=!recording
                            on:click=move |_| stop()
                        >
                            {move || if auto_send() {
                                view! { <Icon ico=Ico::ArrowUp size=14.0 /> }
                            } else {
                                view! { <Icon ico=Ico::Check size=14.0 /> }
                            }}
                        </button>
                    </span>
                }
                .into_any()
            }
        }
    }
}
