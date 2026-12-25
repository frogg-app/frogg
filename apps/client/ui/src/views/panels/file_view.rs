//! The View tab of the Files tool: HTML pages in a scriptless sandboxed frame, markdown and SVG
//! pictures rendered.

use std::cell::Cell;

use frogg_render::markdown::{FilePath, Markdown};
use futures::StreamExt;
use leptos::prelude::*;

use crate::components::SkeletonRows;
use crate::i18n::t_with;
use crate::state::checkout::base_name;
use crate::state::files::{parent_of, store};
use crate::state::html_page::{
    join, view_kind, Assets, Page, ViewKind, MAX_ASSETS, MAX_ASSET_BYTES, MAX_TOTAL_BYTES,
};
use crate::state::{self};

/// Linked files read at once.
const PARALLEL: usize = 6;

/// What a page shown in View lacks, for the status bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewNotes {
    pub missing: Vec<String>,
    pub limited: bool,
}

/// `path` (from the Files root) with text `text`, as its View.
pub fn render(path: String, text: String, notes: RwSignal<ViewNotes>) -> AnyView {
    match view_kind(&path) {
        Some(ViewKind::Html) => view! { <HtmlView path=path text=text notes=notes /> }.into_any(),
        Some(ViewKind::Markdown) => view! { <MarkdownView path=path text=text /> }.into_any(),
        Some(ViewKind::Svg) => super::files::image_view(&path, text.as_bytes(), "image/svg+xml"),
        None => ().into_any(),
    }
}

/// Reads everything the page links, a few at a time, and fills it in.
async fn load(page: Page, progress: RwSignal<(usize, usize)>) -> (String, ViewNotes) {
    let mut have = Assets::new();
    let read = Cell::new(0usize);
    if let (Some(root), Some(c)) = (store().root.get_untracked(), state::get().conn.client()) {
        loop {
            let mut want = page.wanted(&have);
            want.truncate(MAX_ASSETS.saturating_sub(have.len()));
            if want.is_empty() {
                break;
            }
            let total = have.len() + want.len();
            let _ = progress.try_set((have.len(), total));
            let mut reads = futures::stream::iter(want)
                .map(|path| {
                    let (c, root, read) = (&c, &root, &read);
                    async move {
                        if read.get() >= MAX_TOTAL_BYTES {
                            return (path, None);
                        }
                        let r = c.read_file(root, &path, Some(MAX_ASSET_BYTES)).await;
                        let bytes = r.ok().map(|r| r.bytes).filter(|b| {
                            read.set(read.get() + b.len());
                            b.len() as u64 <= MAX_ASSET_BYTES && read.get() <= MAX_TOTAL_BYTES
                        });
                        (path, bytes)
                    }
                })
                .buffer_unordered(PARALLEL);
            while let Some((path, bytes)) = reads.next().await {
                have.insert(path, bytes);
                let _ = progress.try_set((have.len(), total));
            }
        }
    }
    let (html, missing) = page.render(&have);
    let limited = page.limited;
    (html, ViewNotes { missing, limited })
}

#[component]
fn HtmlView(path: String, text: String, notes: RwSignal<ViewNotes>) -> impl IntoView {
    let progress = RwSignal::new((0usize, 0usize));
    let title = base_name(&path);
    let page = LocalResource::new(move || {
        let page = Page::new(&text, &path);
        load(page, progress)
    });
    Effect::new(move |_| {
        if let Some((_, n)) = page.get() {
            notes.set(n);
        }
    });
    on_cleanup(move || {
        let _ = notes.try_set(ViewNotes::default());
    });
    move || {
        match page.get() {
        None => view! {
            <SkeletonRows rows=10 icon=false />
            {move || {
                let (n, total) = progress.get();
                (total > 0).then(|| view! {
                    <div class="t-mono faint pn-view-loading" role="status">
                        {t_with("files.loading_links", &[("n", &n.to_string()), ("total", &total.to_string())])}
                    </div>
                })
            }}
        }
        .into_any(),
        // Neither allow-scripts nor allow-same-origin, ever (see state/html_page.rs). Popups let
        // a clicked web link open in the browser.
        Some((html, _)) => view! {
            <iframe
                class="pn-html"
                title=title.clone()
                sandbox="allow-popups allow-popups-to-escape-sandbox"
                referrerpolicy="no-referrer"
                srcdoc=html
            ></iframe>
        }
        .into_any(),
    }
    }
}

/// Markdown with its pictures and file links relative to the file's folder.
#[component]
fn MarkdownView(path: String, text: String) -> impl IntoView {
    let dir = parent_of(&path);
    let root = store().root.get_untracked().unwrap_or_default();
    let host = state::get()
        .hosts
        .active_id
        .get_untracked()
        .unwrap_or_default();
    let folder = if dir == "." {
        root.clone()
    } else {
        format!("{}/{dir}", root.trim_end_matches('/'))
    };
    crate::views::chat::tool::provide_image_root(
        host,
        Signal::derive(move || Some(folder.clone())),
    );
    let on_path = Callback::new(move |p: FilePath| {
        let rel = p.path.split('#').next().unwrap_or("").to_owned();
        let path = match join(&dir, &rel) {
            Some(j) if !rel.starts_with(['/', '~', '\\']) && !rel.contains(':') => {
                format!("{}/{j}", root.trim_end_matches('/'))
            }
            _ => p.path,
        };
        super::files::open_path(FilePath { path, line: p.line });
    });
    let open = crate::views::chat::item::on_link();
    let on_link = Callback::new(move |href: String| {
        if !href.starts_with('#') {
            open.run(href);
        }
    });
    view! {
        <div class="pn-md">
            <Markdown text=text on_link=on_link on_path=on_path />
        </div>
    }
}
