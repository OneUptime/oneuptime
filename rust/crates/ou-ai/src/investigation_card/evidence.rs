//! What "Load rows" shows of a citation (`Server/Utils/AI/SRE/InvestigationEvidenceRerun.ts`):
//! the table, chart, list or card its read leaves under an answer, or its rows as text where it
//! leaves none. One answer for the card of an incident, of an alert and of a security case.

use std::borrow::Cow;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use crate::agentic::ToolExecutionOutcome;
use crate::investigation_report::{iso_date, InvestigationToolCall};
use crate::read_widgets::of_source;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most text of a read a card is sent, in UTF-16 units (`MAX_EVIDENCE_TEXT_LENGTH`).
const MAX_TEXT_LENGTH: usize = 20_000;

/// What the card is sent of `tool_call`, run again as the person looking at it, or what to tell
/// them when it could not be read. `is_pinned`: its window is the one it was investigated in.
///
/// # Errors
///
/// What the read said, when it failed.
pub fn evidence_rows(
    tool_call: &InvestigationToolCall,
    outcome: Result<ToolExecutionOutcome, String>,
    is_pinned: bool,
    now: DateTime<Utc>,
) -> Result<Value, String> {
    let failed = |message: String| match message.is_empty() {
        true => "This evidence could not be loaded.".to_owned(),
        false => message,
    };
    let outcome = match outcome {
        Ok(outcome) if outcome.success => outcome,
        Ok(outcome) => return Err(failed(outcome.error_message.unwrap_or_default())),
        Err(message) => return Err(failed(message)),
    };
    let details = outcome.details.unwrap_or_default();
    let mut rows = json!({
        "citationId": tool_call.citation_id,
        "toolName": tool_call.tool_name,
        // As the read says it now: how many it counted may be another number.
        "label": Some(details.label)
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| tool_call.label.clone()),
        "rowCount": outcome.row_count.unwrap_or(0),
        "isTruncated": details.is_truncated,
        "executedAt": iso_date(now),
        "isPinnedToInvestigationTime": is_pinned,
    });
    match details.widget {
        Some(widget) => rows["widget"] = of_source(widget, "W1", &tool_call.citation_id),
        None => {
            // Credentials in what a tool read are held back, as they were from the model.
            let mut text = ToolResultSerializer::redact_and_omit_embedded_data(
                &for_a_person(&outcome.text),
                RedactionOptions::default(),
            )
            .text;
            if text.encode_utf16().count() > MAX_TEXT_LENGTH {
                let units: Vec<u16> = text.encode_utf16().take(MAX_TEXT_LENGTH).collect();
                text = String::from_utf16_lossy(&units);
                rows["isTruncated"] = json!(true);
            }
            rows["text"] = json!(text);
        }
    }
    if let Some(executed_at) = tool_call.executed_at {
        rows["investigatedAt"] = json!(iso_date(executed_at));
    }
    Ok(rows)
}

/// `answer` as a person reads it: what a model is told as JSON is said in lines, a field in each.
fn for_a_person(answer: &str) -> Cow<'_, str> {
    match serde_json::from_str(answer) {
        Ok(told @ (Value::Object(_) | Value::Array(_))) => {
            Cow::Owned(lines_of(None, &told).join("\n"))
        }
        _ => Cow::Borrowed(answer),
    }
}

/// The lines that say `value`, the value of `field`; none when it is empty.
fn lines_of(field: Option<&str>, value: &Value) -> Vec<String> {
    let said = match value {
        Value::Null => return Vec::new(),
        Value::Bool(is_so) => if *is_so { "yes" } else { "no" }.to_owned(),
        Value::Number(number) => number.to_string(),
        // What a number is can be told by the name of its field alone.
        Value::String(text) => {
            ToolResultSerializer::redact_field_and_omit_embedded_data(
                text,
                RedactionOptions::default(),
                field,
            )
            .text
        }
        Value::Array(items) => {
            let lines = items.iter().flat_map(|item| {
                let lines = lines_of(field, item).into_iter().enumerate();
                lines.map(|(at, line)| format!("{} {line}", if at == 0 { "-" } else { " " }))
            });
            return lines.collect();
        }
        Value::Object(fields) => {
            let lines = fields
                .iter()
                .flat_map(|(name, value)| under_its_name(name, value));
            return lines.collect();
        }
    };
    said.trim().lines().map(str::to_owned).collect()
}

/// The lines that say `value`: after its name where one line does, else below it.
fn under_its_name(name: &str, value: &Value) -> Vec<String> {
    let lines = lines_of(Some(name), value);
    let name = in_words(name);
    match lines.as_slice() {
        [] => Vec::new(),
        [line] if !value.is_array() && !value.is_object() => vec![format!("{name}: {line}")],
        lines => std::iter::once(format!("{name}:"))
            .chain(lines.iter().map(|line| format!("  {line}")))
            .collect(),
    }
}

/// The name of a field in words: "sampleCount" is "Sample count". One that is no name of a field,
/// as where a list is kept by the names of its things, stays as it is.
fn in_words(name: &str) -> String {
    let is_field = name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.chars().all(|letter| letter.is_ascii_alphanumeric());
    if !is_field {
        return name.to_owned();
    }
    let mut words = String::with_capacity(name.len() + 4);
    let mut before = '_';
    for letter in name.chars() {
        if letter.is_ascii_uppercase() && !before.is_ascii_uppercase() {
            words.push(' ');
        }
        words.push(match words.is_empty() {
            true => letter.to_ascii_uppercase(),
            false => letter.to_ascii_lowercase(),
        });
        before = letter;
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_a_model_reads_as_json_is_said_in_lines() {
        let answer = json!({
            "findings": [
                { "title": "Nobody is told", "fix": "Add a policy.\nThen a person." },
                { "title": "No status page", "fix": null },
            ],
            "isDismissed": false,
            "labels": [],
            "monitor": { "name": "Checkout API", "onCallPolicies": ["Checkout", "Night shift"] },
            "byRegion": { "eu-west-1 (Ireland)": 2 },
            "phone": "02012345678",
            "sampleCount": 12,
        });
        assert_eq!(
            for_a_person(&answer.to_string()),
            "By region:
  eu-west-1 (Ireland): 2
Findings:
  - Fix:
      Add a policy.
      Then a person.
    Title: Nobody is told
  - Title: No status page
Is dismissed: no
Monitor:
  Name: Checkout API
  On call policies:
    - Checkout
    - Night shift
Phone: [redacted-phone]
Sample count: 12"
        );
        assert_eq!(for_a_person("[1, {}, [2, 3]]"), "- 1\n- - 2\n  - 3");
        // Rows of text, a sentence and a lone figure are said as they are.
        for text in ["Monitors (1 found)\n- name=Checkout API", "12", ""] {
            assert_eq!(for_a_person(text), text);
        }
        assert_eq!(in_words("traceID"), "Trace id");
        assert_eq!(in_words("p95Ms"), "P95 ms");
        assert_eq!(in_words("Checkout API"), "Checkout API");
    }
}
