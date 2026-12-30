//! What a turn is shown of the conversation before it, and the words a finished answer is
//! cleaned to: Node's `buildReplayedHistoryMessage`, `buildEvidenceDigest`,
//! `applyHistoryTokenBudget`, `stripFabricatedCitationMarkers` and `sanitizeGeneratedTitle`.

use std::collections::HashSet;

use serde_json::Value;

use crate::llm::{is_js_white_space, ModelReasoning};

use super::page_context::{collapse_white_space, utf16_prefix};

/// The most earlier messages a turn reads (`MAX_HISTORY_MESSAGES`).
pub const MAX_HISTORY_MESSAGES: i64 = 20;
/// The most a turn reads of a thread several people ask in
/// (`MAX_SHARED_THREAD_HISTORY_MESSAGES`).
pub const MAX_SHARED_THREAD_HISTORY_MESSAGES: i64 = 40;
/// Who asked, when the person has no name and no email left.
const UNNAMED_AUTHOR: &str = "A responder";
/// The tokens earlier messages may take (`MAX_HISTORY_TOKENS`).
pub const MAX_HISTORY_TOKENS: usize = 24_000;
/// Characters per token, as the budget estimates them (`APPROX_CHARS_PER_TOKEN`).
const APPROX_CHARS_PER_TOKEN: usize = 4;
/// The longest evidence digest (`MAX_EVIDENCE_DIGEST_CHARS`).
const MAX_EVIDENCE_DIGEST_CHARS: usize = 1_500;
/// The longest arguments one digest entry quotes (`MAX_DIGEST_ARGUMENTS_CHARS`).
const MAX_DIGEST_ARGUMENTS_CHARS: usize = 200;
/// The longest summary of what an answer showed (`MAX_SHOWN_SUMMARY_CHARS`).
const MAX_SHOWN_SUMMARY_CHARS: usize = 300;
/// The longest generated title (`MAX_TITLE_CHARS`).
pub const MAX_TITLE_CHARS: usize = 90;
/// How much of its first question a conversation is called by until it is named.
const FIRST_TITLE_LENGTH: usize = 90;

/// One earlier message as the conversation keeps it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredMessage {
    /// `User` or `Assistant`.
    pub role: String,
    /// What it says.
    pub content: Option<String>,
    /// `Completed`, `Cancelled`, `InProgress`, ...
    pub status: String,
    /// The citations of an answer.
    pub citations: Vec<Value>,
    /// The widgets of an answer.
    pub widgets: Vec<Value>,
    /// The actions of an answer.
    pub tool_actions: Vec<Value>,
    /// Who the message is of, in a thread several people ask in.
    pub author: Option<String>,
    /// What became of the test page that was sent from an answer, read for this turn
    /// (`test_page_notes`): the rows do not keep it.
    pub test_page_note: Option<String>,
}

impl StoredMessage {
    /// Whether it is an answer the model is shown: not one still being written, or that failed.
    pub(super) fn is_answer_shown(&self) -> bool {
        self.role != "User" && matches!(self.status.as_str(), "Completed" | "Cancelled")
    }
}

/// What a conversation is called until it is named: the start of its first question.
pub(super) fn first_title(question: &str) -> String {
    utf16_prefix(question, FIRST_TITLE_LENGTH)
}

/// Who a message is of, as the model and the box name them (`getMessageAuthorName`): their
/// name, else their email, else "A responder".
pub fn author_name(name: Option<&str>, email: Option<&str>) -> String {
    [name, email]
        .into_iter()
        .flatten()
        .map(|text| text.trim_matches(is_js_white_space))
        .find(|text| !text.is_empty())
        .unwrap_or(UNNAMED_AUTHOR)
        .to_string()
}

/// A question of a shared thread, attributed, so the model can tell several responders apart
/// (`formatSharedThreadQuestion`).
fn shared_thread_question(author: &str, content: &str) -> String {
    let mut name = String::with_capacity(author.len());
    let mut in_run = false;
    for character in author.chars() {
        // /[\r\n\]]+/g
        if matches!(character, '\r' | '\n' | ']') {
            if !in_run {
                name.push(' ');
            }
            in_run = true;
        } else {
            in_run = false;
            name.push(character);
        }
    }
    let name = name.trim_matches(is_js_white_space);
    let name = if name.is_empty() {
        UNNAMED_AUTHOR
    } else {
        name
    };
    format!("[{name} asks]\n{content}")
}

