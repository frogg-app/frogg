//! `Markdown`: GFM rendered with Leptos, after ui-next's `Markdown.tsx` and `markdown/`.
//! Streaming-friendly: the text is re-parsed on change (pulldown-cmark is fast) but top-level
//! blocks are keyed by a hash of their source, so only changed blocks touch the DOM.

mod image;
mod parse;
mod path;
mod stream;

pub use image::{
    clear_image_cache, image_data_url, HostImage, ImageLoader, ImageRead, ImageRoot,
    MAX_IMAGE_BYTES,
};
pub use parse::{
    app_href, base64, column_widths, data_url, linkify, parse, plain_text, resolve_image,
    safe_href, Align, Block, ImageSource, Inline, Item, Node,
};
pub use path::{file_path, FilePath};
pub use stream::stream_prefix;

use crate::code::CodeFence;
use leptos::prelude::*;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy)]
struct Ctx {
    on_link: Option<Callback<String>>,
    on_path: Option<Callback<FilePath>>,
    image_src: Option<Callback<String, Option<String>>>,
    text_view: Option<Callback<String, AnyView>>,
    path_title: Option<Callback<String, String>>,
}

/// Rendered markdown.
///
/// - `on_link`: called with the href when a (web or mail) link is clicked, instead of the
///   browser following it. Without it links open in a new tab.
/// - `on_path`: called when a file path (an inline code span or a link target, see
///   [`file_path`]) is pressed. Without it paths are plain text.
/// - `image_src`: maps an image `src` that is not a direct URL (a host path, `file://`) to a
///   loadable URL, e.g. a blob URL fetched through the daemon. See [`resolve_image`].
#[component]
pub fn Markdown(
    #[prop(into)] text: Signal<String>,
    #[prop(optional, into)] on_link: Option<Callback<String>>,
    #[prop(optional, into)] on_path: Option<Callback<FilePath>>,
    #[prop(optional, into)] image_src: Option<Callback<String, Option<String>>>,
    /// Renders plain text runs (not code) itself, e.g. to turn references into chips.
    #[prop(optional, into)]
    text_view: Option<Callback<String, AnyView>>,
    /// The full path shown on hover for a path as written (e.g. a bare name joined to the
    /// session folder). Without it the hover shows the path as written.
    #[prop(optional, into)]
    path_title: Option<Callback<String, String>>,
) -> impl IntoView {
    let ctx = Ctx {
        on_link,
        on_path,
        image_src,
        text_view,
        path_title,
    };
    let blocks = Memo::new(move |_| text.with(|t| parse(t)));
    view! {
        <div class="fr-md">
            <For
                each=move || blocks.get()
                key=block_key
                children=move |b| match b.node {
                    Node::Code { lang, text } => {
                        fence_view(blocks, b.index, lang, text).into_any()
                    }
                    node => node_view(&node, ctx),
                }
            />
        </div>
    }
}

/// A block's identity: its place and source. A code fence's is its place and language, so one
/// streaming in stays mounted and only the lines that change render.
fn block_key(b: &Block) -> (usize, u64) {
    match &b.node {
        Node::Code { lang, .. } => {
            let mut h = DefaultHasher::new();
            ("fence", lang).hash(&mut h);
            (b.index, h.finish())
        }
        _ => (b.index, b.hash),
    }
}

/// A top-level code fence, following its block's text.
fn fence_view(blocks: Memo<Vec<Block>>, index: usize, lang: String, text: String) -> AnyView {
    let code = Memo::new_owning(move |prev: Option<String>| {
        let shown = prev.as_ref().unwrap_or(&text);
        let next = blocks.with(|b| match b.get(index).map(|b| &b.node) {
            Some(Node::Code { text, .. }) if text != shown => Some(text.clone()),
            _ => None,
        });
        match (next, prev) {
            (Some(t), _) => (t, true),
            (None, Some(t)) => (t, false),
            (None, None) => (text.clone(), true),
        }
    });
    view! { <CodeFence code=code lang=lang /> }.into_any()
}

fn nodes_view(nodes: &[Node], ctx: Ctx) -> AnyView {
    nodes
        .iter()
        .map(|n| node_view(n, ctx))
        .collect_view()
        .into_any()
}

