//! What a company AI tool's read hands back (Node's `LlmConnectionRecords` chat types,
//! `LlmChatFetchOptions` and `LlmChatFetchResult`), and where a connection's reads got to
//! (`LlmConnectionPullState`, read back as `LlmConnectionPullRunner.readPullState` reads it).
//!
//! A turn is one exchange of a chat: what a person said since the AI last answered, and its
//! answer. It is imported as one AI call ([`super::chat_spans`]), so the conversation view reads
//! it as the chat happened and Usage counts it as one answer.

use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Map, Value};

/// One read of a company AI tool stops after this many requests (`LLM_CHAT_READ_MAX_REQUESTS`).
pub const LLM_CHAT_READ_MAX_REQUESTS: usize = 400;
/// ...or this long (`LLM_CHAT_READ_MAX_DURATION_MS`).
pub const LLM_CHAT_READ_MAX_DURATION: Duration = Duration::from_secs(4 * 60);
/// The newest chats are read this long after they happen (`LLM_CHAT_READ_DELAY_MS`).
pub const LLM_CHAT_READ_DELAY: chrono::Duration = chrono::Duration::minutes(5);
/// Turns sent through the trace ingest in one batch (`LLM_CHAT_IMPORT_BATCH_SIZE`).
pub const LLM_CHAT_IMPORT_BATCH_SIZE: usize = 200;

/// What a part of a message is (`LlmChatPartType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPartKind {
    /// Text.
    Text,
    /// A tool the AI used: its arguments are the text.
    ToolCall,
    /// What a tool gave back.
    ToolResult,
    /// A file named, never copied: its name is the text.
    File,
}

/// One part of a message someone wrote to an AI tool or the tool wrote back (`LlmChatPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPart {
    /// What it is.
    pub kind: ChatPartKind,
    /// Its text: the words, a tool call's arguments, a tool's result or a file's name.
    pub text: String,
    /// The tool call it belongs to, `""` when none.
    pub tool_call_id: String,
    /// The tool called, `""` when none.
    pub tool_name: String,
}

impl ChatPart {
    /// A part of `kind` holding `text`.
    pub fn new(kind: ChatPartKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            tool_call_id: String::new(),
            tool_name: String::new(),
        }
    }
}

/// Who wrote a message (`LlmChatRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    /// A person.
    User,
    /// The AI.
    Assistant,
}

/// One message of a chat (`LlmChatMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// The tool's own id for it.
    pub id: String,
    /// Who wrote it.
    pub role: ChatRole,
    /// When.
    pub created_at: DateTime<Utc>,
    /// What it holds.
    pub parts: Vec<ChatPart>,
}

/// One exchange of a chat (`LlmChatTurn`): what the person said since the AI last answered,
/// and the AI's answer. Its id is the answer's (or, for a question with no answer yet, the
/// question's), so a turn read twice is recognized and imported once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurn {
    /// Stable across reads.
    pub turn_id: String,
    /// The chat it belongs to.
    pub conversation_id: String,
    /// The chat's title, when the tool has one.
    pub conversation_title: String,
    /// Who asked: an email when the tool gives one.
    pub person_email: String,
    /// The tool's id for them.
    pub person_id: String,
    /// Their name.
    pub person_name: String,
    /// The model, or the tool's name for it when it names none.
    pub model: String,
    /// Where it was asked ("Teams", "Word"); `""` when in one place.
    pub app: String,
    /// The first question.
    pub started_at: DateTime<Utc>,
    /// The answer.
    pub ended_at: DateTime<Utc>,
    /// What was asked.
    pub question: Vec<ChatMessage>,
    /// What was answered.
    pub answer: Vec<ChatMessage>,
    /// A link to the chat in the tool, when it has one.
    pub url: String,
}

/// An hour range still to read (`LlmConnectionPendingWindow`), as ISO times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWindow {
    /// Its start.
    pub start: String,
    /// Its end.
    pub end: String,
}

