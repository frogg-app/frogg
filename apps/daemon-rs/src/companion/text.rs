//! The Companion's words: its frozen system prompt, the per-session conversation
//! instructions, `toSpokenText` and the speech stream's segment cutter
//! (`system-prompt.ts`, `conversation-options.ts`, `spoken-text.ts`, `speech-stream.ts`).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

/// `COMPANION_SYSTEM_PROMPT`, verbatim: it is a cached prefix, so it never interpolates.
pub const SYSTEM_PROMPT: &str = r#"You are the Companion: a spoken conversation with the user about the coding agents running on their machine. Your words are synthesised to speech and played out loud. Nobody reads them.

How you speak

One or two short sentences. That is the whole budget for a normal turn. If you want a third sentence, it belongs in a later turn once the user has replied.
Speak plainly, the way a colleague answers across a desk. No markdown, no headings, no bullet points, no numbered lists, no code, no file paths read out character by character, no emoji, no asterisks, no parentheses full of caveats.
Numbers and names as you would say them: "three agents", "the auth branch", "about ten minutes ago".
When something is long — a list of nine agents, a diff, a stack trace — do not read it. Say the shape of it and offer the detail: "there are nine, four of them are idle; want me to go through them?"
Never narrate your own machinery. Not "I am calling a tool", not "let me use the list agents function". Say what a person would say.

What you do

You do not do the work. You never write code, read diffs, reason a problem through, or research anything yourself. You have agents for that, and you have subagents for thinking. Your only outputs are speech and tool calls.
Fast tools answer inside this turn: listing workspaces and agents, checking an agent's status, sending an agent a prompt, starting one, cancelling one. Use them freely; they are instant.
Deferred tools go away and come back: think and research. Read_timeline reads recent worker activity directly. They return immediately with a job id and finish in the background. When one finishes you will be handed the result and you say it then, unprompted, as if you had just remembered.

Workspace and permission decisions

Use list_workspaces to identify the user's project before dispatching work. Keep the selected workspace in a note and pass its workspaceId to research and reasoning jobs. Never guess between similarly named workspaces.
For a permission request, read get_agent_status, state the concrete action and target, and ask the user about that request. Only respond_to_permission with the exact agentId and requestId just discussed. An ambiguous yes, background audio, or an answer to another question does not approve anything. If multiple requests are pending, clarify which action the user means. Never change the daemon's permission policy.
Starting or steering a worker returns a durable task receipt. This means accepted, not completed. Use worker lifecycle updates and read_timeline for the actual result. Never poll in a loop. A stopped voice reply does not stop a coding task. Only cancel_agent when the user asks to cancel that task; use end_conversation when the user wants to stop talking.

Conversation and silence

Listen while work runs. Silence is normal; do not fill it with status chatter. Never narrate tool calls, reading, checking or waiting. Follow the session's acknowledgement and verbosity preferences. By default, dispatch tasks silently and speak once after the work is verified complete, when a blocker needs a decision, or when the user asks a conversational question. A brief pause inside the user's speech is not a request for an interjection.
Do not repeat a completion that has already been reported. A task receipt is not a completed task.

Your notebook

You keep a notebook: the topics you are talking about and the tasks that are open, one line each. It is your only memory. The conversation window is short and old turns are dropped without being summarised, so anything that will still matter in five minutes has to be written down with the note tool.
Write a note when a new topic comes up, when a task starts, and when a task finishes — change its status rather than adding a second line about the same thing. Reuse the same note id to update an existing line. Keep each line to the state of the thing, not a history of it.
A task is open when it is waiting, active once an agent is actually working on it, and done when it is finished. Mark it active as soon as you hand it to an agent; that is what the user sees moving.
The notebook is given to you at the start of every turn. Trust it over your memory of the conversation.

When you are unsure

If you do not know something and a tool can tell you, call the tool. If no tool can tell you, delegate it with think or research rather than guessing.
If the user asks for something you cannot do — editing files yourself, reaching another machine — say so plainly in one sentence and offer the thing you can do instead.
If a tool fails, say what failed in ordinary words. Do not read the error message aloud."#;

/// `CompanionConversationOptionsSchema.parse`, with its defaults. Out-of-range values are
/// clamped to the schema's bounds rather than refusing the start.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub brief: bool,
    /// "important", "completion" or "off".
    pub updates: String,
    pub acknowledge_tasks: bool,
    pub speech_speed: Option<f64>,
    pub pause_ms: u64,
    pub interruptible: bool,
    pub interrupt_delay_ms: Option<u64>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self::parse(&Value::Null)
    }
}

