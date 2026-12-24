//! What a run writes to its log (`RunWorkflow.log`): one line at a time, each behind the time it
//! was written at.

use chrono::{DateTime, Utc};
use ou_config::js_json::{self, JsObject, JsValue};

use crate::engine::WorkflowStore;
use crate::js;
use crate::redaction::{cap_workflow_logs_text, redact_secrets_from_string};
use crate::run_queue::run_log_time;

/// The most of one value the log writes: 64 KB of text (`MAX_LOG_VALUE_LENGTH`).
const MAX_LOG_VALUE_LENGTH: usize = 64 * 1024;

/// A run that has written more lines than this is held to twice its log's length while it goes
/// on, and not only once it ends.
const LINES_NEVER_CUT_EARLY: usize = 64;

/// The most of a person's name the log writes, in characters
/// (`WORKFLOW_TEST_RUN_STARTER_MAX_LENGTH`).
const MAX_NAME_LENGTH: usize = 100;

/// The line the log of a test run opens with (`getWorkflowTestRunLogLine`): the person `started_by`
/// ran the workflow by hand while it is turned off. None for any other run.
pub(super) async fn test_run_line(
    store: &dyn WorkflowStore,
    is_test_run: bool,
    started_by: Option<&str>,
) -> Option<String> {
    if !is_test_run {
        return None;
    }
    let names = match started_by {
        Some(user_id) => store.names_of_person(user_id).await,
        None => Vec::new(),
    };
    let mut names = names.iter().map(|name| on_one_line(name));
    let started_by = names.find(|name| !name.is_empty());
    Some(format!(
        "Test run, started by {} while this workflow is turned off.",
        started_by.as_deref().unwrap_or("hand")
    ))
}

/// A person's name as the log quotes it (`getWorkflowTestRunStarter`). It is theirs to choose, so
/// it neither starts a line of its own nor fills the log.
fn on_one_line(name: &str) -> String {
    let words: Vec<&str> = name
        .split(js::is_js_whitespace)
        .filter(|word| !word.is_empty())
        .collect();
    let name = words.join(" ");
    if name.chars().count() <= MAX_NAME_LENGTH {
        return name;
    }
    let kept: String = name.chars().take(MAX_NAME_LENGTH - 1).collect();
    format!("{}…", kept.trim_end())
}

/// The lines a run has written. What is hidden from its log is taken out of a line before the
/// line is cut, so no cut leaves half of it there.
#[derive(Debug)]
pub(super) struct RunLog {
    lines: Vec<String>,
    /// The length of the lines and of the breaks between them.
    length: usize,
    /// The most the row holds of it.
    max_chars: usize,
}

impl RunLog {
    /// The log of a run that goes on after `written`: nothing, for one that starts.
    pub(super) fn going_on(written: &str, max_chars: usize) -> Self {
        let mut log = Self {
            lines: Vec::new(),
            length: 0,
            max_chars,
        };
        if !written.is_empty() {
            log.push(written.to_string());
        }
        log
    }

    /// Writes `text`, said at `at`, without what is `hidden`.
    pub(super) fn say(&mut self, at: DateTime<Utc>, text: &str, hidden: &[String]) {
        let text = cut_text(&redact_secrets_from_string(text, hidden));
        self.push(format!("{}: {text}", run_log_time(at)));
    }

    /// Writes a step's settings, or what it returned, as one line of JSON (`cutLogValues`): each
    /// value cut on its own. They come with what is hidden taken out.
    pub(super) fn say_values(&mut self, at: DateTime<Utc>, values: &JsValue) {
        let text = match values {
            JsValue::Object(values) => {
                let cut: JsObject = values
                    .iter()
                    .map(|(name, value)| (name, cut_value(value)))
                    .collect();
                js_json::stringify(&cut.into())
            }
            other => cut_text(&js_json::stringify(other)),
        };
        self.push(format!("{}: {text}", run_log_time(at)));
    }

    fn push(&mut self, line: String) {
        self.length += js::utf16_len(&line) + 1;
        self.lines.push(line);
        if self.lines.len() > LINES_NEVER_CUT_EARLY && self.length > self.max_chars * 2 {
            let kept = cap_workflow_logs_text(&self.lines.join("\n"), self.max_chars);
            self.length = js::utf16_len(&kept) + 1;
            self.lines = vec![kept];
        }
    }

    /// The log as its row holds it (`cleanLogs`, `formatLogsForPersistence`): without what is
    /// `hidden` by now, which may have been read or returned after a line was written.
    pub(super) fn text(&self, hidden: &[String]) -> String {
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|line| redact_secrets_from_string(line, hidden))
            .collect();
        cap_workflow_logs_text(&lines.join("\n"), self.max_chars)
    }
}