/// Where a connection's last read got to (`LlmConnectionPullState`), kept on the connection so
/// the next read resumes there: a time cursor, and for a read that stopped part way, the window
/// it was reading and where in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullState {
    /// Everything before this instant has been read (ISO).
    pub cursor: Option<String>,
    /// A read that stopped part way: the window it was reading (ISO).
    pub window_start: Option<String>,
    /// ...its end.
    pub window_end: Option<String>,
    /// ...and the provider's page token...
    pub page_token: Option<String>,
    /// ...or the index it had reached.
    pub next_index: Option<u64>,
    /// Hour ranges still to read, newest first.
    pub pending_windows: Vec<PendingWindow>,
    /// The last UTC day queued to be read again once it was over (ISO).
    pub settled_day: Option<String>,
    /// The UTC day the account's people were last counted (`YYYY-MM-DD`).
    pub members_day: Option<String>,
}

/// `Number(value)` of JavaScript, for the values a stored state holds: a number, a numeric
/// string, `null` (0) or a boolean.
fn js_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                Some(0.0)
            } else {
                text.parse::<f64>().ok()
            }
        }
        Value::Null => Some(0.0),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

impl PullState {
    /// A stored state read back only as far as it makes sense (`readPullState`): a key is kept
    /// when it is a non-empty string, the index when it is a whole number of at least 0, and a
    /// pending range when both its ends are times.
    pub fn read(value: Option<&Value>) -> Self {
        let empty = Map::new();
        let state = value.and_then(Value::as_object).unwrap_or(&empty);
        let read = |key: &str| {
            state
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let next_index = js_number(state.get("nextIndex"))
            .filter(|index| index.is_finite() && index.fract() == 0.0 && *index >= 0.0)
            .map(|index| index as u64);
        let pending_windows = state
            .get("pendingWindows")
            .and_then(Value::as_array)
            .map(|ranges| {
                ranges
                    .iter()
                    .filter_map(|range| {
                        let start = range.get("start")?.as_str()?;
                        let end = range.get("end")?.as_str()?;
                        (parse_time(start).is_some() && parse_time(end).is_some()).then(|| {
                            PendingWindow {
                                start: start.to_string(),
                                end: end.to_string(),
                            }
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            cursor: read("cursor"),
            window_start: read("windowStart"),
            window_end: read("windowEnd"),
            page_token: read("pageToken"),
            next_index,
            pending_windows,
            settled_day: read("settledDay"),
            members_day: read("membersDay"),
        }
    }

    /// The state as it is stored: what it does not hold is left out.
    pub fn to_value(&self) -> Value {
        let mut state = Map::new();
        let mut put = |key: &str, value: &Option<String>| {
            if let Some(value) = value {
                state.insert(key.to_string(), json!(value));
            }
        };
        put("cursor", &self.cursor);
        put("windowStart", &self.window_start);
        put("windowEnd", &self.window_end);
        put("pageToken", &self.page_token);
        put("settledDay", &self.settled_day);
        put("membersDay", &self.members_day);
        if let Some(index) = self.next_index {
            state.insert("nextIndex".to_string(), json!(index));
        }
        if !self.pending_windows.is_empty() {
            state.insert(
                "pendingWindows".to_string(),
                Value::Array(
                    self.pending_windows
                        .iter()
                        .map(|range| json!({ "start": range.start, "end": range.end }))
                        .collect(),
                ),
            );
        }
        Value::Object(state)
    }
}

/// What a read of a company AI tool reads with (`LlmChatFetchOptions`).
pub struct ChatFetchOptions<'a> {
    /// What the tool is asked through.
    pub transport: &'a dyn ConnectorTransport,
    /// Now.
    pub now: DateTime<Utc>,
    /// Where the last read got to.
    pub state: PullState,
    /// The first read looks back this far when there is no cursor.
    pub backfill_start: DateTime<Utc>,
    /// Nothing newer than this is read (the tool's own delay).
    pub window_end: DateTime<Utc>,
    /// The most requests one read makes; it stops (`complete` false) when it reaches them.
    pub max_requests: usize,
    /// The longest one read takes.
    pub max_duration: Duration,
    /// How long one request may take; the default when none.
    pub timeout: Option<Duration>,
}

impl std::fmt::Debug for ChatFetchOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatFetchOptions")
            .field("now", &self.now)
            .field("state", &self.state)
            .field("backfill_start", &self.backfill_start)
            .field("window_end", &self.window_end)
            .field("max_requests", &self.max_requests)
            .field("max_duration", &self.max_duration)
            .finish_non_exhaustive()
    }
}

/// What a read of a company AI tool brought in (`LlmChatFetchResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFetch {
    /// The turns read.
    pub turns: Vec<ChatTurn>,
    /// The chats the tool reports as deleted (their content is gone there).
    pub deleted_conversation_ids: Vec<String>,
    /// False when a bound stopped the read before its window was done.
    pub complete: bool,
    /// Where the next read resumes.
    pub next_state: PullState,
    /// How many requests it made.
    pub request_count: usize,
    /// What the person should know that did not stop the read.
    pub warnings: Vec<String>,
}

/// A time as JavaScript's `Date.parse` reads the tools' times, to the millisecond a `Date`
/// keeps: RFC 3339, or an ISO date-time or date without an offset, read as UTC.
pub fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let at = DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|at| at.and_utc())
        })
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .map(|at| at.and_utc())
        })?;
    DateTime::from_timestamp_millis(at.timestamp_millis())
}

