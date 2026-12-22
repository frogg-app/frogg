//! Ranks sessions by how well a search matches the names attached to them, as Node does
//! (`agent-history-search.ts`, `search/text-match.ts`): every word has to match some name, and
//! a small typo is forgiven.

use serde_json::{json, Value};

/// How well a word matches a name; the lower, the better.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Score {
    tier: Tier,
    /// In characters.
    offset: usize,
    spread: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Tier {
    Exact,
    WholeWord,
    Prefix,
    WordStart,
    Substring,
    /// Its characters in order, with others between them.
    Subsequence,
    Typo,
}

/// One lowercase character per character, so offsets hold for the text as it is shown.
fn fold(text: &str) -> Vec<char> {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

fn in_word(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

fn substring(query: &[char], text: &[char]) -> Option<Score> {
    let hits = text.windows(query.len()).enumerate();
    hits.filter(|(_, w)| *w == query)
        .map(|(offset, _)| {
            let starts = offset == 0 || !in_word(text[offset - 1]);
            let ends = text.get(offset + query.len()).is_none_or(|c| !in_word(*c));
            let tier = match (starts, ends) {
                (true, true) => Tier::WholeWord,
                _ if offset == 0 => Tier::Prefix,
                (true, false) => Tier::WordStart,
                _ => Tier::Substring,
            };
            Score {
                tier,
                offset,
                spread: 0,
            }
        })
        .min()
}

/// Where the characters of `query` are in `text`, in order.
fn subsequence(query: &[char], text: &[char]) -> Option<Vec<usize>> {
    let mut left = query.iter();
    let mut wanted = left.next()?;
    let mut at = Vec::with_capacity(query.len());
    for (index, c) in text.iter().enumerate() {
        if c != wanted {
            continue;
        }
        at.push(index);
        match left.next() {
            Some(next) => wanted = next,
            None => return Some(at),
        }
    }
    None
}

/// The edits from `a` to `b` (a swap of neighbours is one), when there are at most `budget`.
fn distance(a: &[char], b: &[char], budget: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > budget {
        return None;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut cost = (row[j - 1] + 1)
                .min(previous[j] + 1)
                .min(previous[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cost = cost.min(before[j - 2] + 1);
            }
            row.push(cost);
        }
        if row.iter().all(|cost| *cost > budget) {
            return None;
        }
        before = std::mem::replace(&mut previous, row);
    }
    previous.last().copied().filter(|d| *d <= budget)
}

/// True when the two differ by one swap of neighbours.
fn swapped(a: &[char], b: &[char]) -> bool {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    a.len() == b.len()
        && same + 1 < a.len()
        && a[same] == b[same + 1]
        && a[same + 1] == b[same]
        && a[same + 2..] == b[same + 2..]
}

/// The word of `text` that `query` misspells. Short words are only forgiven a swap: with
/// another letter `main` would be `mail` too.
fn typo(query: &[char], text: &[char]) -> Option<Score> {
    let budget = match query.len() {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    let mut best: Option<Score> = None;
    let mut start = 0;
    for word in text.split(|c| !in_word(*c)) {
        let offset = start;
        start += word.len() + 1;
        // Its beginnings too, for a typo in a word that is not finished.
        for end in [word.len(), query.len(), query.len() + budget] {
            let part = &word[..end.min(word.len())];
            let spread = if query.len() == 4 {
                swapped(query, part).then_some(1)
            } else {
                distance(query, part, budget)
            };
            let score = spread.map(|spread| Score {
                tier: Tier::Typo,
                offset,
                spread,
            });
            best = best.into_iter().chain(score).min();
        }
    }
    best
}

fn score(query: &[char], text: &[char]) -> Option<Score> {
    if query == text {
        return Some(Score {
            tier: Tier::Exact,
            offset: 0,
            spread: 0,
        });
    }
    substring(query, text)
        .or_else(|| {
            let at = subsequence(query, text)?;
            Some(Score {
                tier: Tier::Subsequence,
                offset: at[0],
                spread: at[at.len() - 1] - at[0] + 1,
            })
        })
        .or_else(|| typo(query, text))
}

/// The characters of `text` a score is about, as (start, end).
fn spans(query: &[char], text: &[char], score: &Score) -> Vec<(usize, usize)> {
    match score.tier {
        Tier::Exact => vec![(0, text.len())],
        Tier::Subsequence => subsequence(query, text)
            .unwrap_or_default()
            .into_iter()
            .map(|at| (at, at + 1))
            .collect(),
        // The wrong letters are not there to point at: the whole word.
        Tier::Typo => {
            let word = text[score.offset..].iter().take_while(|c| in_word(**c));
            vec![(score.offset, score.offset + word.count())]
        }
        _ => vec![(score.offset, score.offset + query.len())],
    }
}

/// A name that is searched, with what `searchMatches` calls it.
pub type Field<'a> = (&'static str, &'a str);

/// A session the search found by its names.
pub struct Found {
    /// `searchScore`: the lower, the better.
    pub score: usize,
    /// `searchMatches`: where the words are, in UTF-16 offsets.
    pub matches: Vec<Value>,
}

/// The words of a search.
pub struct Query(Vec<Vec<char>>);

impl Query {
    /// None when it has no words.
    pub fn new(query: &str) -> Option<Self> {
        let words: Vec<_> = query.split_whitespace().map(fold).collect();
        (!words.is_empty()).then_some(Self(words))
    }

    /// Matches the names of a session; those first in `fields` win a tie. None unless every
    /// word matches one.
    pub fn find(&self, fields: &[Field]) -> Option<Found> {
        let texts: Vec<_> = fields.iter().map(|(_, text)| fold(text)).collect();
        let mut total = 0;
        let mut marked: Vec<Vec<(usize, usize)>> = vec![Vec::new(); fields.len()];
        for word in &self.0 {
            let scores = texts.iter().enumerate();
            let (best, rank) = scores
                .filter_map(|(rank, text)| Some((score(word, text)?, rank)))
                .min()?;
            total += best.tier as usize * 1000 + rank * 100 + best.offset.min(99);
            marked[rank].extend(spans(word, &texts[rank], &best));
        }
        let matches = fields
            .iter()
            .zip(marked)
            .filter(|(_, spans)| !spans.is_empty())
            .map(|((field, text), spans)| json!({ "field": field, "ranges": ranges(text, spans) }))
            .collect();
        Some(Found {
            score: total,
            matches,
        })
    }
}

/// Spans of characters as UTF-16 ranges, those that touch merged.
fn ranges(text: &str, mut spans: Vec<(usize, usize)>) -> Vec<Value> {
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let units = |from: usize, to: usize| -> usize {
        let chars = text.chars().skip(from).take(to - from);
        chars.map(char::len_utf16).sum()
    };
    merged
        .into_iter()
        .map(|(s, e)| json!({ "start": units(0, s), "length": units(s, e) }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier(query: &str, text: &str) -> Option<Tier> {
        score(&fold(query), &fold(text)).map(|s| s.tier)
    }

    #[test]
    fn better_matches_come_first() {
        for (query, text, expected) in [
            ("Alpha", "alpha", Some(Tier::Exact)),
            ("beta", "alpha beta 3", Some(Tier::WholeWord)),
            ("alp", "alpha beta", Some(Tier::Prefix)),
            ("bet", "alpha beta", Some(Tier::WordStart)),
            ("eta", "alpha beta", Some(Tier::Substring)),
            ("frogaby", "frogg-babysit", Some(Tier::Subsequence)),
            ("recieve", "receive mail", Some(Tier::Typo)),
            // The beginning of a longer word.
            ("confug", "configuration", Some(Tier::Typo)),
            ("mian", "the main one", Some(Tier::Typo)),
            // Four letters are only forgiven a swap, three nothing.
            ("maid", "the main one", None),
            ("teh", "the main one", None),
            ("payments", "alpha beta", None),
        ] {
            assert_eq!(tier(query, text), expected, "{query} in {text}");
        }
        assert_eq!(distance(&fold("abcd"), &fold("badc"), 2), Some(2));
        assert_eq!(distance(&fold("abcdef"), &fold("uvwxyz"), 2), None);
    }

    #[test]
    fn every_word_matches_some_name() {
        let fields = [
            ("workspace", "Stripe"),
            ("title", "Alpha beta 3"),
            ("branch", "main"),
            ("project", ""),
        ];
        let find = |query: &str| Query::new(query).unwrap().find(&fields);
        for query in ["alpha 3", "3 alpha", "stripe main", "BETA"] {
            assert!(find(query).is_some(), "{query}");
        }
        assert!(find("alpha payments").is_none());
        assert!(Query::new("  ").is_none());
        let found = find("3 alpha main").unwrap();
        assert_eq!(
            json!(found.matches),
            json!([
                { "field": "title", "ranges": [{ "start": 0, "length": 5 }, { "start": 11, "length": 1 }] },
                { "field": "branch", "ranges": [{ "start": 0, "length": 4 }] },
            ])
        );
        // Whole words in the title (1000 + 100 + offset), then the exact branch.
        assert_eq!(found.score, 1111 + 1100 + 200);
        let wide = Query::new("beta")
            .unwrap()
            .find(&[("title", "\u{1f438} beta")]);
        assert_eq!(
            wide.unwrap().matches[0]["ranges"],
            json!([{ "start": 3, "length": 4 }])
        );
    }
}
