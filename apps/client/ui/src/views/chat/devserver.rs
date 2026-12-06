//! Session header chip for the Frogg Development plugin (MOCK, see `state::devserver`): start a
//! dev server on this session's branch, or see one that's running (yours or the agent's) and
//! open it.

use leptos::prelude::*;

use crate::components::{Ico, Icon, Menu, MenuItem};
use crate::state::devserver;

#[component]
pub fn DevServerChip(session: Memo<Option<crate::state::Session>>) -> impl IntoView {
    let d = devserver::get();
    let menu = RwSignal::new(false);
    let ids = move || {
        session
            .get()
            .map(|s| (s.agent.id.clone(), s.agent.title_or_untitled()))
    };
    let server = move || ids().and_then(|(id, t)| d.for_session(&id, &t));
    move || {
        if !d.enabled.get() {
            return None;
        }
        let (id, _) = ids()?;
        Some(match server() {
            None => {
                let id2 = id.clone();
                view! {
                    <button class="dev-chip" title="Boot a live dev server on this session's branch" on:click=move |_| d.start(id2.clone())>
                        <Icon ico=Ico::Play size=11.0 />
                        <span>"Dev server"</span>
                    </button>
                }
                .into_any()
            }
            Some(srv) if srv.status == "booting" => view! {
                <span class="dev-chip booting"><span class="dev-dot"></span>"Booting dev server…"</span>
            }
            .into_any(),
            Some(srv) => {
                let url = srv.url.clone();
                let open_url = url.clone();
                let copy_url = url.clone();
                let id2 = id.clone();
                let mut items = vec![
                    MenuItem::new("Open", move || {
                        if let Some(w) = web_sys::window() {
                            let _ = w.open_with_url_and_target(&open_url, "_blank");
                        }
                    })
                    .icon(Ico::ExternalLink),
                    MenuItem::new("Copy link", move || {
                        if let Some(w) = web_sys::window() {
                            let _ = w.navigator().clipboard().write_text(&copy_url);
                        }
                    })
                    .icon(Ico::Copy),
                ];
                if !srv.by_agent {
                    items.push(MenuItem::new("Stop", move || d.stop(&id2)).icon(Ico::Square).danger());
                }
                view! {
                    <span class="dev-chip running">
                        <span class="dev-dot"></span>
                        <a href=url.clone() target="_blank" rel="noopener" title=url.clone()>"Dev server"</a>
                        {srv.by_agent.then(|| view! { <span class="dev-by">"by agent"</span> })}
                        <button class="dev-more" aria-label="Dev server actions" on:click=move |_| menu.update(|m| *m = !*m)>
                            <Icon ico=Ico::ChevronDown size=11.0 />
                        </button>
                        <Menu open=menu on_close=Callback::new(move |_| menu.set(false)) items=items align_right=true />
                    </span>
                }
                .into_any()
            }
        })
    }
}