/// `at` as JavaScript's `toISOString` writes it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_resume_point_is_read_back_only_as_far_as_it_makes_sense() {
        let state = json!({
            "cursor": "2026-10-19T15:00:00.000Z",
            "windowStart": "",
            "windowEnd": 7,
            "pageToken": "token",
            "nextIndex": 40,
            "pendingWindows": [
                { "start": "2026-10-19T10:00:00.000Z", "end": "2026-10-19T11:00:00.000Z" },
                { "start": "never", "end": "2026-10-19T11:00:00.000Z" },
                { "start": "2026-10-19T10:00:00.000Z" },
                "x"
            ],
            "settledDay": "2026-10-18T00:00:00.000Z",
            "membersDay": "2026-10-19"
        });
        let read = PullState::read(Some(&state));
        assert_eq!(read.cursor.as_deref(), Some("2026-10-19T15:00:00.000Z"));
        assert_eq!(read.window_start, None);
        assert_eq!(read.window_end, None);
        assert_eq!(read.page_token.as_deref(), Some("token"));
        assert_eq!(read.next_index, Some(40));
        assert_eq!(
            read.pending_windows,
            vec![PendingWindow {
                start: "2026-10-19T10:00:00.000Z".to_string(),
                end: "2026-10-19T11:00:00.000Z".to_string(),
            }]
        );
        assert_eq!(read.members_day.as_deref(), Some("2026-10-19"));
        // Stored as it was read, what it does not hold left out.
        assert_eq!(
            read.to_value(),
            json!({
                "cursor": "2026-10-19T15:00:00.000Z",
                "pageToken": "token",
                "nextIndex": 40,
                "pendingWindows": [
                    { "start": "2026-10-19T10:00:00.000Z", "end": "2026-10-19T11:00:00.000Z" }
                ],
                "settledDay": "2026-10-18T00:00:00.000Z",
                "membersDay": "2026-10-19"
            })
        );
        for index in [json!(-1), json!(1.5), json!("x")] {
            let state = json!({ "nextIndex": index });
            assert_eq!(PullState::read(Some(&state)).next_index, None, "{state}");
        }
        assert_eq!(PullState::read(None), PullState::default());
        assert_eq!(PullState::read(Some(&json!([1]))), PullState::default());
    }

    #[test]
    fn times_are_read_as_javascript_reads_them_to_the_millisecond() {
        let at = parse_time("2026-10-19T09:00:00.123456Z");
        assert_eq!(at.map(iso).as_deref(), Some("2026-10-19T09:00:00.123Z"));
        assert_eq!(
            parse_time("2026-10-19T11:00:00+02:00").map(iso).as_deref(),
            Some("2026-10-19T09:00:00.000Z")
        );
        assert_eq!(
            parse_time("2026-10-19T09:00:00").map(iso).as_deref(),
            Some("2026-10-19T09:00:00.000Z")
        );
        assert_eq!(
            parse_time("2026-10-19").map(iso).as_deref(),
            Some("2026-10-19T00:00:00.000Z")
        );
        assert_eq!(parse_time("never"), None);
        assert_eq!(parse_time(""), None);
    }
}
