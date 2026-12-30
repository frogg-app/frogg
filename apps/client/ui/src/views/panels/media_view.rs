//! Pictures, video, sound, PDFs and fonts in the Files viewer. The WebView shows what it can; PDF,
//! fonts, and HEIC or TIFF where it can't go through `assets/viewers/viewer.js`, loaded on demand.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use super::files::download_entry;
use crate::components::{Ico, Icon, SkeletonRows};
use crate::i18n::t;
use crate::state::checkout::base_name;
use crate::state::media::{decoder, BlobUrl, MediaKind};

#[wasm_bindgen(inline_js = "
const load = () => import('/assets/viewers/viewer.js');
export async function mount_viewer(host, kind, url) { await (await load()).mount(host, kind, url); }
export function unmount_viewer(host) { load().then((v) => v.unmount(host), () => {}); }
")]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn mount_viewer(host: &web_sys::Element, kind: &str, url: &str) -> Result<(), JsValue>;
    fn unmount_viewer(host: &web_sys::Element);
}

#[component]
pub fn MediaView(path: String, kind: MediaKind, mime: String, blob: BlobUrl) -> impl IntoView {
    let failed = RwSignal::new(false);
    let decode = RwSignal::new(false);
    let name = base_name(&path);
    let fail = move |_| failed.set(true);
    move || {
        let src = blob.as_str().to_owned();
        if failed.get() {
            return view! { <CantShow path=path.clone() /> }.into_any();
        }
        match kind {
            MediaKind::Video => view! {
                <div class="pn-media">
                    <video controls=true playsinline=true preload="metadata" src=src aria-label=name.clone() on:error=fail></video>
                </div>
            }
            .into_any(),
            MediaKind::Audio => view! {
                <div class="pn-media">
                    <audio controls=true preload="metadata" src=src aria-label=name.clone() on:error=fail></audio>
                </div>
            }
            .into_any(),
            MediaKind::Pdf => view! { <Hosted kind="pdf" class="pn-pdf" src=src failed=failed /> }.into_any(),
            MediaKind::Font => view! { <Hosted kind="font" class="pn-font-host" src=src failed=failed /> }.into_any(),
            MediaKind::Image => match decoder(&mime) {
                Some(kind) if decode.get() => {
                    view! { <Hosted kind=kind class="pn-image" src=src failed=failed /> }.into_any()
                }
                other => {
                    let on_error = move |_| {
                        if other.is_some() {
                            decode.set(true);
                        } else {
                            failed.set(true);
                        }
                    };
                    view! { <div class="pn-image"><img src=src alt=name.clone() on:error=on_error /></div> }.into_any()
                }
            },
        }
    }
}

/// A box `viewer.js` fills.
#[component]
fn Hosted(
    kind: &'static str,
    class: &'static str,
    src: String,
    failed: RwSignal<bool>,
) -> impl IntoView {
    let host = NodeRef::<leptos::html::Div>::new();
    let ready = RwSignal::new(false);
    let mounted = StoredValue::new_local(None::<web_sys::Element>);
    Effect::new(move |_| {
        let Some(el) = host.get() else { return };
        let el: web_sys::Element = (*el).clone().into();
        mounted.set_value(Some(el.clone()));
        let src = src.clone();
        spawn_local(async move {
            match mount_viewer(&el, kind, &src).await {
                Ok(()) => {
                    let _ = ready.try_set(true);
                }
                Err(e) => {
                    leptos::logging::warn!("{kind} viewer: {e:?}");
                    let _ = failed.try_set(true);
                }
            }
        });
    });
    on_cleanup(move || {
        if let Some(Some(el)) = mounted.try_get_value() {
            unmount_viewer(&el);
        }
    });
    view! {
        {move || (!ready.get()).then(|| view! { <SkeletonRows rows=10 icon=false /> })}
        <div class=class node_ref=host></div>
    }
}

/// A codec this device lacks, a damaged file or a locked PDF.
#[component]
fn CantShow(path: String) -> impl IntoView {
    view! {
        <div class="detail-empty">
            <Icon ico=Ico::File size=26.0 stroke=1.4 class="faint" />
            <span class="detail-note">{t("files.cant_show")}</span>
            <button class="btn btn-ghost" on:click=move |_| download_entry(path.clone(), false)>"Download"</button>
        </div>
    }
}
