//! Effort levels, model names and prices the gateway and `guests.create` check against.
//!
//! Prices are USD per million tokens, read on 2026-12-31 from
//! platform.claude.com/docs/en/about-claude/pricing, developers.openai.com/api/docs/pricing and
//! ai.google.dev/gemini-api/docs/pricing. A model that is not here has no known price, and a guest
//! with a spending limit cannot use it.

use serde_json::Value;

/// The request shape an account speaks. One gateway adapter each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Anthropic,
    Responses,
    Chat,
    Gemini,
}

impl Api {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "anthropic" => Self::Anthropic,
            "responses" => Self::Responses,
            "chat" => Self::Chat,
            "gemini" => Self::Gemini,
            _ => return None,
        })
    }

    pub fn official_base(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::Responses | Self::Chat => "https://api.openai.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
        }
    }
}

/// Lowest first, so levels compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    /// A grant's highest level, in any provider's words.
    pub fn limit(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::None),
            "ultracode" => Some(Self::Max),
            other => Self::parse(other),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// The most thinking tokens a fixed budget may ask for at this level.
    pub fn budget(self) -> u64 {
        match self {
            Self::None | Self::Minimal => 1_024,
            Self::Low => 4_096,
            Self::Medium => 10_000,
            Self::High => 32_000,
            Self::Xhigh => 64_000,
            Self::Max => 128_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    /// Short-lived cache write (5 or 30 minutes).
    pub write: f64,
    /// Long-lived cache write (1 or 12 hours).
    pub write_long: f64,
    pub read: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub base: Rates,
    /// Rates for the whole request once its prompt is over this many tokens.
    pub long: Option<(u64, Rates)>,
}

impl Price {
    pub fn rates(&self, prompt_tokens: u64) -> Rates {
        match self.long {
            Some((over, rates)) if prompt_tokens > over => rates,
            _ => self.base,
        }
    }
}

const fn claude(input: f64, read: f64) -> Rates {
    Rates {
        input,
        write: input * 1.25,
        write_long: input * 2.0,
        read,
        output: input * 5.0,
    }
}

const fn flat(input: f64, read: f64, output: f64) -> Rates {
    // Without a cache write price of their own, writes count as the dearest known multiple.
    Rates {
        input,
        write: input * 1.25,
        write_long: input * 2.5,
        read,
        output,
    }
}

const fn only(base: Rates) -> Price {
    Price { base, long: None }
}

/// OpenAI's long-context rates: twice the input side and 1.5 times the output, over 272K.
const fn openai(input: f64, read: f64, output: f64) -> Price {
    Price {
        base: flat(input, read, output),
        long: Some((272_000, flat(input * 2.0, read * 2.0, output * 1.5))),
    }
}

/// (API, model, takes an effort level, price)
type Row = (Api, &'static str, bool, Price);

const MODELS: &[Row] = {
    use Api::{Anthropic as A, Gemini as G, Responses as O};
    &[
        (A, "claude-fable-5-2", true, only(claude(8.0, 0.20))),
        (A, "claude-mythos-5-2", true, only(claude(8.0, 0.20))),
        (A, "claude-fable-5-1", true, only(claude(10.0, 0.25))),
        (A, "claude-mythos-5-1", true, only(claude(10.0, 0.25))),
        (A, "claude-fable-5", true, only(claude(10.0, 1.0))),
        (A, "claude-mythos-5", true, only(claude(10.0, 1.0))),
        (A, "claude-opus-5-6", true, only(claude(4.0, 0.20))),
        (A, "claude-opus-5-5", true, only(claude(4.0, 0.20))),
        (A, "claude-opus-5", true, only(claude(5.0, 0.50))),
        (A, "claude-opus-4-8", true, only(claude(5.0, 0.50))),
        (A, "claude-opus-4-7", true, only(claude(5.0, 0.50))),
        (A, "claude-opus-4-6", true, only(claude(5.0, 0.50))),
        (A, "claude-sonnet-5-6", true, only(claude(2.0, 0.10))),
        (A, "claude-sonnet-5-5", true, only(claude(2.0, 0.10))),
        (A, "claude-sonnet-5", true, only(claude(2.0, 0.20))),
        (A, "claude-sonnet-4-6", true, only(claude(3.0, 0.30))),
        (
            A,
            "claude-haiku-5-5",
            true,
            Price {
                base: claude(0.10, 0.01),
                long: Some((100_000, claude(0.50, 0.05))),
            },
        ),
        (A, "claude-haiku-4-5", false, only(claude(1.0, 0.10))),
        (O, "gpt-6.3-astra", true, openai(8.0, 0.40, 40.0)),
        (O, "gpt-6.2-astra", true, openai(8.0, 0.40, 40.0)),
        (O, "gpt-6-astra", true, openai(10.0, 1.0, 50.0)),
        (O, "gpt-6.2-sol", true, openai(2.0, 0.10, 10.0)),
        (O, "gpt-6.1-sol", true, openai(2.0, 0.10, 10.0)),
        (O, "gpt-6-sol", true, openai(2.0, 0.20, 10.0)),
        (O, "gpt-6.1-terra", true, openai(1.0, 0.05, 5.0)),
        (O, "gpt-6-luna", true, openai(0.10, 0.01, 0.50)),
        (O, "gpt-5.6-sol", true, openai(5.0, 0.50, 30.0)),
        (O, "gpt-5.6-terra", true, openai(2.0, 0.20, 12.0)),
        (O, "gpt-5.6-luna", true, openai(0.20, 0.02, 1.20)),
        (O, "gpt-5.5", true, openai(5.0, 0.50, 30.0)),
        (O, "gpt-5.4", true, openai(2.50, 0.25, 15.0)),
        (O, "gpt-5.4-mini", true, only(flat(0.75, 0.075, 4.50))),
        (O, "gpt-5.4-nano", true, only(flat(0.20, 0.02, 1.25))),
        (O, "gpt-5.2", true, only(flat(1.75, 0.175, 14.0))),
        (O, "gpt-5.1", true, only(flat(1.25, 0.125, 10.0))),
        (O, "gpt-4.1", false, only(flat(2.0, 0.50, 8.0))),
        (O, "gpt-4.1-mini", false, only(flat(0.40, 0.10, 1.60))),
        (O, "gpt-4o", false, only(flat(2.50, 1.25, 10.0))),
        (O, "gpt-4o-mini", false, only(flat(0.15, 0.075, 0.60))),
        (G, "gemini-4-carbon", true, only(flat(4.0, 0.20, 20.0))),
        (G, "gemini-4-neon", true, only(flat(3.0, 0.15, 15.0))),
        (G, "gemini-4-hydrogen", true, only(flat(1.50, 0.075, 7.50))),
        (G, "gemini-helium", true, only(flat(1.50, 0.075, 7.50))),
        // The rates that start on 2027-01-01.
        (G, "gemini-3.8-flash", true, only(flat(1.50, 0.15, 7.50))),
        (G, "gemini-3.6-flash", true, only(flat(1.50, 0.15, 7.50))),
        (
            G,
            "gemini-3.5-flash-lite",
            true,
            only(flat(0.30, 0.03, 2.50)),
        ),
        // Audio input costs twice the rest; `usage.rs` counts it so.
        (
            G,
            "gemini-3.1-flash-lite",
            true,
            only(flat(0.25, 0.025, 1.50)),
        ),
        (
            G,
            "gemini-3-flash-preview",
            true,
            only(flat(0.50, 0.05, 3.0)),
        ),
        (
            G,
            "gemini-3.1-pro-preview",
            true,
            Price {
                base: flat(2.0, 0.20, 12.0),
                long: Some((200_000, flat(4.0, 0.40, 18.0))),
            },
        ),
    ]
};

fn row(api: Api, model: &str) -> Option<&'static Row> {
    let api = if api == Api::Chat {
        Api::Responses
    } else {
        api
    };
    MODELS.iter().find(|r| r.0 == api && r.1 == model)
}

/// The published price of a model on its maker's own API.
pub fn price(api: Api, model: &str) -> Option<Price> {
    row(api, model).map(|r| r.3)
}

/// Whether requests for the model may name an effort level. None for a model not in the table.
pub fn takes_effort(api: Api, model: &str) -> Option<bool> {
    row(api, model).map(|r| r.2)
}

/// Claude Code's names for the newest model of a family, as version 2.1.358 lists them.
pub fn claude_alias(model: &str) -> &str {
    match model.strip_suffix("[1m]").unwrap_or(model) {
        "default" | "opus" => "claude-opus-5-6",
        "fable" => "claude-fable-5-2",
        "sonnet" => "claude-sonnet-5-6",
        "haiku" => "claude-haiku-5-5",
        _ => model,
    }
}

/// A dated snapshot counts as its model: `claude-haiku-4-5-20251001`, `gpt-5.5-2026-04-23`.
pub fn canonical(model: &str) -> String {
    let base = model.strip_suffix("[1m]").unwrap_or(model);
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((head, tail)) = base.rsplit_once('-') {
        if digits(tail, 8) && tail.starts_with("20") {
            return head.to_string();
        }
    }
    let mut parts = base.rsplitn(4, '-');
    if let (Some(d), Some(m), Some(y), Some(head)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    {
        if digits(d, 2) && digits(m, 2) && digits(y, 4) {
            return head.to_string();
        }
    }
    base.to_string()
}

/// Tokens one answer used. `input` leaves out the cached part.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub write: u64,
    pub write_long: u64,
    pub read: u64,
    pub output: u64,
    pub searches: u64,
    /// Doublings and surcharges the answer reports (fast mode, US-only inference).
    pub percent: u64,
}

impl Usage {
    pub fn prompt(&self) -> u64 {
        self.input + self.write + self.write_long + self.read
    }

    pub fn cost(&self, price: &Price) -> f64 {
        let r = price.rates(self.prompt());
        let tokens = self.input as f64 * r.input
            + self.write as f64 * r.write
            + self.write_long as f64 * r.write_long
            + self.read as f64 * r.read
            + self.output as f64 * r.output;
        let factor = 1.0 + self.percent as f64 / 100.0;
        // Web search is $10 per 1,000 on both APIs that allow it here.
        tokens / 1e6 * factor + self.searches as f64 * 0.01
    }

    /// Field by field, the larger of the two: streamed counts only grow.
    pub fn max(self, o: Self) -> Self {
        Self {
            input: self.input.max(o.input),
            write: self.write.max(o.write),
            write_long: self.write_long.max(o.write_long),
            read: self.read.max(o.read),
            output: self.output.max(o.output),
            searches: self.searches.max(o.searches),
            percent: self.percent.max(o.percent),
        }
    }

    fn plus(self, o: Self) -> Self {
        Self {
            input: self.input + o.input,
            write: self.write + o.write,
            write_long: self.write_long + o.write_long,
            read: self.read + o.read,
            output: self.output + o.output,
            searches: self.searches + o.searches,
            percent: self.percent.max(o.percent),
        }
    }

    /// The `usage` object of an answer (`usageMetadata` for Gemini).
    pub fn read(api: Api, v: &Value) -> Self {
        let n = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
        match api {
            Api::Anthropic => {
                let one = |v: &Value| {
                    let n = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                    let long = n("/cache_creation/ephemeral_1h_input_tokens");
                    Usage {
                        input: n("/input_tokens"),
                        write: n("/cache_creation_input_tokens").saturating_sub(long),
                        write_long: long,
                        read: n("/cache_read_input_tokens"),
                        output: n("/output_tokens"),
                        searches: n("/server_tool_use/web_search_requests"),
                        percent: 0,
                    }
                };
                let mut total = one(v);
                // Compaction runs are only in `iterations`, not in the totals above them.
                if let Some(runs) = v["iterations"].as_array() {
                    let sum = runs.iter().map(one).fold(Usage::default(), Usage::plus);
                    total = total.max(sum);
                }
                if v["speed"] == "fast" {
                    total.percent += 100;
                }
                if v["inference_geo"].as_str() == Some("us") {
                    total.percent += 20;
                }
                total
            }
            Api::Responses | Api::Chat => {
                let (input, output, details) = if api == Api::Responses {
                    (
                        n("/input_tokens"),
                        n("/output_tokens"),
                        "/input_tokens_details",
                    )
                } else {
                    (
                        n("/prompt_tokens"),
                        n("/completion_tokens"),
                        "/prompt_tokens_details",
                    )
                };
                let read = n(&format!("{details}/cached_tokens")).min(input);
                // Which lifetime is not reported; the dearer one is never too little.
                let write_long = n(&format!("{details}/cache_write_tokens")).min(input - read);
                Usage {
                    input: input - read - write_long,
                    write_long,
                    read,
                    output,
                    ..Default::default()
                }
            }
            Api::Gemini => {
                let prompt = n("/promptTokenCount");
                let read = n("/cachedContentTokenCount").min(prompt);
                let audio: u64 = v["promptTokensDetails"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|d| d["modality"] == "AUDIO")
                    .filter_map(|d| d["tokenCount"].as_u64())
                    .sum();
                Usage {
                    input: prompt - read + audio + n("/toolUsePromptTokenCount"),
                    read,
                    output: n("/candidatesTokenCount") + n("/thoughtsTokenCount"),
                    ..Default::default()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshots_count_as_their_model() {
        for (given, want) in [
            ("claude-haiku-4-5-20251001", "claude-haiku-4-5"),
            ("claude-opus-5-6[1m]", "claude-opus-5-6"),
            ("gpt-5.5-2026-04-23", "gpt-5.5"),
            ("claude-opus-5-6", "claude-opus-5-6"),
            ("gemini-4-neon", "gemini-4-neon"),
        ] {
            assert_eq!(canonical(given), want);
        }
    }

    #[test]
    fn claude_usage_counts_cache_lifetimes_searches_and_compaction() {
        let v = json!({ "input_tokens": 1_000_000, "output_tokens": 1_000_000,
            "cache_creation_input_tokens": 2_000_000, "cache_read_input_tokens": 1_000_000,
            "cache_creation": { "ephemeral_1h_input_tokens": 1_000_000 },
            "server_tool_use": { "web_search_requests": 100 } });
        let cost = Usage::read(Api::Anthropic, &v)
            .cost(&price(Api::Anthropic, "claude-opus-5-6").unwrap());
        assert!((cost - (4.0 + 5.0 + 8.0 + 0.2 + 20.0 + 1.0)).abs() < 1e-9);
        let v = json!({ "input_tokens": 1, "output_tokens": 1, "iterations": [
            { "type": "compaction", "input_tokens": 100, "output_tokens": 10 },
            { "type": "message", "input_tokens": 1, "output_tokens": 1 } ] });
        let u = Usage::read(Api::Anthropic, &v);
        assert_eq!((u.input, u.output), (101, 11));
    }

    #[test]
    fn long_prompts_take_the_long_rates() {
        let p = price(Api::Chat, "gpt-6.2-sol").unwrap();
        let v = json!({ "prompt_tokens": 1_000_000, "completion_tokens": 1_000_000,
            "prompt_tokens_details": { "cached_tokens": 500_000 } });
        let cost = Usage::read(Api::Chat, &v).cost(&p);
        assert!((cost - (2.0 + 0.1 + 15.0)).abs() < 1e-9, "{cost}");
    }

    #[test]
    fn gemini_counts_thoughts_as_output() {
        let v = json!({ "promptTokenCount": 100, "cachedContentTokenCount": 40,
            "candidatesTokenCount": 5, "thoughtsTokenCount": 7 });
        let u = Usage::read(Api::Gemini, &v);
        assert_eq!((u.input, u.read, u.output), (60, 40, 12));
    }
}
