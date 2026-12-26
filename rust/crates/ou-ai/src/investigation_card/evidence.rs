//! What "Load rows" shows of a citation (`Server/Utils/AI/SRE/InvestigationEvidenceRerun.ts`):
//! the table, chart, list or card its read leaves under an answer, or its rows as text where it
//! leaves none. One answer for the card of an incident, of an alert and of a security case.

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
                &outcome.text,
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
