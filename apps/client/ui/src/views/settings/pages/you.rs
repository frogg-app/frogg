//! "You" pages: settings kept on this device (ui-next `Appearance.tsx`, `ChatComposer.tsx`,
//! `FilesEditor.tsx`, `Notifications.tsx`, `DesignOptions.tsx` and the shortcuts list).

use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Ico, Icon, Seg, Select, SelectOption};
use crate::state::look;
use crate::theme::themes::{counterpart, find_theme, is_hex, OVERRIDABLE};
use crate::theme::{resolve, ThemeChoice, ThemeDef};
use crate::views::settings::kit::*;

pub fn token_hint(key: &str) -> &'static str {
    match key {
        "bg" => "App background",
        "bg2" => "Sidebars and the rail",
        "panel" => "Panels and cards",
        "raise" => "Raised surfaces, inputs",
        "text" => "Primary text",
        "muted" => "Secondary text",
        "faint" => "Hints, placeholders",
        "cyan" => "Accent",
        "cyan2" => "Accent, light (links, focus)",
        "deep" => "Accent, deep (gradients)",
        "mint" => "Success, running",
        "violet" => "Secondary accent",
        "amber" => "Warning, needs you",
        "coral" => "Danger, failed",
        "onAccent" => "Text on accent fills",
        _ => "",
    }
}

