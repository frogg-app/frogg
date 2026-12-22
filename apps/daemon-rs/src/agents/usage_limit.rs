//! Usage-limit detection and auto-resume timing, ported from
//! `agent/usage-limit.ts` and `agent/usage-limit-auto-resume.ts`.
//!
//! Recognises provider usage-limit text and pulls a reset time out of it when
//! one is stated: Claude's `usage limit reached|<epoch>` and `resets 3pm (UTC)`,
//! Codex's `try again in 2 hours 5 minutes`, clock times in any named zone and
//! dates. A limit with no readable reset time waits the default 30 minutes.

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use regex::Regex;
use serde_json::Value;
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
    clock_time(text, now_ms).or_else(|| absolute_time(text, now_ms))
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

/// `resets 11:20am` / `resets 3pm (Australia/Sydney)`: the next such time after `now` in the
/// named zone, UTC when none is given.
fn clock_time(text: &str, now_ms: i64) -> Option<i64> {
    let re =
        Regex::new(r"(?i)resets?(?: at)? (\d{1,2})(?::(\d{2}))?\s*(am|pm)\b(?:\s*\(([^)]+)\))?")
            .unwrap();
    let m = re.captures(text)?;
    let time = wall_clock(&m[1], m.get(2).map(|v| v.as_str()), &m[3])?;
    next_time(time, &zone(m.get(4).map(|z| z.as_str()))?, now_ms)
}

/// A reset given as a date (`resets Oct 6, 1pm (Europe/London)`), or Codex's `try again at
/// 3:05 PM` / `try again at Oct 6th, 2025 3:05 PM`, which are in this computer's zone.
fn absolute_time(text: &str, now_ms: i64) -> Option<i64> {
    let re = Regex::new(
        r"(?i)(try again at|resets?(?: at| on)?) (?:([a-z]{3})[a-z]*\.? (\d{1,2})(?:st|nd|rd|th)?,?(?: (\d{4}),?)?(?: at)? )?(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b(?:\s*\(([^)]+)\))?",
    )
    .unwrap();
    let m = re.captures(text)?;
    let zone = match m.get(8) {
        Some(name) => zone(Some(name.as_str()))?,
        None if m[1].to_ascii_lowercase().starts_with("try") => TimeZone::system(),
        None => TimeZone::UTC,
    };
    let time = wall_clock(&m[5], m.get(6).map(|v| v.as_str()), &m[7])?;
    let Some(month) = m.get(2) else {
        return next_time(time, &zone, now_ms);
    };
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|name| month.as_str().eq_ignore_ascii_case(name))? as i8
        + 1;
    let day: i8 = m[3].parse().ok()?;
    let this_year = Timestamp::from_millisecond(now_ms)
        .ok()?
        .to_zoned(zone.clone())
        .year();
    let years = match m.get(4) {
        Some(year) => vec![year.as_str().parse().ok()?],
        // A limit resets within weeks, so a date in the past belongs to next year.
        None => vec![this_year, this_year + 1],
    };
    years
        .into_iter()
        .filter_map(|year| instant(Date::new(year, month, day).ok()?.to_datetime(time), &zone))
        .find(|at| *at > now_ms)
}

fn wall_clock(hours: &str, minutes: Option<&str>, half: &str) -> Option<Time> {
    let mut hours: i8 = hours.parse::<i8>().ok()? % 12;
    if half.eq_ignore_ascii_case("pm") {
        hours += 12;
    }
    let minutes = minutes.map_or(Some(0), |v| v.parse().ok())?;
    Time::new(hours, minutes, 0, 0).ok()
}

fn zone(name: Option<&str>) -> Option<TimeZone> {
    match name.map(str::trim).unwrap_or("") {
        "" => Some(TimeZone::UTC),
        n if ["utc", "gmt", "z"].contains(&n.to_ascii_lowercase().as_str()) => Some(TimeZone::UTC),
        n => TimeZone::get(n).ok(),
    }
}

fn instant(at: DateTime, zone: &TimeZone) -> Option<i64> {
    Some(at.to_zoned(zone.clone()).ok()?.timestamp().as_millisecond())
}

fn next_time(time: Time, zone: &TimeZone, now_ms: i64) -> Option<i64> {
    let today = Timestamp::from_millisecond(now_ms)
        .ok()?
        .to_zoned(zone.clone())
        .date();
    [today, today.tomorrow().ok()?]
        .into_iter()
        .filter_map(|day| instant(day.to_datetime(time), zone))
        .find(|at| *at > now_ms)
}

/// The limit a turn's last event reports: the reset time the provider gave with it, else the
/// one its notice text states (`detect` in `usage-limit-auto-resume.ts`).
pub fn of_event(event: Option<&Value>, notice: Option<&str>, now_ms: i64) -> Option<Option<i64>> {
    let given = event
        .and_then(|e| e.get("usageLimit"))
        .filter(|l| l.is_object());
    let resets_at = given
        .and_then(|l| l.get("resetsAt"))
        .and_then(Value::as_str)
        .and_then(|at| at.parse::<Timestamp>().ok())
        .map(|at| at.as_millisecond());
    if resets_at.is_some() {
        return Some(resets_at);
    }
    let from_text = notice.and_then(|text| detect(text, now_ms));
    match (given, from_text) {
        (_, Some(Some(at))) => Some(Some(at)),
        (Some(_), _) => Some(None),
        (None, from_text) => from_text,
    }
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
        // 22:13 UTC is 09:13 the next morning in Sydney (UTC+11): 3pm there is 04:00 UTC.
        assert_eq!(
            detect("You've hit your limit · resets 3pm (Australia/Sydney)", now),
            Some(Some(day + 28 * 3_600_000))
        );
        assert_eq!(
            detect("You've hit your limit · resets 3pm (Nowhere/Land)", now),
            Some(None)
        );
        // Weekly limits name the day. 1pm in New York is 18:00 UTC.
        assert_eq!(
            detect(
                "You've hit your weekly limit · resets Nov 17, 1pm (America/New_York)",
                now
            ),
            Some(Some(day + (3 * 24 + 18) * 3_600_000))
        );
        assert_eq!(resume_at(None, now), now + UNKNOWN_RESET_MS + GRACE_MS);
    }

    #[test]
    fn the_reset_time_a_provider_gives_beats_its_wording() {
        let now = 1_700_000_000_000;
        let event = serde_json::json!({ "type": "turn_failed",
            "usageLimit": { "resetsAt": "2023-11-15T00:00:00.000Z" } });
        let at = Some(Some(1_700_006_400_000));
        assert_eq!(of_event(Some(&event), Some("unfamiliar"), now), at);
        assert_eq!(of_event(Some(&event), None, now), at);
        // Reported without a time: the notice may still have one.
        let bare = serde_json::json!({ "usageLimit": { "resetsAt": null } });
        assert_eq!(of_event(Some(&bare), Some("unfamiliar"), now), Some(None));
        assert_eq!(
            of_event(Some(&bare), Some("usage limit reached|1700006400"), now),
            at
        );
        assert_eq!(of_event(None, Some("unfamiliar"), now), None);
    }
}
