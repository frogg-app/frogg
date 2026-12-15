//! Interface strings by language (#122). Each language is a `locales/<code>.txt` file of
//! `key = value` lines compiled into the binary; `{name}` marks a placeholder. English is the
//! source: every other file must carry exactly its keys and placeholders (enforced by the tests
//! below), and a missing key falls back to English, then to the key itself.
//!
//! Adding a string: add the key to `en.txt` and to every other locale file (an English value is
//! acceptable until translated), then read it with [`t`] / [`t_with`] inside a reactive closure
//! so it follows Settings → Appearance → Language.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The locale files, by the codes `state::look::LANGUAGES` offers.
const SOURCES: &[(&str, &str)] = &[
    ("en", include_str!("locales/en.txt")),
    ("de", include_str!("locales/de.txt")),
    ("es", include_str!("locales/es.txt")),
    ("fr", include_str!("locales/fr.txt")),
    ("it", include_str!("locales/it.txt")),
    ("ja", include_str!("locales/ja.txt")),
    ("ko", include_str!("locales/ko.txt")),
    ("pt-BR", include_str!("locales/pt-BR.txt")),
    ("zh-CN", include_str!("locales/zh-CN.txt")),
];

type Table = HashMap<&'static str, &'static str>;

fn parse(src: &'static str) -> Table {
    src.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect()
}

fn tables() -> &'static HashMap<&'static str, Table> {
    static T: OnceLock<HashMap<&'static str, Table>> = OnceLock::new();
    T.get_or_init(|| SOURCES.iter().map(|(c, s)| (*c, parse(s))).collect())
}

/// `key` in `lang`, else English, else the key.
pub fn tr(lang: &str, key: &'static str) -> &'static str {
    let t = tables();
    t.get(lang)
        .and_then(|m| m.get(key))
        .or_else(|| t.get("en").and_then(|m| m.get(key)))
        .copied()
        .unwrap_or(key)
}

/// `key` in `lang` with each `{name}` replaced by its value.
pub fn tr_with(lang: &str, key: &'static str, args: &[(&str, &str)]) -> String {
    let mut s = tr(lang, key).to_owned();
    for (n, v) in args {
        s = s.replace(&format!("{{{n}}}"), v);
    }
    s
}

/// The interface language (reactive: tracks the `language` device pref).
pub fn lang() -> &'static str {
    crate::state::look::known_language(&crate::state::look::language(crate::state::get().prefs))
}

/// `key` in the interface language (reactive).
pub fn t(key: &'static str) -> &'static str {
    tr(lang(), key)
}

/// `key` in the interface language with placeholders filled (reactive).
#[allow(dead_code)] // for the first parameterised string
pub fn t_with(key: &'static str, args: &[(&str, &str)]) -> String {
    tr_with(lang(), key, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn placeholders(s: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = s;
        while let Some(i) = rest.find('{') {
            let Some(j) = rest[i..].find('}') else { break };
            out.insert(rest[i + 1..i + j].to_owned());
            rest = &rest[i + j + 1..];
        }
        out
    }

    #[test]
    fn every_offered_language_has_a_file() {
        for (code, _) in crate::state::look::LANGUAGES {
            assert!(tables().contains_key(code), "no locale file for {code}");
        }
        assert_eq!(SOURCES.len(), crate::state::look::LANGUAGES.len());
    }

    #[test]
    fn locales_match_english_keys_and_placeholders() {
        let en = &tables()["en"];
        for (code, src) in SOURCES {
            let m = parse(src);
            let lines = src
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                .count();
            assert_eq!(lines, m.len(), "{code}: duplicate or malformed lines");
            let keys: BTreeSet<_> = m.keys().collect();
            let want: BTreeSet<_> = en.keys().collect();
            assert_eq!(keys, want, "{code}: keys differ from en");
            for (k, v) in &m {
                assert!(!v.is_empty(), "{code}: {k} is empty");
                assert_eq!(
                    placeholders(v),
                    placeholders(en[k]),
                    "{code}: {k} placeholders"
                );
            }
        }
    }

    #[test]
    fn falls_back_to_english_then_key() {
        assert_eq!(tr("de", "tool.settings"), "Einstellungen");
        assert_eq!(tr("xx", "tool.settings"), "Settings");
        assert_eq!(tr("de", "no.such.key"), "no.such.key");
        assert_eq!(tr_with("en", "no.{a}", &[("a", "b")]), "no.b");
    }

    #[test]
    fn every_tool_has_a_string() {
        for t in crate::shell::tools::TOOLS {
            assert_eq!(tr("en", crate::shell::tools::key(t.id)), t.label);
        }
    }
}