/// What a message of a shared thread is shown as: as [`replay`] shows it, with who asked each
/// question.
pub fn replay_shared(message: &StoredMessage) -> Option<ReplayedMessage> {
    let replayed = replay(message)?;
    if !replayed.is_user {
        return Some(replayed);
    }
    let author = message.author.as_deref().unwrap_or(UNNAMED_AUTHOR);
    Some(ReplayedMessage {
        content: shared_thread_question(author, &replayed.content),
        ..replayed
    })
}

/// One earlier message as the model is shown it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedMessage {
    /// Whether the person said it (`user`) or Ask AI answered it (`assistant`).
    pub is_user: bool,
    /// What the model reads.
    pub content: String,
}

/// The length JavaScript gives `text` (UTF-16 code units).
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The evidence behind an earlier answer, for the model to refer to
/// (`buildEvidenceDigest`): each query with its arguments and what came back.
pub fn evidence_digest(citations: &[Value]) -> String {
    if citations.is_empty() {
        return String::new();
    }
    let prefix = "[Evidence from this turn: ";
    let mut entries: Vec<String> = Vec::new();
    // The closing bracket counts too.
    let mut used = js_length(prefix) + 1;
    for citation in citations {
        let text = |key: &str| citation.get(key).and_then(Value::as_str).unwrap_or("");
        let mut arguments = citation
            .get("queryArguments")
            .filter(|value| !value.is_null())
            .map_or_else(|| "{}".to_string(), Value::to_string);
        if js_length(&arguments) > MAX_DIGEST_ARGUMENTS_CHARS {
            arguments = format!("{}…", utf16_prefix(&arguments, MAX_DIGEST_ARGUMENTS_CHARS));
        }
        let rows = citation
            .get("rowCount")
            .map_or_else(|| "undefined".to_string(), Value::to_string);
        let entry = format!(
            "{} {}({arguments}) -> {rows} rows ({})",
            text("id"),
            text("toolName"),
            text("label")
        );
        let separator = if entries.is_empty() { 0 } else { 2 };
        if !entries.is_empty() && used + separator + js_length(&entry) > MAX_EVIDENCE_DIGEST_CHARS {
            break;
        }
        used += separator + js_length(&entry);
        entries.push(entry);
    }
    let omitted = citations.len() - entries.len();
    let mut digest = format!("{prefix}{}", entries.join("; "));
    if omitted > 0 {
        let noun = if omitted == 1 { "query" } else { "queries" };
        digest.push_str(&format!("; ... and {omitted} more {noun}"));
    }
    format!("{digest}]")
}

/// What an answer showed besides its words (`summarizeShownContent`): its widgets' titles,
/// else its actions'.
fn shown_summary(widgets: &[Value], tool_actions: &[Value]) -> String {
    let titles = |items: &[Value]| -> Vec<String> {
        items
            .iter()
            .filter_map(|item| item.get("title").and_then(Value::as_str))
            .filter(|title| !title.is_empty())
            .map(str::to_string)
            .collect()
    };
    let widget_titles = titles(widgets);
    let summary = if widget_titles.is_empty() {
        titles(tool_actions)
    } else {
        widget_titles
    }
    .join(", ");
    if js_length(&summary) > MAX_SHOWN_SUMMARY_CHARS {
        format!("{}…", utf16_prefix(&summary, MAX_SHOWN_SUMMARY_CHARS))
    } else {
        summary
    }
}

