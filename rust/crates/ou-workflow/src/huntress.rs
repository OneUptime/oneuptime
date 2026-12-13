//! A Huntress webhook event as Node reads it for the Huntress Incident Report
//! trigger: the event itself (Common/Types/Huntress/HuntressWebhook.ts,
//! `parseHuntressWebhook`), whether the trigger's Only These Organizations
//! lets it through (Huntress/HuntressOrganizationFilter.ts), and the values
//! the run starts with (Types/Workflow/HuntressTrigger.ts,
//! `getHuntressDeliveryValues`).
//!
//! Two differences are left, as elsewhere in this crate: an object's keys
//! are read in sorted order (see [`crate::js`]), so of more than
//! [`MAX_INDICATOR_TYPES`] indicator types the first in that order are
//! kept, where Node keeps the first it was sent; and text cut short ends on
//! a whole character, where JavaScript's `slice` can keep half of an emoji.

use serde_json::{json, Map, Value};

use crate::js::{is_js_whitespace, js_trim, utf16_len, utf16_prefix};

/// The incident report events Huntress sends (`HuntressWebhookEventType`).
const INCIDENT_REPORT_CREATED: &str = "incident_report.created";
const INCIDENT_REPORT_CLOSED: &str = "incident_report.closed";
const INCIDENT_REPORT_COMMENT_ADDED: &str = "incident_report.comment_added";

/// The statuses of a report that needs nobody any more
/// (`HUNTRESS_FINISHED_REPORT_STATUSES`).
const FINISHED_REPORT_STATUSES: [&str; 4] =
    ["closed", "dismissed", "partner_dismissed", "deleting"];

/// The severities Huntress documents (`AllHuntressSeverities`).
const SEVERITIES: [&str; 3] = ["critical", "high", "low"];

/// How much of each text field is kept (`HUNTRESS_MAX_SUBJECT_LENGTH`, ...),
/// in UTF-16 units.
const MAX_SUBJECT_LENGTH: usize = 300;
const MAX_SUMMARY_LENGTH: usize = 20_000;
const MAX_COMMENT_LENGTH: usize = 20_000;
const MAX_NAME_LENGTH: usize = 200;
/// The longest status and platform kept.
const MAX_WORD_LENGTH: usize = 64;
/// How many indicator types are kept (`HUNTRESS_MAX_INDICATOR_TYPES`).
const MAX_INDICATOR_TYPES: usize = 20;
/// How much of another event's type an answer names.
const MAX_OTHER_EVENT_TYPE_LENGTH: usize = 100;
/// The longest id a payload may name: Huntress ids are 64-bit integers.
const MAX_ID_DIGITS: usize = 19;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A webhook body as Node reads it (`ParsedHuntressWebhook`).
#[derive(Debug)]
pub(crate) enum ParsedWebhook {
    /// An event about an incident report.
    IncidentReport(Box<IncidentReport>),
    /// A well-formed event that is not about an incident report: its type,
    /// as the answer names it.
    NotAnIncidentReport(String),
    /// Why the body is not a Huntress event.
    Invalid(String),
}

/// What an incident report event says (`HuntressIncidentReportEvent`), as
/// far as the webhook and the values it hands the run read it.
#[derive(Debug)]
pub(crate) struct IncidentReport {
    event_type: &'static str,
    /// The report's id, a positive integer as text.
    pub(crate) report_id: String,
    organization_id: Option<String>,
    organization_name: Option<String>,
    severity: Option<&'static str>,
    /// As Huntress wrote it, lower-cased.
    status: Option<String>,
    subject: Option<String>,
    summary: Option<String>,
    platform: Option<String>,
    indicator_counts: Vec<(String, i64)>,
    comment: Option<String>,
}

/// `parseHuntressWebhook`: a body (already parsed from JSON) read into an
/// incident report event, or why it is not one.
pub(crate) fn parse_webhook(body: &Value) -> ParsedWebhook {
    let Some(body) = body.as_object() else {
        return ParsedWebhook::Invalid("The request body is not a JSON object.".to_string());
    };
    let Some(event_type) = body
        .get("event_type")
        .and_then(Value::as_str)
        .filter(|event_type| !js_trim(event_type).is_empty())
    else {
        return ParsedWebhook::Invalid("The request body has no event_type.".to_string());
    };
    // Matched as sent: a type with space around it is another event's.
    let Some(event_type) = [
        INCIDENT_REPORT_CREATED,
        INCIDENT_REPORT_CLOSED,
        INCIDENT_REPORT_COMMENT_ADDED,
    ]
    .into_iter()
    .find(|known| *known == event_type) else {
        let named = utf16_prefix(js_trim(event_type), MAX_OTHER_EVENT_TYPE_LENGTH);
        return ParsedWebhook::NotAnIncidentReport(named.to_string());
    };
    let Some(report_id) = read_id(body.get("id")) else {
        return ParsedWebhook::Invalid(format!(
            "The {event_type} event has no incident report id."
        ));
    };
    let organization = body.get("organization").and_then(Value::as_object);
    let in_organization = |name: &str| organization.and_then(|organization| organization.get(name));
    let text = |name: &str, max_length: usize| read_text(body.get(name), max_length);
    ParsedWebhook::IncidentReport(Box::new(IncidentReport {
        event_type,
        report_id,
        // `organization_id` is the field Huntress deprecated for it.
        organization_id: read_id(in_organization("id"))
            .or_else(|| read_id(body.get("organization_id"))),
        organization_name: read_text(in_organization("name"), MAX_NAME_LENGTH),
        severity: read_severity(body.get("severity")),
        status: text("status", MAX_WORD_LENGTH).map(|status| status.to_lowercase()),
        subject: text("subject", MAX_SUBJECT_LENGTH),
        summary: text("summary", MAX_SUMMARY_LENGTH),
        platform: text("platform", MAX_WORD_LENGTH),
        indicator_counts: read_indicator_counts(body.get("indicator_counts")),
        comment: text("comment", MAX_COMMENT_LENGTH),
    }))
}

