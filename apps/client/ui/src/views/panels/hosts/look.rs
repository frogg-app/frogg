//! Host appearance card in the host detail: rename, sidebar colour and sidebar badge (#128).
//! Everything here is per-device, saved with the host entry (`frogg-next.hosts.v1`), the
//! same place the host's name already lives; the daemon is not involved.

use leptos::prelude::*;

use crate::components::{Cut, Seg};
use crate::state::hosts::{HostAppearance, HostBadge, HOST_COLOR_NAMES};
use crate::views::sessions::hashed_host_color;
use crate::views::settings::kit::TextField;

/// Swatch choices: automatic first, then the pinned theme colours.
pub fn color_choices() -> Vec<(Option<&'static str>, &'static str)> {
    std::iter::once((None, "Automatic"))
        .chain(HOST_COLOR_NAMES.iter().map(|c| (Some(*c), *c)))
        .collect()
}

pub const BADGE_CHOICES: [(HostBadge, &str); 3] = [
    (HostBadge::Name, "Name"),
    (HostBadge::Icon, "Icon"),
    (HostBadge::Hidden, "Hidden"),
];

/// A trimmed new name, or None when the rename should be ignored.
pub fn clean_name(raw: &str, current: &str) -> Option<String> {
    let n = raw.trim();
    (!n.is_empty() && n != current).then(|| n.to_owned())
}

#[component]
pub fn HostLook(#[prop(into)] host_id: String) -> impl IntoView {
    let app = crate::state::get();
    let hid = StoredValue::new(host_id);
    let host = Memo::new(move |_| app.hosts.find(&hid.get_value()));
    let name = Signal::derive(move || host.get().map(|h| h.name).unwrap_or_default());
    let look = Signal::derive(move || host.get().map(|h| h.look()).unwrap_or_default());
    let rename = Callback::new(move |v: String| {
        if let Some(n) = clean_name(&v, &name.get_untracked()) {
            app.hosts.rename(&hid.get_value(), &n);
        }
    });
    let set = move |patch: &dyn Fn(&mut HostAppearance)| {
        let mut l = look.get_untracked();
        patch(&mut l);
        app.hosts.set_appearance(&hid.get_value(), l);
    };
    let auto = hashed_host_color(&hid.get_value());
    view! {
        <Cut size=10.0 flip=true class="hd-card">
            <span class="hd-card-t">"Appearance"</span>
            <div class="hl-row">
                <span class="t-label">"Name"</span>
                <TextField value=name on_change=rename width=200.0 />
            </div>
            <div class="hl-row">
                <span class="t-label">"Colour"</span>
                <div class="hl-swatches" role="radiogroup" aria-label="Host colour">
                    {color_choices()
                        .into_iter()
                        .map(|(c, label)| {
                            let css = c.map(|c| format!("var(--{c})")).unwrap_or_else(|| auto.clone());
                            let on = move || look.get().color.as_deref() == c;
                            view! {
                                <button
                                    class="hl-swatch"
                                    class:auto=c.is_none()
                                    class:on=on
                                    style=format!("--sw:{css}")
                                    role="radio"
                                    aria-checked=move || on().to_string()
                                    aria-label=label
                                    title=label
                                    on:click=move |_| set(&|l| l.color = c.map(str::to_owned))
                                ></button>
                            }
                        })
                        .collect_view()}
                </div>
            </div>
            <div class="hl-row">
                <span class="t-label">"Sidebar badge"</span>
                <Seg
                    options=BADGE_CHOICES.iter().map(|(b, l)| (b.id().to_owned(), (*l).to_owned())).collect()
                    value=Signal::derive(move || look.get().badge.id().to_owned())
                    on_change=Callback::new(move |v: String| set(&|l| l.badge = HostBadge::parse(&v)))
                />
            </div>
            <span class="muted">"Shown on this device only."</span>
        </Cut>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_trims_and_ignores_noops() {
        assert_eq!(clean_name("  box ", "old").as_deref(), Some("box"));
        assert_eq!(clean_name("   ", "old"), None);
        assert_eq!(clean_name("old", "old"), None);
    }

    #[test]
    fn choices_cover_palette_and_badges() {
        let c = color_choices();
        assert_eq!(c[0].0, None);
        assert_eq!(c.len(), HOST_COLOR_NAMES.len() + 1);
        let ids: Vec<_> = BADGE_CHOICES.iter().map(|(b, _)| b.id()).collect();
        assert_eq!(ids, ["name", "icon", "hidden"]);
    }
}
