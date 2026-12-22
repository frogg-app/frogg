//! `reply-preview.ts`: the short plain-text preview of a reply that notifications show.

use regex::Regex;
use std::sync::LazyLock;

const MAX_CHARS: usize = 200;

static RULES: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
    let rule = |pattern: &str| Regex::new(pattern).expect("a valid pattern");
    [
        (rule(r"(?s)```.*?(?:```|\z)"), " "),
        (rule(r"!?\[([^\]]*)\]\([^)]*\)"), "$1"),
        (
            rule(r"(?m)^\s{0,3}(?:#{1,6}\s+|>\s?|[-*+]\s+|\d+\.\s+)"),
            "",
        ),
        (rule(r"\*\*|__|~~|`"), ""),
        (rule(r"\s+"), " "),
    ]
});

/// Code blocks dropped, light markdown stripped, whitespace collapsed, cut to 200 characters.
pub(super) fn of(text: &str) -> Option<String> {
    let mut plain = text.to_string();
    for (pattern, with) in RULES.iter() {
        plain = pattern.replace_all(&plain, *with).into_owned();
    }
    let plain = plain.trim();
    if plain.chars().count() <= MAX_CHARS {
        return (!plain.is_empty()).then(|| plain.to_string());
    }
    let cut: String = plain.chars().take(MAX_CHARS - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

#[cfg(test)]
#[test]
fn a_preview_is_short_plain_text() {
    let reply = "## Done\n\n- **Fixed** [the bug](a.rs)\n```rs\nlet x;\n```\nRun `make`";
    assert_eq!(of(reply).unwrap(), "Done Fixed the bug Run make");
    assert_eq!(of("```\nonly code"), None);
    let long = of(&"é".repeat(300)).unwrap();
    assert_eq!((long.chars().count(), long.ends_with('…')), (200, true));
}