fn node_view(node: &Node, ctx: Ctx) -> AnyView {
    match node {
        Node::Para(i) => view! { <p>{inlines_view(i, ctx)}</p> }.into_any(),
        Node::Plain(i) => {
            view! { <div class="fr-md-plain">{inlines_view(i, ctx)}</div> }.into_any()
        }
        Node::Heading(level, i) => {
            let body = inlines_view(i, ctx);
            match level {
                1 => view! { <h1>{body}</h1> }.into_any(),
                2 => view! { <h2>{body}</h2> }.into_any(),
                3 => view! { <h3>{body}</h3> }.into_any(),
                4 => view! { <h4>{body}</h4> }.into_any(),
                5 => view! { <h5>{body}</h5> }.into_any(),
                _ => view! { <h6>{body}</h6> }.into_any(),
            }
        }
        Node::Code { lang, text } => {
            view! { <CodeFence code=text.clone() lang=lang.clone() /> }.into_any()
        }
        Node::Quote(children) => {
            view! { <blockquote>{nodes_view(children, ctx)}</blockquote> }.into_any()
        }
        Node::List { start, items } => {
            let items = items
                .iter()
                .map(|it| {
                    let task = it.task;
                    let mark = task.map(|done| {
                        view! { <span class="fr-md-task" class:done=done aria-hidden="true">{if done { "☑" } else { "☐" }}</span> }
                    });
                    view! {
                        <li class:fr-md-task-item=task.is_some()>
                            {mark}
                            <div class="fr-md-li">{nodes_view(&it.children, ctx)}</div>
                        </li>
                    }
                })
                .collect_view();
            match start {
                Some(s) => {
                    view! { <ol start=*s style=format!("--start:{s}")>{items}</ol> }.into_any()
                }
                None => view! { <ul>{items}</ul> }.into_any(),
            }
        }
        Node::Table { align, head, rows } => {
            let widths = column_widths(head, rows);
            let style = |n: usize| match align.get(n).copied().unwrap_or(Align::None) {
                Align::Center => "text-align:center",
                Align::Right => "text-align:right",
                _ => "text-align:left",
            };
            let head = head
                .iter()
                .enumerate()
                .map(|(n, c)| view! { <th style=style(n)>{inlines_view(c, ctx)}</th> })
                .collect_view();
            let total: u32 = widths.iter().sum::<u32>().max(1);
            let cols = widths
                .iter()
                .map(|w| {
                    let pct = f64::from(*w) * 100.0 / f64::from(total);
                    view! { <col style=format!("width:{pct:.3}%") /> }
                })
                .collect_view();
            let ncols = align.len();
            let rows = rows
                .iter()
                .map(|r| {
                    let cells = (0..ncols.max(r.len()))
                        .map(|n| {
                            let c = r.get(n).map(|c| inlines_view(c, ctx));
                            view! { <td style=style(n)>{c}</td> }
                        })
                        .collect_view();
                    view! { <tr>{cells}</tr> }
                })
                .collect_view();
            view! {
                <div class="fr-md-table">
                    <table style=format!("width:max(100%, {total}px)")>
                        <colgroup>{cols}</colgroup>
                        <thead><tr>{head}</tr></thead>
                        <tbody>{rows}</tbody>
                    </table>
                </div>
            }
            .into_any()
        }
        Node::Rule => view! { <hr /> }.into_any(),
        Node::Cell(_) | Node::Row(_) | Node::ItemNode(_) => ().into_any(),
    }
}

fn inlines_view(inlines: &[Inline], ctx: Ctx) -> AnyView {
    inlines
        .iter()
        .map(|i| inline_view(i, ctx))
        .collect_view()
        .into_any()
}

fn inline_view(inline: &Inline, ctx: Ctx) -> AnyView {
    match inline {
        Inline::Text(t) => match ctx.text_view {
            Some(f) => f.run(t.clone()),
            None => t.clone().into_any(),
        },
        Inline::Code(t) => match ctx.on_path.zip(file_path(t)) {
            Some((cb, p)) => path_view(
                cb,
                ctx.path_title,
                p,
                view! { <code>{t.clone()}</code> }.into_any(),
            ),
            None => view! { <code>{t.clone()}</code> }.into_any(),
        },
        Inline::Strong(c) => view! { <strong>{inlines_view(c, ctx)}</strong> }.into_any(),
        Inline::Em(c) => view! { <em>{inlines_view(c, ctx)}</em> }.into_any(),
        Inline::Strike(c) => view! { <del>{inlines_view(c, ctx)}</del> }.into_any(),
        Inline::Break => view! { <br /> }.into_any(),
        Inline::Link { href, children } => match safe_href(href).or_else(|| {
            // App links (`frogg://…`) only when the host handles links itself.
            ctx.on_link.and(app_href(href))
        }) {
            None => {
                // The label is the link, so a path inside it is not one of its own.
                let inner = Ctx {
                    on_path: None,
                    ..ctx
                };
                match ctx.on_path.zip(file_path(href)) {
                    Some((cb, p)) => {
                        path_view(cb, ctx.path_title, p, inlines_view(children, inner))
                    }
                    None => inlines_view(children, ctx),
                }
            }
            Some(href) => {
                let ctx = Ctx {
                    on_path: None,
                    ..ctx
                };
                let target = href.to_string();
                let click = move |ev: web_sys::MouseEvent| {
                    if let Some(cb) = ctx.on_link {
                        ev.prevent_default();
                        cb.run(target.clone());
                    }
                };
                view! {
                    <a href=href.to_string() target="_blank" rel="noreferrer" on:click=click>
                        {inlines_view(children, ctx)}
                    </a>
                }
                .into_any()
            }
        },
        Inline::Image { src, alt } => {
            let direct = matches!(resolve_image(src, None), Some(ImageSource::Uri(_)));
            let Some(cb) = ctx.image_src.filter(|_| !direct) else {
                return view! { <HostImage src=src.clone() alt=alt.clone() /> }.into_any();
            };
            match cb.run(src.clone()) {
                Some(u) => view! { <img class="fr-md-img" src=u alt=alt.clone() loading="lazy" /> }
                    .into_any(),
                None => {
                    view! { <span class="fr-md-img-missing" title=src.clone()>{alt.clone()}</span> }
                        .into_any()
                }
            }
        }
    }
}

/// A pressable file path. A span, not a `<button>`: long paths must wrap with the prose.
fn path_view(
    on_path: Callback<FilePath>,
    path_title: Option<Callback<String, String>>,
    p: FilePath,
    body: AnyView,
) -> AnyView {
    let key = p.clone();
    let title = path_title.map_or_else(|| p.path.clone(), |f| f.run(p.path.clone()));
    view! {
        <span
            class="fr-md-path"
            role="link"
            tabindex="0"
            title=title
            on:click=move |_| on_path.run(p.clone())
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Enter" {
                    ev.prevent_default();
                    on_path.run(key.clone());
                }
            }
        >
            {body}
        </span>
    }
    .into_any()
}

#[cfg(test)]
mod tests;