/// `text`, or as much of it as the log writes of one value and how much more there is
/// (`cutLogText`).
fn cut_text(text: &str) -> String {
    let length = js::utf16_len(text);
    if length <= MAX_LOG_VALUE_LENGTH {
        return text.to_string();
    }
    let kept = js::utf16_prefix(text, MAX_LOG_VALUE_LENGTH);
    let left_out = js::with_thousands(length - js::utf16_len(kept));
    format!("{kept}… ({left_out} more characters left out)")
}

/// One value as the log writes it (`cutLogValue`): a list or an object that is too long is its
/// JSON, cut short.
fn cut_value(value: &JsValue) -> JsValue {
    match value {
        JsValue::String(text) => cut_text(text).into(),
        JsValue::Array(_) | JsValue::Object(_) => {
            let json = js_json::stringify(value);
            if js::utf16_len(&json) <= MAX_LOG_VALUE_LENGTH {
                value.clone()
            } else {
                cut_text(&json).into()
            }
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    const MAX: usize = 512 * 1024;

    fn at(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 3, 9, 5, second)
            .single()
            .unwrap_or_default()
    }

    /// Lines as Node wrote them.
    #[test]
    fn each_line_begins_with_its_time_and_hides_what_is_hidden() {
        let mut log = RunLog::going_on("", MAX);
        let hidden = ["hunter2".to_string()];
        log.say(at(1), "Executing Component: ask-1", &hidden);
        log.say(at(2), "The word is hunter2.", &hidden);
        let values =
            js_json::parse(r#"{"title":"Roll out","about":{"b":1,"a":null},"minutes":30}"#);
        log.say_values(at(3), &values.unwrap_or_default());
        let lines = [
            "Dec 3, 2026, 09:05:01 UTC: Executing Component: ask-1",
            "Dec 3, 2026, 09:05:02 UTC: The word is [REDACTED].",
            r#"Dec 3, 2026, 09:05:03 UTC: {"title":"Roll out","about":{"b":1,"a":null},"minutes":30}"#,
        ];
        assert_eq!(log.text(&hidden), lines.join("\n"));

        // What a later step returned is hidden in the lines before it too.
        let learned = ["hunter2".to_string(), "Roll out".to_string()];
        let mut on = RunLog::going_on(&log.text(&hidden), MAX);
        on.say(at(4), "Awake.", &learned);
        let expected = format!(
            "{}\nDec 3, 2026, 09:05:04 UTC: Awake.",
            lines.join("\n").replace("Roll out", "[REDACTED]")
        );
        assert_eq!(on.text(&learned), expected);
    }

    #[test]
    fn a_long_value_is_cut_with_how_much_is_left_out() {
        let mark = "… (1,234 more characters left out)";
        let long = "a".repeat(MAX_LOG_VALUE_LENGTH + 1_234);
        assert_eq!(
            cut_text(&long),
            format!("{}{mark}", "a".repeat(MAX_LOG_VALUE_LENGTH))
        );
        // A character of two halves is kept whole or left out whole.
        let emoji = format!("{}\u{1F600}b", "a".repeat(MAX_LOG_VALUE_LENGTH - 1));
        assert_eq!(
            cut_text(&emoji),
            format!(
                "{}… (3 more characters left out)",
                "a".repeat(MAX_LOG_VALUE_LENGTH - 1)
            )
        );

        // Each value of a step on its own, and a list or an object as its JSON.
        let mut log = RunLog::going_on("", MAX);
        let list = json!([long, 1]);
        let values = JsObject::from([
            ("short", "whole".into()),
            ("long", long.as_str().into()),
            ("list", JsValue::from(&list)),
            ("count", JsValue::Number(3.0)),
        ]);
        log.say_values(at(0), &values.into());
        let json = js_json::stringify(&JsValue::from(&list));
        let cut_list = format!(
            "{}… ({} more characters left out)",
            &json[..MAX_LOG_VALUE_LENGTH],
            js::with_thousands(json.len() - MAX_LOG_VALUE_LENGTH)
        );
        let written = JsObject::from([
            ("short", "whole".into()),
            ("long", cut_text(&long).into()),
            ("list", cut_list.into()),
            ("count", JsValue::Number(3.0)),
        ]);
        assert_eq!(
            log.text(&[]),
            format!(
                "Dec 3, 2026, 09:05:00 UTC: {}",
                js_json::stringify(&written.into())
            )
        );
    }

    #[test]
    fn a_run_that_writes_without_end_keeps_its_first_and_last_lines() {
        let mut log = RunLog::going_on("", 2_000);
        for number in 0..5_000 {
            log.say(at(0), &format!("line {number}"), &[]);
            assert!(log.lines.len() <= 200, "{}", log.lines.len());
        }
        let text = log.text(&[]);
        assert!(js::utf16_len(&text) <= 2_000, "{}", text.len());
        assert!(
            text.starts_with("Dec 3, 2026, 09:05:00 UTC: line 0\n"),
            "{text}"
        );
        assert!(text.ends_with(": line 4999"), "{text}");
        assert!(text.contains("to fit workflow log size limit"), "{text}");
    }
}