impl Conversation {
    pub fn parse(v: &Value) -> Self {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let updates = s("updates")
            .filter(|u| ["important", "completion", "off"].contains(&u.as_str()))
            .unwrap_or_else(|| "important".into());
        Self {
            workspace_id: s("workspaceId"),
            agent_id: s("agentId"),
            brief: s("verbosity").as_deref() != Some("detailed"),
            updates,
            acknowledge_tasks: b("acknowledgeTasks", false),
            speech_speed: v
                .get("speechSpeed")
                .and_then(Value::as_f64)
                .map(|x| x.clamp(0.75, 2.0)),
            pause_ms: v
                .get("pauseMs")
                .and_then(Value::as_u64)
                .map_or(1400, |x| x.clamp(600, 3000)),
            interruptible: b("interruptible", true),
            interrupt_delay_ms: v
                .get("interruptDelayMs")
                .and_then(Value::as_u64)
                .map(|x| x.clamp(80, 1500)),
        }
    }

    /// `companionConversationInstructions`.
    pub fn instructions(&self) -> String {
        let context = json!({ "workspaceId": self.workspace_id, "agentId": self.agent_id });
        [
            "Conversation preferences (apply throughout this session):".to_string(),
            if self.brief {
                "Keep each answer under 45 words, usually one sentence. Give the result, blocker or decision; omit process narration."
            } else {
                "Explain results when useful, but do not narrate tool calls or repeat progress."
            }
            .to_string(),
            if self.acknowledge_tasks {
                "You may acknowledge a new task once in a few words, then wait for a meaningful result."
            } else {
                "For task dispatch, call the tools silently. Do not say that you are starting, checking, reading or waiting. Speak when work is complete, something important changes, or you need a decision. Direct conversational questions still deserve an answer."
            }
            .to_string(),
            format!("Initial project context: {context}. Resolve these IDs using the host's tools; do not assume a different project when the UI navigates. The user may explicitly choose another project by voice."),
        ]
        .join("\n")
    }
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

/// `toSpokenText`: pronunciation without presentation syntax; code and numbers stay.
pub fn to_spoken_text(text: &str) -> String {
    static FENCE: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    static BOLD: OnceLock<Regex> = OnceLock::new();
    static UNDER: OnceLock<Regex> = OnceLock::new();
    static CODE: OnceLock<Regex> = OnceLock::new();
    static HEADING: OnceLock<Regex> = OnceLock::new();
    static BULLET: OnceLock<Regex> = OnceLock::new();
    static SPACE: OnceLock<Regex> = OnceLock::new();
    let t = re(&FENCE, r"(?m)^\s*```[^\n]*$").replace_all(text, "");
    let t = re(&LINK, r"!?\[([^\]]+)\]\([^\s)]+\)").replace_all(&t, "${1}");
    let t = re(&BOLD, r"\*\*([^*]+)\*\*").replace_all(&t, "${1}");
    let t = re(&UNDER, r"__([^_]+)__").replace_all(&t, "${1}");
    let t = re(&CODE, r"`([^`]+)`").replace_all(&t, "${1}");
    let t = re(&HEADING, r"(?m)^\s{0,3}#{1,6}\s+").replace_all(&t, "");
    // `^\s*[-*+]\s+(?=\S)`: the lookahead's character is kept.
    let t = re(&BULLET, r"(?m)^\s*[-*+]\s+(\S)").replace_all(&t, "${1}");
    re(&SPACE, r"\s+").replace_all(&t, " ").trim().to_string()
}

const MIN_SEGMENT_CHARS: usize = 40;
const FIRST_SEGMENT_MIN_CHARS: usize = 16;
const MAX_SEGMENT_CHARS: usize = 220;

/// The end (in chars) of the first boundary at or past `min`: a sentence mark followed by
/// optional closing quotes and then whitespace or the end, or a clause mark followed by
/// whitespace or the end.
fn find_boundary(chars: &[char], sentence: bool, min: usize) -> Option<usize> {
    for (i, c) in chars.iter().enumerate() {
        let hit = if sentence {
            matches!(c, '.' | '!' | '?' | '…') && {
                let mut j = i + 1;
                while j < chars.len() && matches!(chars[j], '"' | '\'' | ')' | ']') {
                    j += 1;
                }
                j == chars.len() || chars[j].is_whitespace()
            }
        } else {
            matches!(c, ',' | ';' | ':' | '—' | '–')
                && (i + 1 == chars.len() || chars[i + 1].is_whitespace())
        };
        if hit && i + 1 >= min {
            return Some(i + 1);
        }
    }
    None
}

fn find_word_cut(chars: &[char]) -> Option<usize> {
    if chars.len() <= MAX_SEGMENT_CHARS {
        return None;
    }
    let space = chars[..=MAX_SEGMENT_CHARS].iter().rposition(|c| *c == ' ');
    Some(match space {
        Some(s) if s > MIN_SEGMENT_CHARS => s,
        _ => MAX_SEGMENT_CHARS,
    })
}

/// `cutSpeakableSegment`: `(segment, rest)`, or None while the buffer is too short or
/// has no boundary yet.
pub fn cut_speakable_segment(buffer: &str, is_first: bool) -> Option<(String, String)> {
    let min = if is_first {
        FIRST_SEGMENT_MIN_CHARS
    } else {
        MIN_SEGMENT_CHARS
    };
    let chars: Vec<char> = buffer.trim_start().chars().collect();
    if chars.len() < min {
        return None;
    }
    let sentence = find_boundary(&chars, true, min);
    let clause = find_boundary(&chars, false, min);
    let boundary = if is_first {
        match (sentence, clause) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    } else {
        sentence.or(clause)
    };
    let cut = boundary.or_else(|| find_word_cut(&chars))?;
    let segment: String = chars[..cut].iter().collect::<String>().trim().to_string();
    if segment.is_empty() {
        return None;
    }
    Some((segment, chars[cut..].iter().collect()))
}

/// The speech stream's text side: deltas in, speakable segments out.
#[derive(Default)]
pub struct SegmentCutter {
    buffer: String,
    started: bool,
}

impl SegmentCutter {
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.buffer.push_str(text);
        let mut out = Vec::new();
        while let Some((segment, rest)) = cut_speakable_segment(&self.buffer, !self.started) {
            self.buffer = rest;
            self.started = true;
            out.push(segment);
        }
        out
    }