#[component]
pub fn Appearance() -> impl IntoView {
    let app = crate::state::get();
    let prefs = app.prefs;
    view! {
        <ThemeSettings />
        <SessionListSettings />
        <Section title="Look and feel">
            <Row label="Density" hint="Row height and padding in lists and panels">
                <Seg
                    options=opts(look::DENSITY)
                    value=Signal::derive(move || look::density(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("density", v))
                />
            </Row>
            <Row label="Motion" hint="Rail indicator, bracket and panel transitions. Your system's reduced-motion setting always wins.">
                <Toggle
                    value=Signal::derive(move || look::motion(prefs))
                    on_change=Callback::new(move |v: bool| {
                        // The user's own choice now, not one made for software rendering.
                        prefs.set("motionAuto", false);
                        prefs.set("motion", v);
                    })
                    label="Motion"
                />
            </Row>
            <Row label="Interface font">
                <Seg
                    options=opts(look::FONT_BODY)
                    value=Signal::derive(move || look::font_body(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("fontBody", v))
                />
            </Row>
            <Row label="Code font" hint="Transcripts, diffs, terminals and paths">
                <Seg
                    options=opts(look::FONT_MONO)
                    value=Signal::derive(move || look::font_mono(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("fontMono", v))
                />
            </Row>
            <Row label="Text size" hint="Interface text">
                <Seg
                    options=opts(look::SIZES)
                    value=Signal::derive(move || look::text_size(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("textSize", v))
                />
            </Row>
            <Row label="Code size" hint="Code blocks, diffs and terminals">
                <Seg
                    options=opts(look::SIZES)
                    value=Signal::derive(move || look::code_size(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("codeSize", v))
                />
            </Row>
            <Row label="Syntax colours" hint="Highlighting in code and diffs">
                <Select
                    options=syntax_options(app.theme)
                    value=Signal::derive(move || look::syntax_theme(prefs))
                    on_change=Callback::new(move |v: String| prefs.set("syntaxTheme", v))
                />
            </Row>
            <Row label="Language" hint="The rail, tabs, menus and Go-to are translated so far; the rest is still English">
                <Select
                    options=look::LANGUAGES.iter().map(|(c, l)| SelectOption::new(*c, *l)).collect()
                    value=Signal::derive(move || look::known_language(&look::language(prefs)).to_owned())
                    on_change=Callback::new(move |v: String| prefs.set("language", v))
                />
            </Row>
        </Section>
        <RailItems />
    }
}

/// Session list look, density and status icons (#217), kept in `ThemeChoice::overrides` over
/// the active theme's own choice ("" = the theme's).
#[component]
fn SessionListSettings() -> impl IntoView {
    let theme = crate::state::get().theme;
    let get = move |k: &'static str| {
        Signal::derive(move || {
            theme
                .choice
                .with(|c| c.overrides.get(k).cloned().unwrap_or_default())
        })
    };
    let set = move |k: &'static str| {
        Callback::new(move |v: String| {
            let mut c = theme.choice.get_untracked();
            if v.is_empty() {
                c.overrides.remove(k);
            } else {
                c.overrides.insert(k.to_owned(), v);
            }
            theme.set(c);
        })
    };
    view! {
        <Section title="Session list">
            <Row label="Style" hint="Clean: status icon, title and account, hosts and projects as plain headers. Tech: boxed rows with mono details">
                <Seg
                    options=opts(&[("", "Theme default"), ("clean", "Clean"), ("tech", "Tech")])
                    value=get("sessionList")
                    on_change=set("sessionList")
                />
            </Row>
            <Row label="Rows" hint="Comfortable: title over account and age. Compact: one line">
                <Seg
                    options=opts(&[("", "Theme default"), ("comfortable", "Comfortable"), ("compact", "Compact")])
                    value=get("listDensity")
                    on_change=set("listDensity")
                />
            </Row>
            <Row label="Status icons" hint="How needs-you reads; the other states keep their icons">
                <Seg
                    options=opts(&[("", "Theme default"), ("bang", "! Bang"), ("diamond", "◇ Diamond")])
                    value=get("statusIcons")
                    on_change=set("statusIcons")
                />
            </Row>
        </Section>
    }
}

/// Changes the theme or layout and stays at the same place on the page: another layout builds the
/// shell, this page included, anew.
fn in_place(change: impl FnOnce()) {
    let scroller = || document().query_selector(".set-scroll").ok().flatten();
    let was = scroller().map_or(0, |e| e.scroll_top());
    change();
    request_animation_frame(move || {
        if let Some(e) = scroller() {
            e.set_scroll_top(was);
        }
    });
}

thread_local! {
    /// Whether the layout tiles are out; kept here as picking one builds the page anew.
    static LAYOUTS_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Layout rows on screen: none a moment after one went means the page was left.
    static LAYOUT_ROWS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The layout row under Theme: the one in use, opening to a tile for each. The first follows the
/// theme; any other stays whatever the theme.
#[component]
fn LayoutRow() -> impl IntoView {
    let theme = crate::state::get().theme;
    let open = RwSignal::new(LAYOUTS_OPEN.get());
    LAYOUT_ROWS.set(LAYOUT_ROWS.get() + 1);
    on_cleanup(|| {
        LAYOUT_ROWS.set(LAYOUT_ROWS.get().saturating_sub(1));
        let left = || {
            if LAYOUT_ROWS.get() == 0 {
                LAYOUTS_OPEN.set(false);
            }
        };
        set_timeout(left, std::time::Duration::from_millis(200));
    });
    let picked = Memo::new(move |_| theme.picked_layout().map(|l| l.id));
    let own = Memo::new(move |_| {
        theme.catalog.track();
        let id = theme.choice.with(|c| c.id.clone());
        crate::theme::layouts::pick(find_theme(&id).look.layouts, None).id
    });
    let def = |id: &str| crate::theme::layouts::find_layout(id);
    let hint = Signal::derive(move || {
        Some(match picked.get() {
            Some(_) => "Used with every theme".to_owned(),
            None => "Each theme opens in its own".to_owned(),
        })
    });
    let tile = move |value: Option<&'static str>, l: &'static crate::theme::layouts::LayoutDef| {
        let on = move || picked.get() == value;
        let (label, about) = match value {
            Some(_) => (l.label, l.description.to_owned()),
            None => (
                "Theme's own",
                format!("Follows the theme: {} here.", l.label),
            ),
        };
        let mine =
            value.filter(|id| id.starts_with(&format!("{}.", crate::theme::themes::USER_OWNER)));
        view! {
            <div class="layout-card-wrap">
                <button
                    class="theme-card layout-tile"
                    class:on=on
                    role="radio"
                    aria-checked=move || on().to_string()
                    title=about
                    on:click=move |_| in_place(|| theme.set_layout(value))
                >
                    <LayoutDrawing layout=l />
                    <span class="theme-card-text">
                        <span class="theme-card-t">{label}</span>
                        {move || on().then(|| view! { <Icon ico=Ico::Check size=13.0 class="cyan2" /> })}
                    </span>
                </button>
                {mine.map(|id| view! {
                    <button
                        class="icon-btn danger layout-card-x"
                        aria-label=format!("Remove {}", l.label)
                        on:click=move |_| theme.remove_user_layout(id)
                    >
                        <Icon ico=Ico::Trash2 size=13.0 />
                    </button>
                })}
            </div>
        }
    };
    view! {
        <Row label="Layout" hint=hint>
            <button
                class="layout-now"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| {
                    open.update(|o| *o = !*o);
                    LAYOUTS_OPEN.set(open.get_untracked());
                }
            >
                {move || view! { <LayoutDrawing layout=theme.layout.get() /> }}
                <span>{move || match picked.get() {
                    Some(_) => theme.layout.get().label.to_owned(),
                    None => format!("Theme's own ({})", theme.layout.get().label),
                }}</span>
                <span class="layout-now-chev" class:up=move || open.get()><Icon ico=Ico::ChevronDown size=14.0 /></span>
            </button>
        </Row>
        <Show when=move || open.get()>
            <div class="theme-cards layout-cards m-enter" role="radiogroup" aria-label="Layout">
                {move || def(own.get()).map(|l| tile(None, l))}
                {move || theme.layouts().into_iter().map(|l| tile(Some(l.id), l)).collect_view()}
            </div>
        </Show>
    }
}

/// Where a layout puts things, from its own values.
#[component]
fn LayoutDrawing(layout: &'static crate::theme::layouts::LayoutDef) -> impl IntoView {
    use crate::theme::layouts::{AsidePlace, Composer, Frame, Side, Surface};
    let f = Frame::of(layout, true);
    let wide = layout.column_w >= 400;
    view! {
        <span
            class="ld"
            class:right=layout.side == Side::Right
            class:islands=layout.surface == Surface::Islands
            aria-hidden="true"
        >
            {f.top_nav.then(|| view! { <i class="ld-top"></i> })}
            <span class="ld-row">
                {f.rail.then(|| view! { <i class="ld-rail"></i> })}
                {f.column.then(|| view! {
                    <span class="ld-col" class:wide=wide>
                        {f.column_nav.then(|| view! { <i class="ld-nav"></i> })}
                        <i></i><i></i><i></i>
                    </span>
                })}
                <span class="ld-main" class:stacked=layout.aside_place == AsidePlace::Bottom>
                    <span class="ld-chat">
                        {f.tabs.then(|| view! { <span class="ld-tabs"><i></i><i></i><i></i></span> })}
                        <i class="ld-line"></i>
                        <i class="ld-line short"></i>
                        <i class="ld-box" class:float=layout.composer == Composer::Floating></i>
                    </span>
                    {f.aside.then(|| view! { <i class="ld-aside"></i> })}
                </span>
            </span>
            {f.dock.then(|| view! { <i class="ld-dock"></i> })}
        </span>
    }
}

fn syntax_options(theme: crate::theme::ThemeStore) -> Vec<SelectOption> {
    let mut v = vec![SelectOption::new("", "Match theme")];
    v.extend(
        theme
            .list()
            .into_iter()
            .filter(|t| !t.syntax.is_empty())
            .map(|t| SelectOption::new(t.id, t.label)),
    );
    v
}

/// Rail items: show, hide and reorder within each group. Settings can't be hidden.
#[component]
fn RailItems() -> impl IntoView {
    use crate::shell::tools::{arrange, hideable, move_in_order, GROUP_NAMES};
    use crate::state::prefs::RailMode;
    let prefs = crate::state::get().prefs;
    let order = move || prefs.get::<Vec<String>>("railOrder");
    let hidden = move || prefs.get::<Vec<String>>("railHidden");
    let mv = move |id: crate::state::Tool, d: i32| {
        prefs.set("railOrder", move_in_order(&order(), id, d));
    };
    let toggle = move |id: &'static str| {
        let mut h = hidden();
        if let Some(i) = h.iter().position(|x| x == id) {
            h.remove(i);
        } else {
            h.push(id.to_owned());
        }
        prefs.set("railHidden", h);
    };
    let reset = move |()| {
        prefs.set("railOrder", Vec::<String>::new());
        prefs.set("railHidden", Vec::<String>::new());
    };
    view! {
        <Section title="Rail">
            <Row label="Names" hint="Icons only keeps the rail narrow and shows each name as a tooltip">
                <Seg
                    options=opts(&[("hover", "On hover"), ("open", "Always"), ("icons", "Icons only")])
                    value=Signal::derive(move || prefs.rail_mode().id().to_owned())
                    on_change=Callback::new(move |v: String| prefs.set_rail_mode(RailMode::from_id(&v)))
                />
            </Row>
            {move || {
                let groups = arrange(&order(), &[]);
                let h = hidden();
                groups.into_iter().enumerate().map(|(gi, g)| {
                    let n = g.len();
                    let rows = g.into_iter().enumerate().map(|(i, t)| {
                        let id = t.id;
                        let key = id.id();
                        let off = h.iter().any(|x| x == key) && hideable(id);
                        view! {
                            <div class="set-row rail-item" class:off=off>
                                <span class="rail-item-ico"><Icon ico=t.icon size=15.0 /></span>
                                <span class="set-row-label rail-item-t">{t.label}</span>
                                <div class="rail-item-acts">
                                    <button class="icon-btn" aria-label=format!("Move {} up", t.label)
                                        disabled=i == 0 on:click=move |_| mv(id, -1)>
                                        <Icon ico=Ico::ArrowUp size=13.0 />
                                    </button>
                                    <button class="icon-btn" aria-label=format!("Move {} down", t.label)
                                        disabled=i + 1 == n on:click=move |_| mv(id, 1)>
                                        <Icon ico=Ico::ArrowDown size=13.0 />
                                    </button>
                                    {hideable(id).then(|| view! {
                                        <button class="icon-btn"
                                            aria-label=format!("{} {}", if off { "Show" } else { "Hide" }, t.label)
                                            aria-pressed=(!off).to_string()
                                            on:click=move |_| toggle(key)>
                                            <Icon ico=if off { Ico::EyeOff } else { Ico::Eye } size=13.0 />
                                        </button>
                                    })}
                                </div>
                            </div>
                        }
                    }).collect_view();
                    view! {
                        <div class="rail-items-group">
                            <span class="rail-items-g">{GROUP_NAMES[gi]}</span>
                            {rows}
                        </div>
                    }
                }).collect_view()
            }}
            <div class="set-row">
                <span class="set-row-hint">"Hidden tools stay in the command palette."</span>
                <Button label="Reset rail" kind=ButtonKind::Ghost on_press=Callback::new(reset) />
            </div>
        </Section>
    }
}

/// A theme drawn small, in its own colours: custom properties the `.mini*` rules read instead of
/// the active theme's.
#[component]
fn Mini(def: &'static ThemeDef) -> impl IntoView {
    let p = resolve(&ThemeChoice {
        id: def.id.to_owned(),
        ..Default::default()
    });
    let find = |pairs: crate::theme::themes::Pairs, k: &str| {
        pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| *v)
    };
    let kw = find(def.syntax, "keyword").unwrap_or_else(|| p.get("violet"));
    let square = find(def.tokens, "r-card").unwrap_or("0px") == "0px";
    let (r, ri) = if square {
        ("0px", "0px")
    } else {
        ("8px", "2px")
    };
    let mut style = format!("--m-kw:{kw};--m-r:{r};--m-ri:{ri}");
    for k in [
        "bg", "bg2", "line", "panel", "text", "muted", "faint", "cyan", "mint", "amber", "coral",
    ] {
        style.push_str(&format!(";--m-{k}:{}", p.get(k)));
    }
    view! {
        <span class="mini" style=style>
            <span class="mini-rail"><i></i><i></i><i></i></span>
            <span class="mini-body">
                <i class="mini-line"></i>
                <i class="mini-line"></i>
                <span class="mini-panel">
                    <i class="mini-line"></i>
                    <i class="mini-line"></i>
                </span>
                <span class="mini-foot"><i></i><i></i><i></i></span>
            </span>
        </span>
    }
}

/// Theme cards and per-token overrides. Themes switch live here (ui-next reloads).
#[component]
fn ThemeSettings() -> impl IntoView {
    let theme = crate::state::get().theme;
    let current = Memo::new(move |_| {
        let id = theme.choice.with(|c| c.id.clone());
        if id.is_empty() {
            crate::theme::themes::DEFAULT_THEME_ID.to_owned()
        } else {
            id
        }
    });
    let pick = move |id: &'static str| in_place(|| theme.pick(id));
    // Which themes are listed. It follows the theme in use, and takes that theme along when it
    // has a version for the other scheme.
    let scheme = RwSignal::new(theme.choice.with_untracked(|c| find_theme(&c.id).scheme));
    Effect::new(move |_| scheme.set(theme.scheme()));
    let set_scheme = move |v: String| {
        let v = if v == "light" { "light" } else { "dark" };
        scheme.set(v);
        let now = current.get_untracked();
        if find_theme(&now).scheme != v {
            if let Some(t) = counterpart(&now) {
                in_place(|| theme.pick(t.id));
            }
        }
    };
    let only = Signal::derive(move || {
        let t = find_theme(&current.get());
        Some(if t.scheme == scheme.get() {
            "Lists the themes that have it".to_owned()
        } else {
            format!(
                "{} is {} only. Pick a {} theme to switch",
                t.label,
                t.scheme,
                scheme.get()
            )
        })
    });
    let count = Memo::new(move |_| {
        theme
            .choice
            .with(|c| c.overrides.values().filter(|v| is_hex(v)).count())
    });
    view! {
        <Section title="Theme">
            <Row label="Make your own" hint="Describe it or set it by hand, and try it on sample data before your app changes">
                <Button
                    kind=ButtonKind::Primary
                    icon=Ico::Palette
                    label="Create a theme"
                    on_press=Callback::new(move |_| crate::views::settings::studio::open())
                />
            </Row>
            <Row label="Dark or light" hint=only>
                <Seg
                    options=opts(&[("dark", "Dark"), ("light", "Light")])
                    value=Signal::derive(move || scheme.get().to_owned())
                    on_change=Callback::new(set_scheme)
                />
            </Row>
            <LayoutRow />
            <div class="theme-cards" role="radiogroup" aria-label="Theme">
                {move || theme
                    .list()
                    .into_iter()
                    .filter(|t| t.scheme == scheme.get())
                    .map(|t| {
                        let id = t.id;
                        let other = counterpart(id);
                        // A theme with both versions goes by its dark one's name.
                        let label = other.filter(|o| o.scheme == "dark").map_or(t.label, |o| o.label);
                        let (dark, light) = match other {
                            Some(o) if t.scheme == "light" => (Some(o), Some(t)),
                            Some(o) => (Some(t), Some(o)),
                            None if t.scheme == "light" => (None, Some(t)),
                            None => (Some(t), None),
                        };
                        let schemes = match (dark, light) {
                            (Some(_), Some(_)) => "Dark and light",
                            (None, _) => "Light only",
                            _ => "Dark only",
                        };
                        let on = move || current.get() == id;
                        view! {
                            <button
                                class="theme-card"
                                class:on=on
                                role="radio"
                                aria-checked=move || on().to_string()
                                aria-label=format!("{label} theme, {}", schemes.to_lowercase())
                                on:click=move |_| pick(id)
                            >
                                <span class="mini-pair">
                                    <Mini def=dark.unwrap_or(t) />
                                    {dark.and(light).map(|l| view! { <span class="mini-half"><Mini def=l /></span> })}
                                </span>
                                <span class="theme-card-text">
                                    <span class="theme-card-t">{label}</span>
                                    {move || on().then(|| view! { <Icon ico=Ico::Check size=13.0 class="cyan2" /> })}
                                    <span class="theme-card-schemes" title=schemes>
                                        {light.map(|_| view! { <Icon ico=Ico::Sun size=13.0 /> })}
                                        {dark.map(|_| view! { <Icon ico=Ico::Moon size=13.0 /> })}
                                    </span>
                                </span>
                                <span class="theme-card-d">{t.description}</span>
                                <span class="theme-card-d theme-card-layout">
                                    {crate::theme::layouts::pick(t.look.layouts, None).label}" layout"
                                </span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </Section>
        <Section title="Colour overrides">
            {OVERRIDABLE.iter().map(|k| view! { <TokenRow key=k /> }).collect_view()}
        </Section>
        <Note>
            "Pick a colour or type a #rrggbb value. Overrides belong to the theme they were set on and come back when you return to it; washes and hover tints follow the colour they come from."
            {move || (count.get() > 0).then(|| format!(" {} set.", count.get()))}
        </Note>
        <Show when=move || count.get() != 0>
            <div class="set-acts end">
                <Button
                    label="Reset overrides"
                    on_press=Callback::new(move |_| {
                        // Colours only: the session list's look choices stay.
                        let mut c = theme.choice.get_untracked();
                        c.overrides.retain(|_, v| !is_hex(v));
                        theme.set(c);
                    })
                />
            </div>
        </Show>
        <YourThemes />
    }
}

/// The active theme as editable JSON, and themes added from such JSON (kept on this device).
#[component]
fn YourThemes() -> impl IntoView {
    use crate::shell::toast::{Toast, ToastKind};
    let app = crate::state::get();
    let theme = app.theme;
    let text = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let toast = move |kind: ToastKind, t: String| {
        app.toasts.push(Toast::new(kind, t));
    };
    let copy = Callback::new(move |_| {
        let spec = crate::theme::themes::export_spec(&theme.choice.get_untracked());
        let json = serde_json::to_string_pretty(&spec).unwrap_or_default();
        leptos::task::spawn_local(async move {
            match crate::native::clipboard_write(&json).await {
                Ok(()) => toast(ToastKind::Ok, "Copied the theme".to_owned()),
                Err(_) => {
                    // No clipboard here: leave it in the box to copy by hand.
                    text.set(json);
                }
            }
        });
    });
    let add = Callback::new(move |_| match theme.import_theme(&text.get_untracked()) {
        Ok(label) => {
            text.set(String::new());
            error.set(None);
            toast(ToastKind::Ok, format!("Added {label}"));
        }
        Err(e) => error.set(Some(e)),
    });
    let mine = move || {
        let prefix = format!("{}.", crate::theme::themes::USER_OWNER);
        theme
            .list()
            .into_iter()
            .filter(|t| t.id.starts_with(&prefix))
            .collect::<Vec<_>>()
    };
    view! {
        <Section title="Your themes">
            <Row
                label="Copy this theme"
                hint="The active theme with your colour overrides, as JSON: colours, radii, fonts, component styles and layouts. Edit it, then add it below or share it"
            >
                <Button icon=Ico::Copy label="Copy JSON" on_press=copy />
            </Row>
            <Block>
                <textarea
                    class="set-area t-mono"
                    aria-label="Theme JSON"
                    placeholder="Paste a theme's JSON here to add it"
                    spellcheck="false"
                    prop:value=move || text.get()
                    on:input=move |ev| {
                        text.set(event_target_value(&ev));
                        error.set(None);
                    }
                ></textarea>
            </Block>
            <Row
                label="Add theme"
                hint=Signal::derive(move || error.get().unwrap_or_else(|| "Give it a new \"id\" and \"label\" to keep it beside the one it came from".to_owned()))
                bad=Signal::derive(move || error.get().is_some())
            >
                <Button
                    icon=Ico::Plus
                    label="Add theme"
                    disabled=Signal::derive(move || text.with(|t| t.trim().is_empty()))
                    on_press=add
                />
            </Row>
            {move || mine().into_iter().map(|t| {
                let id = t.id;
                view! {
                    <Row label=t.label hint=t.description>
                        <button
                            class="icon-btn"
                            aria-label=format!("Edit {}", t.label)
                            on:click=move |_| crate::views::settings::studio::edit(id)
                        >
                            <Icon ico=Ico::Pencil size=13.0 />
                        </button>
                        <button
                            class="icon-btn danger"
                            aria-label=format!("Remove {}", t.label)
                            on:click=move |_| theme.remove_user_theme(id)
                        >
                            <Icon ico=Ico::Trash2 size=13.0 />
                        </button>
                    </Row>
                }
            }).collect_view()}
        </Section>
    }
}

#[component]
fn TokenRow(key: &'static str) -> impl IntoView {
    let theme = crate::state::get().theme;
    let bad = RwSignal::new(false);
    let value = Memo::new(move |_| theme.choice.with(|c| resolve(c).get(key).to_owned()));
    let overridden = Memo::new(move |_| theme.choice.with(|c| c.overrides.contains_key(key)));
    let set = move |v: Option<String>| {
        let mut c = theme.choice.get_untracked();
        match v {
            Some(v) => c.overrides.insert(key.to_owned(), v),
            None => c.overrides.remove(key),
        };
        theme.set(c);
    };
    let change = Callback::new(move |v: String| {
        if v.is_empty() {
            bad.set(false);
            return set(None);
        }
        let hex = if v.starts_with('#') {
            v
        } else {
            format!("#{v}")
        };
        if is_hex(&hex) {
            bad.set(false);
            set(Some(hex.to_lowercase()));
        } else {
            bad.set(true);
        }
    });
    let _ = find_theme;
    view! {
        <Row
            label=token_hint(key)
            hint=Signal::derive(move || if bad.get() { "Use a #rrggbb colour.".to_owned() } else { key.to_owned() })
            bad=bad
        >
            <input
                type="color"
                class="swatch"
                aria-label=format!("Pick {}", token_hint(key).to_lowercase())
                prop:value=move || value.get()
                on:input=move |ev| change.run(event_target_value(&ev))
            />
            <TextField
                value=Signal::derive(move || if overridden.get() { value.get() } else { String::new() })
                placeholder=Signal::derive(move || value.get())
                on_change=change
                width=92.0
                mono=true
            />
            <button
                class="icon-btn reset"
                class:off=move || !overridden.get()
                disabled=move || !overridden.get()
                aria-label=format!("Reset {key}")
                on:click=move |_| {
                    bad.set(false);
                    set(None);
                }
            >
                <Icon ico=Ico::RotateCcw size=12.0 />
            </button>
        </Row>
    }
}

#[component]
pub fn ChatComposer() -> impl IntoView {
    view! {
        <Section title="Sending">
            <Row label="While the agent is working, ⏎" hint=crate::state::kbd::kbd("⌘⏎") + " does the other one">
                <PrefSeg key="busyEnter" options=&[("steer", "Steer"), ("queue", "Queue"), ("interrupt", "Interrupt")] />
            </Row>
            <Row label="Largest attachment" hint="Files over this are refused on this device. Hosts accept up to 4 GB a file">
                <PrefSeg key="attachmentLimitMb" options=&[("0", "No limit"), ("1024", "1 GB"), ("100", "100 MB"), ("25", "25 MB")] />
            </Row>
        </Section>
        <Section title="Transcript">
            <Row label="Tool calls"><PrefSeg key="toolCalls" options=&[("full", "Full detail"), ("summary", "Summary")] /></Row>
            <Row label="Expand reasoning" hint="Thinking starts open; off clamps it to 3 lines"><PrefToggle key="expandReasoning" /></Row>
            <ReasoningOverrides />
            <Row label="Sender in solo chats" hint="Show the device each message came from, even when only you are in the chat"><PrefToggle key="senderInSolo" /></Row>
            <Row label="Times" hint="When each message was sent. Steps are the tool calls, thinking and replies inside a turn">
                <PrefSeg key="chatTimes" options=&[("off", "Off"), ("messages", "Messages"), ("hover", "Steps on hover"), ("always", "Always")] />
            </Row>
            <Row label="Time format"><PrefSeg key="timeFormat" options=&[("12", "2:30 PM"), ("24", "14:30")] /></Row>
        </Section>
        <Section title="Links and files from chat">
            <Row label="Service URLs"><PrefSeg key="serviceUrls" options=&[("ask", "Ask"), ("external", "Browser")] /></Row>
            <Row label="Pull requests open in"><PrefSeg key="prLinks" options=&[("tool", "PRs & CI tool"), ("browser", "Browser")] /></Row>
        </Section>
    }
}

/// This device › Lists & navigation: how lists and pickers read on this screen.
#[component]
pub fn ListsNav() -> impl IntoView {
    view! {
        <Section title="Session list">
            <Row
                label="Order sessions by"
                hint="Attention first puts sessions that need you, failed or are ready above working and idle ones, in every grouping. Also in the list's filter menu."
            >
                <SortSeg />
            </Row>
            <Row label="All hosts" hint="Projects and sessions from every connected host in one list, grouped by host; hides the host switcher"><PrefToggle key="allHosts" /></Row>
            <Row label="Offer to remove merged workspaces" hint="When a workspace's PR merges and everything is pushed, a toast offers Remove or Keep">
                <PrefToggle key="offerRemoveAfterMerge" />
            </Row>
        </Section>
        <Section title="Pickers">
            <Row label="Show hidden folders in pickers"><PrefToggle key="hiddenFolders" /></Row>
        </Section>
        <Section title="Terminals">
            <Row label="List terminals from every host" hint="Off: the Terminals panel lists only the active host's terminals"><PrefToggle key="terminalsAllHosts" /></Row>
            <Row label="Show terminals in the Sessions list" hint="Lists each host's terminals under its sessions, grouped by host, and hides the Terminals tool"><PrefToggle key="sessionsWithTerminals" /></Row>
        </Section>
    }
}

/// The session list's sort (shared with its filter menu; saved with the list's prefs).
#[component]
fn SortSeg() -> impl IntoView {
    let list = crate::state::sessions::get();
    view! {
        <Seg
            options=opts(&[("state", "Attention first"), ("recent", "Recent"), ("created", "Created"), ("title", "Title")])
            value=Signal::derive(move || list.prefs.with(|p| p.sort.clone()))
            on_change=Callback::new(move |v: String| list.prefs.update(|p| p.sort = v))
        />
    }
}

#[component]
pub fn FilesEditor() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    view! {
        <Section title="Editor">
            <Row
                label="Keep every opened file as a tab"
                hint="Off: a single click opens a preview tab (italic) that the next click replaces; edit it or double-click its tab to keep it"
            >
                <PrefToggle key="autoPinTabs" />
            </Row>
        </Section>
        <Section title="Source control">
            <Row label="Branch graph column" hint="This branch's commits on their own lane, joining the base"><PrefToggle key="scmGraph" /></Row>
            <Row label="Commit hash column"><PrefToggle key="scmSha" /></Row>
            <Row label="Author column"><PrefToggle key="scmAuthor" /></Row>
            <Row label="Age column"><PrefToggle key="scmDate" /></Row>
            <Row label="Compact rows"><PrefToggle key="scmCompact" /></Row>
            <Row label="Show the base branch under the branch" hint="Its newest commits, to show where the branch forked"><PrefToggle key="scmBaseCommits" /></Row>
            <Row label="Stashes"><PrefToggle key="scmStashes" /></Row>
        </Section>
        <Section title="Terminal">
            <Row label="Scrollback" hint="0–1,000,000 lines">
                <NumField
                    value=Signal::derive(move || prefs.all.with(|m| m.get("scrollback").and_then(Value::as_f64)))
                    on_change=Callback::new(move |v: Option<f64>| prefs.set("scrollback", v.unwrap_or(10000.0) as u64))
                    unit="lines"
                    max=1_000_000.0
                    width=96.0
                />
            </Row>
            <Row label="Copy on select"><PrefToggle key="copyOnSelect" /></Row>
        </Section>
    }
}

/// Keyboard shortcuts (classic `keyboard-shortcuts-dialog.tsx`): every global shortcut with its
/// binding; Change captures the next key combo (Esc cancels), warning when another action already
/// has it; Clear unbinds; Reset restores the default. Stored in the `keybindings` pref.
#[component]
pub fn Shortcuts() -> impl IntoView {
    use crate::state::keymap::{self, Action, Combo, ACTIONS};
    let apple = crate::state::kbd::is_apple();
    // The action waiting for a key, and a captured combo held back by a conflict.
    let capturing = RwSignal::new(None::<Action>);
    let pending = RwSignal::new(None::<(Action, Combo, Vec<Action>)>);
    let commit = move |a: Action, c: &Combo, steal: &[Action]| {
        keymap::update(|m| {
            for other in steal {
                keymap::set(m, *other, None);
            }
            keymap::set(m, a, Some(c));
        });
        capturing.set(None);
        pending.set(None);
    };
    let on_key = move |a: Action, ev: web_sys::KeyboardEvent| {
        if capturing.get_untracked() != Some(a) {
            return;
        }
        ev.prevent_default();
        ev.stop_propagation();
        let plain_esc = ev.key() == "Escape" && !ev.meta_key() && !ev.ctrl_key() && !ev.alt_key();
        if plain_esc {
            capturing.set(None);
            return;
        }
        let Some(combo) = keymap::event_combo(&ev) else {
            return; // a lone modifier: keep waiting for the key
        };
        let clash = keymap::conflicts(&untrack(keymap::overrides), a, &combo, apple);
        if clash.is_empty() {
            commit(a, &combo, &[]);
        } else {
            capturing.set(None);
            pending.set(Some((a, combo, clash)));
        }
    };
    let row = move |a: Action| {
        let binding = move || keymap::binding(&keymap::overrides(), a);
        let is_default = move || keymap::is_default(&keymap::overrides(), a);
        let listening = move || capturing.get() == Some(a);
        let warn = move || {
            pending.with(|p| {
                p.as_ref().filter(|(pa, ..)| *pa == a).map(|(_, c, clash)| {
                    let names = clash
                        .iter()
                        .map(|x| x.label())
                        .collect::<Vec<_>>()
                        .join(", ");
                    (
                        c.clone(),
                        format!("{} is already used by {names}", c.display(apple)),
                    )
                })
            })
        };
        let hint = Signal::derive(move || warn().map(|(_, w)| w).unwrap_or_default());
        view! {
            <Row label=a.label() hint=hint bad=Signal::derive(move || warn().is_some())>
                {move || match warn() {
                    Some((c, _)) => {
                        let steal = pending.with_untracked(|p| p.as_ref().map(|p| p.2.clone()).unwrap_or_default());
                        view! {
                            <Button kind=ButtonKind::Danger label="Replace" on_press=Callback::new(move |_| commit(a, &c, &steal)) />
                            <Button kind=ButtonKind::Ghost label="Cancel" on_press=Callback::new(move |_| pending.set(None)) />
                        }.into_any()
                    }
                    None => view! {
                        <button
                            class="kbd-chip kbd-bind t-mono"
                            class:listening=listening
                            class:unbound=move || binding().is_none()
                            title="Click, then press the new shortcut"
                            on:click=move |_| {
                                pending.set(None);
                                capturing.update(|c| *c = if *c == Some(a) { None } else { Some(a) });
                            }
                            on:keydown=move |ev| on_key(a, ev)
                            on:blur=move |_| if capturing.get_untracked() == Some(a) { capturing.set(None) }
                        >
                            {move || if listening() {
                                "Press keys…".to_owned()
                            } else {
                                binding().map(|c| c.display(apple)).unwrap_or_else(|| "Not set".into())
                            }}
                        </button>
                        <Show when=move || binding().is_some()>
                            <button class="icon-btn" title="Clear" aria-label="Clear shortcut"
                                on:click=move |_| keymap::update(|m| keymap::set(m, a, None))>
                                <Icon ico=Ico::X size=14.0 />
                            </button>
                        </Show>
                        <Show when=move || !is_default()>
                            <button class="icon-btn" title=format!("Reset to {}", a.default_combo().display(apple))
                                aria-label="Reset shortcut"
                                on:click=move |_| keymap::update(|m| keymap::reset(m, a))>
                                <Icon ico=Ico::RefreshCw size=14.0 />
                            </button>
                        </Show>
                    }.into_any(),
                }}
            </Row>
        }
    };
    let any_custom = move || !keymap::overrides().is_empty();
    view! {
        <Section title="Global">
            {ACTIONS.into_iter().map(row).collect_view()}
        </Section>
        <Show when=any_custom>
            <div class="set-actions">
                <Button kind=ButtonKind::Ghost label="Reset all to defaults" icon=Ico::RefreshCw
                    on_press=Callback::new(move |_| {
                        pending.set(None);
                        keymap::update(keymap::reset_all);
                    }) />
            </div>
        </Show>
    }
}

const CHANNELS: &[(&str, &str)] = &[
    ("inbox", "Inbox"),
    ("desktop", "Desktop"),
    ("sound", "Sound"),
];

const KINDS: &[(&str, &str)] = &[
    ("needsYou", "Needs you (permission, question, plan)"),
    ("failed", "Failed (agent error, CI failed)"),
    ("finished", "Finished"),
    ("host", "Host storage & security"),
    ("updates", "Updates available"),
    ("pairing", "Pairing requests"),
];

#[component]
pub fn Notifications() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let keep = vec![
        SelectOption::new("7", "7 days"),
        SelectOption::new("30", "30 days"),
        SelectOption::new("90", "90 days"),
        SelectOption::new("forever", "Forever"),
    ];
    let deliver = move |kind: &str, ch: &str| {
        prefs.all.with(|m| {
            m.get("deliver")
                .and_then(|d| d.get(kind))
                .and_then(|r| r.get(ch))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
    };
    let set_deliver = move |kind: &'static str, ch: &'static str, on: bool| {
        prefs.all.update(|m| {
            let d = m.entry("deliver").or_insert_with(|| json!({}));
            if !d.get(kind).is_some_and(Value::is_object) {
                d[kind] = json!({});
            }
            d[kind][ch] = json!(on);
        });
    };
    view! {
        <Section title="Inbox">
            <Row label="Keep notifications for" hint="Everything below lands in the Inbox first; toasts and OS alerts are copies">
                <Select
                    options=keep
                    value=Signal::derive(move || prefs.text("keepDays"))
                    on_change=Callback::new(move |v: String| prefs.set("keepDays", v))
                />
            </Row>
            <Row label="Badge the rail with">
                <PrefSeg key="railBadge" options=&[("attention", "Needs you + failures"), ("unread", "All unread"), ("none", "Nothing")] />
            </Row>
        </Section>
        <Section title="Toasts">
            <Row label="Show toasts for" hint="Hovering a toast holds it; every toast is also kept in the Inbox">
                <Seg
                    options=opts(&[("3", "3s"), ("5", "5s"), ("8", "8s"), ("15", "15s"), ("0", "Until dismissed")])
                    value=Signal::derive(move || (prefs.toast_ms() / 1000).to_string())
                    on_change=Callback::new(move |v: String| prefs.set("toastSeconds", v.parse::<u32>().unwrap_or(5)))
                />
            </Row>
        </Section>
        <Section title="Deliver by type">
            <div class="set-table-wrap">
                <table class="set-table">
                    <thead>
                        <tr>
                            <th></th>
                            {CHANNELS.iter().map(|(_, l)| view! { <th class="t-label">{*l}</th> }).collect_view()}
                        </tr>
                    </thead>
                    <tbody>
                        {KINDS
                            .iter()
                            .map(|(k, label)| view! {
                                <tr>
                                    <td class="set-table-name">{*label}</td>
                                    {CHANNELS
                                        .iter()
                                        .map(|(c, cl)| view! {
                                            <td class="set-table-cell">
                                                <Toggle
                                                    value=Signal::derive(move || deliver(k, c))
                                                    on_change=Callback::new(move |v: bool| set_deliver(k, c, v))
                                                    label=format!("{label}: {cl}")
                                                />
                                            </td>
                                        })
                                        .collect_view()}
                                </tr>
                            })
                            .collect_view()}
                        // Not a kind: it decides whether the ones above count for these sessions.
                        <tr data-set-row="Plugin sessions">
                            <td class="set-table-name">"Plugin sessions (all of the above, for sessions plugins start)"</td>
                            <td></td>
                            <td class="set-table-cell">
                                <Toggle
                                    value=Signal::derive(move || prefs.flag("notifyPluginSessions"))
                                    on_change=Callback::new(move |v: bool| prefs.set("notifyPluginSessions", v))
                                    label="Plugin sessions: Desktop"
                                />
                            </td>
                            <td></td>
                        </tr>
                    </tbody>
                </table>
            </div>
        </Section>
        <Section title="This device">
            <Row label="OS notifications" hint="OS alerts while Frogg isn't focused">
                <NotifyPermission />
            </Row>
            <Row label="Play sound"><PrefToggle key="playSound" /></Row>
            <Row label="Quiet hours" hint="Hold OS alerts; Inbox still records">
                <TextField
                    value=Signal::derive(move || prefs.text("quietFrom"))
                    on_change=Callback::new(move |v: String| prefs.set("quietFrom", v))
                    label="Quiet hours from"
                    width=70.0
                    mono=true
                />
                <span class="faint">"–"</span>
                <TextField
                    value=Signal::derive(move || prefs.text("quietTo"))
                    on_change=Callback::new(move |v: String| prefs.set("quietTo", v))
                    label="Quiet hours to"
                    width=70.0
                    mono=true
                />
            </Row>
        </Section>
        {crate::state::notify::mobile().then(|| view! { <AgentNotifySection /> })}
    }
}

/// Agent notifications on the phone (state/notify.rs, native/alerts.rs): local notifications
/// raised from the live host connections. Per-session muting lives in the session menu and
/// applies on every platform; desktop otherwise follows "Deliver by type".
#[component]
fn AgentNotifySection() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let hint = match crate::native::platform() {
        crate::native::Platform::Android => {
            "Stays connected in the background (an ongoing \"Connected\" notification) to alert you"
        }
        _ => "iOS can't keep hosts connected in the background: alerts arrive only while Frogg is running",
    };
    let muted = move || prefs.get::<Vec<String>>("notifyMuted").len();
    view! {
        <Section title="Agent notifications">
            <Row label="Notify me about agents" hint=hint>
                <PrefToggle key="notifyEnabled" />
            </Row>
            <Show when=move || prefs.flag("notifyEnabled")>
                <Row label="Agent finished"><PrefToggle key="notifyFinished" /></Row>
                <Row label="Needs permission"><PrefToggle key="notifyPermission" /></Row>
                <Row label="Error"><PrefToggle key="notifyError" /></Row>
                <Row label="Sessions plugins start"><PrefToggle key="notifyPluginSessions" /></Row>
            </Show>
            <Show when=move || { muted() > 0 }>
                <Row label="Muted sessions" hint=Signal::derive(move || format!("{} muted from the session menu", muted()))>
                    <Button kind=ButtonKind::Ghost label="Unmute all"
                        on_press=Callback::new(move |_| prefs.set("notifyMuted", Vec::<String>::new())) />
                </Row>
            </Show>
        </Section>
    }
}

/// Whether OS notifications are allowed on this device, with a button to ask.
#[component]
fn NotifyPermission() -> impl IntoView {
    let allowed = RwSignal::new(None::<bool>);
    let check = move || {
        leptos::task::spawn_local(async move {
            allowed.set(Some(crate::native::notify_permission().await));
        });
    };
    // The web reads the state without prompting; the shell asks the OS when undecided.
    if crate::native::is_tauri() {
        check();
    } else {
        allowed.set(Some(
            web_sys::Notification::permission() == web_sys::NotificationPermission::Granted,
        ));
    }
    move || {
        match allowed.get() {
        Some(true) => view! { <Pill text="allowed" tint="mint" /> }.into_any(),
        _ => view! { <Button label="Allow notifications" on_press=Callback::new(move |_| check()) /> }
            .into_any(),
    }
    }
}

/// A live sample of what a design pick changes (ui-next `DesignOptions.tsx` previews), for
/// the picks whose components live here; the rest show in the app as you change them.
fn design_preview(key: &str) -> Option<AnyView> {
    use crate::shell::toast::{Toast, ToastKind};
    let app = crate::state::get();
    let prefs = app.prefs;
    match key {
        "buttonStyle" => Some(
            view! {
                <Button kind=ButtonKind::Primary label="Create session" icon=Ico::Plus />
                <Button kind=ButtonKind::Primary label="Approve" kbd="⌘↵" />
                <Button label="Cancel" />
                <Button kind=ButtonKind::Danger label="Deny" />
                <Button label="Refresh" icon=Ico::RefreshCw />
            }
            .into_any(),
        ),
        "logoMotion" => Some(
            view! {
                <crate::components::Logo size=48.0 motion=Signal::derive(move || prefs.text("logoMotion")) />
                <crate::components::Logo size=26.0 motion=Signal::derive(move || prefs.text("logoMotion")) />
                <span class="faint">"Hover or click the gems."</span>
            }
            .into_any(),
        ),
        "toastStyle" => Some(
            view! {
                <Button label="Show done" on_press=Callback::new(move |_| {
                    app.toasts.push(Toast::new(ToastKind::Done, "Fix flaky session list finished").detail("Ready to review"));
                }) />
                <Button label="Needs you" on_press=Callback::new(move |_| {
                    app.toasts.push(Toast::new(ToastKind::Needs, "Release notes needs you"));
                }) />
                <Button label="Error" on_press=Callback::new(move |_| {
                    app.toasts.push(Toast::new(ToastKind::Error, "Agent crashed").detail("exit code 137 while running npm test"));
                }) />
            }
            .into_any(),
        ),
        "shapeLang" => Some(view! { <super::design_previews::ShapePreview /> }.into_any()),
        "stateStyle" => Some(view! { <super::design_previews::StateCards /> }.into_any()),
        "subworkStyle" => Some(view! { <super::design_previews::SubWorkPreview /> }.into_any()),
        "textReveal" => Some(view! { <super::design_previews::StreamPreview /> }.into_any()),
        "headingReveal" => Some(view! { <super::design_previews::HeadingPreview /> }.into_any()),
        _ => None,
    }
}

type Opts = &'static [(&'static str, &'static str)];

const DESIGN: &[(&str, &str, Opts)] = &[
    (
        "Primary button style",
        "buttonStyle",
        &[
            ("gradient", "Gradient"),
            ("solid", "A Flat cyan"),
            ("mint", "B Flat mint"),
            ("outline", "C Outline"),
            ("bar", "D Accent bar"),
            ("bracket", "E Brackets"),
            ("tint", "F Wash"),
        ],
    ),
    (
        "Logo motion",
        "logoMotion",
        &[
            ("none", "None"),
            ("ripple", "Ripple"),
            ("split", "Split"),
            ("sweep", "Sweep"),
            ("turn", "Turn"),
        ],
    ),
    (
        "Shape language",
        "shapeLang",
        &[
            ("chamfer", "A Chamfer"),
            ("bar", "B Edge bar"),
            ("brackets", "C Brackets"),
            ("tab", "D Notch tab"),
            ("soft", "E Soft"),
            ("hud", "F HUD"),
        ],
    ),
    (
        "Toast style",
        "toastStyle",
        &[
            ("bracket", "A Bracket"),
            ("hud", "B HUD"),
            ("facet", "C Facet"),
        ],
    ),
    (
        "Session state card",
        "stateStyle",
        &[
            ("edge", "A Edge"),
            ("bracket", "B Bracket"),
            ("banner", "C Banner"),
        ],
    ),
    (
        "Sub-work indicator",
        "subworkStyle",
        &[
            ("chip", "A Count chip"),
            ("dots", "B Mini-glyph dots"),
            ("tree", "C Tree"),
        ],
    ),
    (
        "Streaming text reveal",
        "textReveal",
        &[
            ("none", "Off"),
            ("fade", "Word fade"),
            ("blur", "Blur-in"),
            ("caret", "Caret"),
            ("scramble", "Scramble"),
            ("wipe", "Wipe"),
            ("slide", "Slide"),
            ("type", "Typewriter"),
            ("glow", "Glow"),
        ],
    ),
    (
        "Heading reveal",
        "headingReveal",
        &[
            ("none", "Off"),
            ("stagger", "Letter stagger"),
            ("scramble", "Scramble"),
            ("wipe", "Wipe"),
        ],
    ),
];

/// Prototype picks kept on this device, each with its live preview (ui-next `DesignOptions.tsx`).
#[component]
pub fn DesignOptions() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    view! {
        <Note>"Prototype picks, applied app-wide as you change them and kept on this device."</Note>
        {DESIGN
            .iter()
            .map(|(title, key, options)| {
                let key = *key;
                view! {
                    <Section title=*title>
                        <Block>
                            <div class="chips">
                                {options
                                    .iter()
                                    .map(|(v, l)| view! {
                                        <button
                                            class="choice"
                                            class:on=move || prefs.text(key) == *v
                                            on:click=move |_| prefs.set(key, *v)
                                        >
                                            {*l}
                                        </button>
                                    })
                                    .collect_view()}
                            </div>
                        </Block>
                        {design_preview(key).map(|p| view! { <Block><div class="design-preview">{p}</div></Block> })}
                    </Section>
                }
            })
            .collect_view()}
        <Section title="Reset">
            <Block>
                <Button
                    label="Restore shipping defaults"
                    kind=ButtonKind::Ghost
                    on_press=Callback::new(move |_| {
                        let d = crate::state::prefs::defaults();
                        prefs.all.update(|m| {
                            for (_, key, _) in DESIGN {
                                if let Some(v) = d.get(*key) {
                                    m.insert((*key).to_owned(), v.clone());
                                }
                            }
                        });
                    })
                />
            </Block>
        </Section>
    }
}

/// Per-provider override of "Expand reasoning" (#145): shows the effective state, so an
/// untouched provider reads Expanded while the global toggle is on. Only the providers the active
/// host has, and any already set: the choice is the device's, for all its hosts.
#[component]
fn ReasoningOverrides() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let cfg = crate::state::config::get();
    let shown = Memo::new(move |_| {
        crate::state::prefs::REASONING_PROVIDERS
            .iter()
            .copied()
            .filter(|p| {
                cfg.providers
                    .with(|s| crate::state::config::on_host(s.as_ref(), p))
                    || !prefs.reasoning_override(p).is_empty()
            })
            .collect::<Vec<_>>()
    });
    view! {
        <For
            each=move || shown.get()
            key=|p| *p
            children=move |p| view! {
                <Row label=format!("Reasoning · {}", crate::views::chat::provider_label(p))>
                    <Seg
                        options=opts(&[("open", "Expanded"), ("closed", "Collapsed")])
                        value=Signal::derive(move || if prefs.reasoning_open(p) { "open".to_owned() } else { "closed".to_owned() })
                        on_change=Callback::new(move |v: String| prefs.set_reasoning_override(p, &v))
                    />
                </Row>
            }
        />
    }
}
