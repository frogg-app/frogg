//! A provider's logo, small and grey (#217: the session list subtitle and anything that names a
//! provider without its label). Unknown providers draw nothing, never initials.

use leptos::prelude::*;

const CLAUDE: &str = include_str!("../../assets/providers/claude.svg");
const CODEX: &str = include_str!("../../assets/providers/codex.svg");
const GEMINI: &str = include_str!("../../assets/providers/gemini.svg");
const ANTIGRAVITY: &str = include_str!("../../assets/providers/antigravity.svg");
const OPENCODE: &str = include_str!("../../assets/providers/opencode.svg");

/// The inline SVG for a provider id (`claude`, `claude-acp`, `codex`, …), if one ships.
pub fn provider_svg(provider: &str) -> Option<&'static str> {
    let p = provider.to_ascii_lowercase();
    let base = p.strip_suffix("-acp").unwrap_or(&p);
    Some(match base {
        "claude" | "anthropic" => CLAUDE,
        "codex" | "openai" => CODEX,
        "gemini" => GEMINI,
        "antigravity" => ANTIGRAVITY,
        "opencode" => OPENCODE,
        _ => return None,
    })
}

#[component]
pub fn ProviderMark(#[prop(into)] provider: String) -> impl IntoView {
    provider_svg(&provider).map(|svg| {
        view! { <span class="prov-mark" title=provider.clone() aria-label=provider.clone() inner_html=svg></span> }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_and_unknown() {
        assert!(super::provider_svg("claude").is_some());
        assert!(super::provider_svg("codex-acp").is_some());
        assert!(super::provider_svg("mystery").is_none());
    }
}