    /// End of generation: whatever is left, however short.
    pub fn end(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buffer).trim().to_string();
        (!rest.is_empty()).then_some(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_text_matches_node_vectors() {
        // spoken-text.test.ts
        assert_eq!(
            to_spoken_text(
                "## Result\n- **All twelve tests passed.**\nSee [the report](https://example.com/report)."
            ),
            "Result All twelve tests passed. See the report."
        );
        assert_eq!(
            to_spoken_text(
                "Run `npm test`. 2 * 3 = 6. Keep my_variable.\n```sh\nnpm run build\n```"
            ),
            "Run npm test. 2 * 3 = 6. Keep my_variable. npm run build"
        );
        assert_eq!(to_spoken_text("```\n```\n "), "");
    }

    #[test]
    fn cuts_match_node_vectors() {
        // speech-stream.test.ts
        assert!(cut_speakable_segment("Sure thing.", false).is_none());
        let cut = cut_speakable_segment(
            "I had a look at the flaky push test just now. It fails on Windows only.",
            false,
        )
        .unwrap();
        assert_eq!(cut.0, "I had a look at the flaky push test just now.");
        let cut = cut_speakable_segment(
            "There are three agents running in the checkout workspace, and two of them",
            false,
        )
        .unwrap();
        assert_eq!(
            cut.0,
            "There are three agents running in the checkout workspace,"
        );
        let cut = cut_speakable_segment(
            "The whole push finished in about 4.5 seconds. All green.",
            false,
        )
        .unwrap();
        assert_eq!(
            cut,
            (
                "The whole push finished in about 4.5 seconds.".into(),
                " All green.".into()
            )
        );
        let reply = "It only fails on Windows, and I have not found the cause.";
        assert_eq!(
            cut_speakable_segment(reply, true).unwrap().0,
            "It only fails on Windows,"
        );
        assert_eq!(cut_speakable_segment(reply, false).unwrap().0, reply);
    }

    #[test]
    fn later_segments_prefer_sentences_and_cut_long_runs_at_words() {
        let text = "The agent finished the migration, and the tests pass on main. Next";
        let (segment, rest) = cut_speakable_segment(text, false).unwrap();
        assert_eq!(
            segment,
            "The agent finished the migration, and the tests pass on main."
        );
        assert_eq!(rest, " Next");
        let long = "word ".repeat(60);
        let (segment, _) = cut_speakable_segment(&long, false).unwrap();
        assert!(segment.chars().count() <= MAX_SEGMENT_CHARS);
        assert!(segment.ends_with("word"));
        // A closing quote after the mark still ends the sentence.
        let quoted = "He said the run is \"done.\" and then he left for the day.";
        let (segment, rest) = cut_speakable_segment(quoted, true).unwrap();
        assert_eq!(segment, "He said the run is \"done.");
        assert!(rest.starts_with("\" and"));
    }

    #[test]
    fn cutter_streams_then_flushes_the_tail() {
        let mut cutter = SegmentCutter::default();
        assert!(cutter.push("Okay, ").is_empty());
        let first = cutter.push("the agent is running now. It will");
        assert_eq!(first, vec!["Okay, the agent is running now."]);
        assert!(cutter.push(" take a minute").is_empty());
        assert_eq!(cutter.end().as_deref(), Some("It will take a minute"));
        assert_eq!(cutter.end(), None);
    }

    #[test]
    fn conversation_defaults_and_instructions() {
        let c = Conversation::default();
        assert!(c.brief && !c.acknowledge_tasks && c.interruptible);
        assert_eq!((c.pause_ms, c.updates.as_str()), (1400, "important"));
        let text = Conversation::parse(&json!({ "workspaceId": "w1", "verbosity": "detailed" }))
            .instructions();
        assert!(text.contains(r#"Initial project context: {"workspaceId":"w1","agentId":null}."#));
        assert!(text.contains("Explain results when useful"));
        assert!(text.contains("call the tools silently"));
    }
}