impl IncidentReport {
    /// The trigger's Event (`getHuntressTriggerEvent`): a comment is a
    /// comment whatever the report's status; a report that is over is
    /// closed, whichever event carried it.
    pub(crate) fn trigger_event(&self) -> &'static str {
        if self.event_type == INCIDENT_REPORT_COMMENT_ADDED {
            return "comment-added";
        }
        let is_finished = self.status.as_deref().is_some_and(|status| {
            FINISHED_REPORT_STATUSES.contains(&js_trim(status).to_lowercase().as_str())
        });
        match self.event_type == INCIDENT_REPORT_CLOSED || is_finished {
            true => "closed",
            false => "created",
        }
    }

    /// Whether the trigger's Only These Organizations (`setting`, one
    /// organization a line, by name in any case or by id) lets the report
    /// through (`isHuntressOrganizationWatched`). One that lists none lets
    /// every report through, a report that names no organization too.
    pub(crate) fn is_watched_by(&self, setting: Option<&Value>) -> bool {
        let mut filter = setting
            .and_then(Value::as_str)
            .unwrap_or_default()
            .split('\n')
            .map(js_trim)
            .filter(|entry| !entry.is_empty())
            .peekable();
        if filter.peek().is_none() {
            return true;
        }
        let name = self
            .organization_name
            .as_deref()
            .map(|name| js_trim(name).to_lowercase());
        filter.any(|entry| {
            self.organization_id.as_deref() == Some(entry)
                || name.as_deref() == Some(entry.to_lowercase().as_str())
        })
    }

    /// What the run starts with (`getHuntressDeliveryValues`): the report's
    /// fields under the trigger's value ids, its indicator counts, and when
    /// it was received.
    pub(crate) fn delivery_values(&self, received_at: &str) -> Value {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        let indicator_counts: Map<String, Value> = self
            .indicator_counts
            .iter()
            // JavaScript's `counts["__proto__"] = n` sets no key.
            .filter(|(kind, _)| kind != "__proto__")
            .map(|(kind, count)| (kind.clone(), Value::from(*count)))
            .collect();
        json!({
            "event": self.trigger_event(),
            "report-id": self.report_id,
            "severity": self.severity.unwrap_or_default(),
            "status": text(&self.status),
            "subject": text(&self.subject),
            "summary": text(&self.summary),
            "organization": text(&self.organization_name),
            "organization-id": text(&self.organization_id),
            "platform": text(&self.platform),
            "comment": text(&self.comment),
            "indicator-counts": indicator_counts,
            "received-at": received_at,
        })
    }
}

/// `readHuntressId`: a positive integer, sent as a JSON number or as text
/// (without leading zeros), as text; anything else is no id.
fn read_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(number) => number
            .as_f64()
            .filter(|number| is_safe_integer(*number) && *number > 0.0)
            .map(|number| format!("{number:.0}")),
        Value::String(text) => {
            let trimmed = js_trim(text);
            let is_id = (1..=MAX_ID_DIGITS).contains(&trimmed.len())
                && trimmed.bytes().all(|byte| byte.is_ascii_digit())
                && !trimmed.starts_with('0');
            is_id.then(|| trimmed.to_string())
        }
        _ => None,
    }
}

/// `Number.isSafeInteger`.
fn is_safe_integer(number: f64) -> bool {
    number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER
}

/// `readHuntressText`: text trimmed and cut to at most `max_length` UTF-16
/// units, ending in an ellipsis when cut; none when it is no text or empty.
fn read_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    let trimmed = js_trim(value?.as_str()?);
    if trimmed.is_empty() {
        return None;
    }
    if utf16_len(trimmed) <= max_length {
        return Some(trimmed.to_string());
    }
    let kept =
        utf16_prefix(trimmed, max_length.saturating_sub(1)).trim_end_matches(is_js_whitespace);
    Some(format!("{kept}\u{2026}"))
}

/// `parseHuntressSeverity`: the severity named, case and space around it
/// aside, when Huntress documents it.
fn read_severity(value: Option<&Value>) -> Option<&'static str> {
    let named = js_trim(value?.as_str()?).to_lowercase();
    SEVERITIES.into_iter().find(|severity| *severity == named)
}

/// `readIndicatorCounts`: the first [`MAX_INDICATOR_TYPES`] types named as
/// Huntress names them (`[a-z0-9_]`, at most 64 long), each with a count
/// that is a positive safe integer.
fn read_indicator_counts(value: Option<&Value>) -> Vec<(String, i64)> {
    let Some(counts) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    counts
        .iter()
        .filter_map(|(kind, count)| {
            let count = count
                .as_f64()
                .filter(|count| is_safe_integer(*count) && *count > 0.0)?;
            let is_type = (1..=64).contains(&kind.len())
                && kind
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
            is_type.then(|| (kind.clone(), count as i64))
        })
        .take(MAX_INDICATOR_TYPES)
        .collect()
}
