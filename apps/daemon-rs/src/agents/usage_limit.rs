//! Usage-limit detection and auto-resume timing, ported from
//! `agent/usage-limit.ts` and `agent/usage-limit-auto-resume.ts`.
//!
//! Recognises provider usage-limit text and pulls a reset time out of it when
//! one is stated: Claude's `usage limit reached|<epoch>` and `resets 3pm (UTC)`,
//! Codex's `try again in 2 hours 5 minutes`. Wall-clock resets in a named zone
//! other than UTC, and free-form absolute dates, count as a limit with an
//! unknown reset (the resume then waits the default 30 minutes).

use regex::Regex;
use std::sync::OnceLock;

pub const GRACE_MS: i64 = 60_000;
pub const UNKNOWN_RESET_MS: i64 = 30 * 60_000;
pub const MAX_ATTEMPTS: u32 = 6;
pub const MAX_NOTICE_CHARS: usize = 400;
pub const RESUME_PROMPT: &str = "Your usage limit has reset. Continue where you left off; if the previous task is already complete, say so briefly.";

const MINUTE_MS: i64 = 60_000;

fn patterns() -> &'static [Regex] {
    static P: OnceLock<Vec<Regex>> = OnceLock::new();
    P.get_or_init(|| {
        [
            r"(?i)usage limit (?:reached|exceeded)",
            r"(?i)(?:hit|reached) your (?:usage |session |weekly )?limit",
            r"(?i)\busage_limit_(?:reached|exceeded)\b",
            r"\busageLimitExceeded\b",
            r"(?i)out of (?:extra )?usage",
            r"(?i)rate limit (?:reached|exceeded) for (?:your )?(?:plan|subscription)",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    })
}

/// `Some(reset)` when `text` reports a usage limit; `reset` is the reset time
/// in epoch milliseconds when stated.
pub fn detect(text: &str, now_ms: i64) -> Option<Option<i64>> {
    if !patterns().iter().any(|p| p.is_match(text)) {
        return None;
    }
    Some(reset_time(text, now_ms))
}

fn reset_time(text: &str, now_ms: i64) -> Option<i64> {
    let epoch = Regex::new(r"(?i)usage limit reached\|(\d{10,13})").unwrap();
    if let Some(m) = epoch.captures(text) {
        let value: i64 = m[1].parse().ok()?;
        return Some(if value < 1_000_000_000_000 {
            value * 1000
        } else {
            value
        });
    }
    let relative = Regex::new(r"(?i)(?:try again|resets?) in ([^.\n]+)").unwrap();
    if let Some(m) = relative.captures(text) {
        let ms = parse_duration(&m[1]);
        if ms > 0 {
            return Some(now_ms + ms);
        }
    }
    clock_time_utc(text, now_ms)
}

fn parse_duration(input: &str) -> i64 {
    let units: [(&str, i64); 4] = [
        (r"(?i)(\d+)\s*d(?:ays?)?\b", 24 * 60 * MINUTE_MS),
        (r"(?i)(\d+)\s*h(?:ours?|rs?)?\b", 60 * MINUTE_MS),
        (r"(?i)(\d+)\s*m(?:in(?:ute)?s?)?\b", MINUTE_MS),
        (r"(?i)(\d+)\s*s(?:ec(?:ond)?s?)?\b", 1000),
    ];
    units
        .iter()
        .filter_map(|(pattern, unit)| {
            let m = Regex::new(pattern).unwrap().captures(input)?;
            Some(m[1].parse::<i64>().ok()? * unit)
        })
        .sum()
}

/// `resets 11:20am` / `resets 3pm (UTC)`: the next such time after `now`, in UTC.
fn clock_time_utc(text: &str, now_ms: i64) -> Option<i64> {
    let re =
        Regex::new(r"(?i)resets?(?: at)? (\d{1,2})(?::(\d{2}))?\s*(am|pm)\b(?:\s*\(([^)]+)\))?")
            .unwrap();
    let m = re.captures(text)?;
    let zone = m.get(4).map(|z| z.as_str().trim()).unwrap_or("UTC");
    if !zone.eq_ignore_ascii_case("UTC") {
        return None;
    }
    let mut hours: i64 = m[1].parse::<i64>().ok()? % 12;
    if m[3].eq_ignore_ascii_case("pm") {
        hours += 12;
    }
    let minutes: i64 = m.get(2).map_or(Some(0), |v| v.as_str().parse().ok())?;
    if minutes > 59 {
        return None;
    }
    let day = now_ms.div_euclid(86_400_000) * 86_400_000;
    let mut candidate = day + hours * 3_600_000 + minutes * MINUTE_MS;
    if candidate <= now_ms {
        candidate += 86_400_000;
    }
    Some(candidate)
}

/// When to send the resume prompt: the reset (or now + 30 min when unknown or
/// past), plus a minute's grace.
pub fn resume_at(resets_at: Option<i64>, detected_at: i64) -> i64 {
    let base = match resets_at {
        Some(reset) if reset > detected_at => reset,
        _ => detected_at + UNKNOWN_RESET_MS,
    };
    base + GRACE_MS
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_limits_and_reset_times() {
        let now = 1_700_000_000_000;
        assert_eq!(detect("all good", now), None);
        assert_eq!(
            detect("Claude AI usage limit reached|1700003600", now),
            Some(Some(1_700_003_600_000))
        );
        assert_eq!(
            detect(
                "You've hit your usage limit. Try again in 2 hours 5 minutes.",
                now
            ),
            Some(Some(now + 2 * 3_600_000 + 5 * 60_000))
        );
        assert_eq!(detect("usage limit reached", now), Some(None));
        // 2023-11-14T22:13:20Z; "resets 11pm (UTC)" is 23:00 the same day.
        let day = now.div_euclid(86_400_000) * 86_400_000;
        assert_eq!(
            detect("You've hit your limit · resets 11pm (UTC)", now),
            Some(Some(day + 23 * 3_600_000))
        );
        assert_eq!(resume_at(None, now), now + UNKNOWN_RESET_MS + GRACE_MS);
    }
}