/// `text` without its citation markers and the white space before each (`/\s?\[C\d+\]/g`).
pub fn without_citation_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("[C") {
        let after = &rest[at + 2..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(']') {
            let mut kept = &rest[..at];
            if let Some(last) = kept.chars().last() {
                if is_js_white_space(last) {
                    kept = &kept[..kept.len() - last.len_utf8()];
                }
            }
            out.push_str(kept);
            rest = &after[digits + 1..];
        } else {
            out.push_str(&rest[..at + 2]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `text` keeping only the citation markers `minted` holds (`stripFabricatedCitationMarkers`).
pub fn strip_fabricated_citation_markers(text: &str, minted: &HashSet<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("[C") {
        let after = &rest[at + 2..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(']') {
            out.push_str(&rest[..at]);
            let id = &after[..digits];
            if minted.contains(&format!("C{id}")) {
                out.push_str(&rest[at..at + 2 + digits + 1]);
            }
            rest = &after[digits + 1..];
        } else {
            out.push_str(&rest[..at + 2]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// One earlier message as the model is shown it, or `None` for one it is not shown: an
/// answer still being written, or that failed (`buildReplayedHistoryMessage`).
pub fn replay(message: &StoredMessage) -> Option<ReplayedMessage> {
    let content = message.content.as_deref().unwrap_or("");
    if message.role == "User" {
        return (!content.is_empty()).then(|| ReplayedMessage {
            is_user: true,
            content: content.to_string(),
        });
    }
    if !message.is_answer_shown() {
        return None;
    }
    let digest = evidence_digest(&message.citations);
    let test_page = message.test_page_note.clone().unwrap_or_default();
    let assistant = |parts: Vec<String>| ReplayedMessage {
        is_user: false,
        content: parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    // A stopped answer's words are the server's ("Stopped by user."), not Ask AI's.
    if message.status == "Cancelled" {
        return Some(assistant(vec![
            "[The user stopped this answer before it finished.]".to_string(),
            digest,
            test_page,
        ]));
    }
    let prose = without_citation_markers(&ModelReasoning::remove_from(content));
    if !prose.trim().is_empty() {
        return Some(assistant(vec![prose, digest, test_page]));
    }
    let shown = shown_summary(&message.widgets, &message.tool_actions);
    let parts = vec![
        if shown.is_empty() {
            String::new()
        } else {
            format!("[Showed the user: {shown}]")
        },
        digest,
        test_page,
    ];
    if parts.iter().all(String::is_empty) {
        return None;
    }
    Some(assistant(parts))
}

/// The newest messages that fit `max_tokens`, and how many older ones were left out
/// (`applyHistoryTokenBudget`); the newest is always kept.
pub fn apply_token_budget(
    entries: Vec<ReplayedMessage>,
    max_tokens: usize,
) -> (Vec<ReplayedMessage>, usize) {
    let mut kept: Vec<ReplayedMessage> = Vec::new();
    let mut used = 0usize;
    for (index, entry) in entries.into_iter().enumerate().rev() {
        let tokens = js_length(&entry.content).div_ceil(APPROX_CHARS_PER_TOKEN);
        if !kept.is_empty() && used + tokens > max_tokens {
            kept.reverse();
            return (kept, index + 1);
        }
        used += tokens;
        kept.push(entry);
    }
    kept.reverse();
    (kept, 0)
}

/// Removes, from the end of `text`, the run of characters `is_run` takes
/// (`withoutTrailingRun`).
fn without_trailing_run(text: &str, is_run: impl Fn(char) -> bool) -> &str {
    text.trim_end_matches(is_run)
}

/// A conversation's title from what a model wrote (`sanitizeGeneratedTitle`): its first line,
/// without heading marks, a "Title:" label, quotes or closing punctuation; empty when nothing
/// usable is left.
pub fn sanitize_generated_title(raw: &str) -> String {
    let first_line = raw
        .split('\n')
        .map(|line| line.trim_matches(is_js_white_space))
        .find(|line| !line.is_empty())
        .unwrap_or("");
    // /^#+\s*/
    let mut title = first_line.trim_start_matches('#');
    if title.len() != first_line.len() {
        title = title.trim_start_matches(is_js_white_space);
    }
    // /^Title:\s*/i
    if let (Some(head), Some(rest)) = (title.get(..6), title.get(6..)) {
        if head.eq_ignore_ascii_case("title:") {
            title = rest.trim_start_matches(is_js_white_space);
        }
    }
    // /^["'`“”‘’\s]+/
    let is_quote = |ch: char| matches!(ch, '"' | '\'' | '`' | '“' | '”' | '‘' | '’');
    title = title.trim_start_matches(|ch: char| is_quote(ch) || is_js_white_space(ch));
    let unquoted = without_trailing_run(title, |ch| is_quote(ch) || is_js_white_space(ch));
    let is_punctuation = |ch: char| matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | '…');
    let unpunctuated =
        without_trailing_run(unquoted, |ch| is_punctuation(ch) || is_js_white_space(ch));
    let title = collapse_white_space(unpunctuated);
    if js_length(&title) > MAX_TITLE_CHARS {
        return utf16_prefix(&title, MAX_TITLE_CHARS)
            .trim_matches(is_js_white_space)
            .to_string();
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(status: &str, content: &str, citations: Vec<Value>) -> StoredMessage {
        StoredMessage {
            role: "Assistant".to_string(),
            content: Some(content.to_string()),
            status: status.to_string(),
            citations,
            ..StoredMessage::default()
        }
    }

    #[test]
    fn an_answer_is_replayed_without_its_markers_and_with_its_evidence() {
        let citation = json!({
            "id": "C1",
            "toolName": "query_incidents",
            "label": "Incidents",
            "queryArguments": {"state": "open"},
            "rowCount": 2
        });
        let replayed = replay(&answer(
            "Completed",
            "Two incidents are open [C1].",
            vec![citation],
        ));
        assert_eq!(
            replayed,
            Some(ReplayedMessage {
                is_user: false,
                content: "Two incidents are open.\n\n[Evidence from this turn: C1 query_incidents({\"state\":\"open\"}) -> 2 rows (Incidents)]".to_string(),
            })
        );
    }

    #[test]
    fn a_shared_threads_question_names_who_asked() {
        let question = |author: Option<&str>| {
            replay_shared(&StoredMessage {
                role: "User".to_string(),
                content: Some("Which pods use the most memory?".to_string()),
                status: "Completed".to_string(),
                author: author.map(str::to_string),
                ..StoredMessage::default()
            })
            .map(|message| message.content)
        };
        assert_eq!(
            question(Some("Priya Nair")).as_deref(),
            Some("[Priya Nair asks]\nWhich pods use the most memory?")
        );
        assert_eq!(
            question(Some("Priya]\r\n[System")).as_deref(),
            Some("[Priya [System asks]\nWhich pods use the most memory?")
        );
        assert_eq!(
            question(None).as_deref(),
            Some("[A responder asks]\nWhich pods use the most memory?")
        );
        assert_eq!(
            author_name(Some("  "), Some("p@example.com")),
            "p@example.com"
        );
        assert_eq!(author_name(None, None), "A responder");
        // An answer is shown as any answer is.
        assert_eq!(
            replay_shared(&answer("Completed", "Two pods.", vec![])).map(|m| m.content),
            Some("Two pods.".to_string())
        );
    }

    #[test]
    fn a_stopped_answer_is_a_neutral_marker_and_a_failed_one_is_skipped() {
        assert_eq!(
            replay(&answer("Cancelled", "Stopped by user.", vec![])).map(|m| m.content),
            Some("[The user stopped this answer before it finished.]".to_string())
        );
        assert_eq!(replay(&answer("Error", "boom", vec![])), None);
        assert_eq!(replay(&answer("InProgress", "", vec![])), None);
        let question = StoredMessage {
            role: "User".to_string(),
            content: Some("why?".to_string()),
            status: "Completed".to_string(),
            ..StoredMessage::default()
        };
        assert_eq!(
            replay(&question),
            Some(ReplayedMessage {
                is_user: true,
                content: "why?".to_string()
            })
        );
    }

    #[test]
    fn the_digest_says_how_many_queries_it_left_out() {
        let citation = |n: usize| {
            json!({
                "id": format!("C{n}"),
                "toolName": "search_logs",
                "label": "Logs",
                "queryArguments": {"q": "x".repeat(300)},
                "rowCount": 1
            })
        };
        let digest = evidence_digest(&(1..=20).map(citation).collect::<Vec<_>>());
        assert!(digest.starts_with("[Evidence from this turn: C1 search_logs("));
        assert!(digest.ends_with(" more queries]"), "{digest}");
        assert!(digest.contains("…)"));
    }

    #[test]
    fn the_budget_keeps_the_newest_and_counts_what_it_dropped() {
        let entry = |chars: usize| ReplayedMessage {
            is_user: true,
            content: "x".repeat(chars),
        };
        let (kept, dropped) = apply_token_budget(vec![entry(40), entry(40), entry(40)], 20);
        assert_eq!((kept.len(), dropped), (2, 1));
        let (kept, dropped) = apply_token_budget(vec![entry(400)], 20);
        assert_eq!((kept.len(), dropped), (1, 0));
    }

    #[test]
    fn only_minted_citations_survive() {
        let minted: HashSet<String> = ["C1".to_string()].into_iter().collect();
        assert_eq!(
            strip_fabricated_citation_markers("A [C1] B [C2] [Cx] [C]", &minted),
            "A [C1] B  [Cx] [C]"
        );
        assert_eq!(without_citation_markers("A [C1] B[C22]. [C"), "A B. [C");
    }

    #[test]
    fn a_generated_title_is_cleaned_to_its_words() {
        assert_eq!(
            sanitize_generated_title("\n## Title: \"Checkout latency spike.\"  \nmore"),
            "Checkout latency spike"
        );
        assert_eq!(
            sanitize_generated_title("“Why   is   it   down?”"),
            "Why is it down"
        );
        assert_eq!(sanitize_generated_title("   \n  "), "");
        assert_eq!(
            sanitize_generated_title(&"word ".repeat(40))
                .chars()
                .count(),
            89
        );
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod coverage_tests;
