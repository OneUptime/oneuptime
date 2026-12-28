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

use chrono::{DateTime, Utc};
use ou_markdown::{neutralize_chat_control_sequences, WORD_JOINER_STR};
use serde_json::{json, Map, Value};

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::js::{is_js_whitespace, js_trim, utf16_len, utf16_prefix};
use crate::step_log::StepLog;
use crate::types::WorkflowError;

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

/// Indicator counts read back in `readHuntressRunEvent`: any key up to 64 chars with a
/// positive safe integer count.
fn read_run_indicator_counts(value: Option<&Value>) -> Vec<(String, i64)> {
    let Some(counts) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    counts
        .iter()
        .filter_map(|(kind, count)| {
            let count = count
                .as_f64()
                .filter(|count| is_safe_integer(*count) && *count > 0.0)?;
            (utf16_len(kind) <= 64).then(|| (kind.clone(), count as i64))
        })
        .collect()
}

// ============================================================================
// Huntress Incident Report Trigger Execution (`Huntress.ts`, `HuntressTrigger.ts`,
// `HuntressIncidentReportText.ts`)
// ============================================================================

const HUNTRESS_PORTAL_ORIGIN: &str = "https://huntress.io";
const HUNTRESS_SEVERITY_WHEN_UNKNOWN: &str = "high";
const HUNTRESS_LABEL_WHEN_NO_ORGANIZATION: &str = "Huntress";
const HUNTRESS_MAX_LABEL_NAME_LENGTH: usize = 100;
const HUNTRESS_MAX_INCIDENT_TITLE_LENGTH: usize = 500;
const MAX_AFFECTED_NAME_LENGTH: usize = 200;
const SUBJECT_HOST_MARKER: &str = "incident on ";

const HUNTRESS_RUN_EVENT_PROBLEM: &str = "Event must be created, comment-added or closed.";
const HUNTRESS_RUN_REPORT_ID_PROBLEM: &str =
    "Report ID must be the number of a Huntress incident report, such as 1234.";

const DISTINCT_COLORS: [&str; 10] = [
    "#6366f1", // Indigo500
    "#d97706", // Amber600
    "#0d9488", // Teal600
    "#ec4899", // Pink500
    "#65a30d", // Lime600
    "#0284c7", // Sky600
    "#ef4444", // Red500
    "#a855f7", // Purple500
    "#16a34a", // Green600
    "#d946ef", // Fuchsia500
];

/// Deterministic label color matching `Common/Utils/DistinctColor.ts::pickColorForName`.
pub(crate) fn pick_color_for_name(name: &str) -> &'static str {
    let mut hash: i32 = 0;
    for unit in name.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    let idx = (hash.unsigned_abs() as usize) % DISTINCT_COLORS.len();
    DISTINCT_COLORS[idx]
}

/// Runs the `huntress-incident-report` trigger component, matching Node's
/// `HuntressWorkflowTrigger.run` (`Server/Types/Workflow/Components/Huntress.ts`):
/// validates the event, computes all 19 trigger values (including `incident-title`,
/// `incident-description`, `note`, `affected`, `platform`, `indicators`, `report-url`),
/// resolves `incident-severity-id` and `organization-label-id` from the database, and logs
/// the trigger summary line.
pub(crate) async fn run_huntress_trigger(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let now = Utc::now();
    let parsed = read_huntress_run_event(args, now)?;

    let mut return_values = build_huntress_trigger_values(&parsed);

    let incident_severity_id = resolve_incident_severity_id(
        ctx.model_store.as_ref(),
        ctx.project_id,
        parsed.severity,
        args,
        ctx.logs,
    )
    .await;
    return_values.insert(
        "incident-severity-id".to_string(),
        Value::String(incident_severity_id),
    );

    let org_label_name = get_organization_label_name(&parsed.event);
    let org_label_id = resolve_organization_label_id(
        ctx.model_store.as_ref(),
        ctx.project_id,
        &org_label_name,
        ctx.logs,
    )
    .await;
    return_values.insert(
        "organization-label-id".to_string(),
        Value::String(org_label_id),
    );

    ctx.logs.push(format!(
        "Huntress incident report {}: {}.",
        parsed.event.report_id, parsed.trigger_event
    ));

    Ok(ComponentRunOutcome::ok("out", Value::Object(return_values)))
}

struct ParsedRunEvent {
    event: IncidentReport,
    trigger_event: &'static str,
    severity: &'static str,
    received_at: String,
}

fn read_trigger_event(value: Option<&Value>) -> Option<&'static str> {
    match value {
        None | Some(Value::Null) => Some("created"),
        Some(Value::String(s)) => {
            let normalized = js_trim(s).to_lowercase();
            if normalized.is_empty() {
                return Some("created");
            }
            match normalized.as_str() {
                "created" => Some("created"),
                "comment-added" => Some("comment-added"),
                "closed" => Some("closed"),
                _ => None,
            }
        }
        _ => None,
    }
}

fn read_iso_date(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?;
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    let dt = DateTime::parse_from_rfc3339(trimmed).ok()?;
    Some(
        dt.with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    )
}

fn read_huntress_run_event(
    args: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<ParsedRunEvent, WorkflowError> {
    let trigger_event = read_trigger_event(args.get("event"))
        .ok_or_else(|| WorkflowError::BadData(HUNTRESS_RUN_EVENT_PROBLEM.to_string()))?;
    let report_id = read_id(args.get("report-id"))
        .ok_or_else(|| WorkflowError::BadData(HUNTRESS_RUN_REPORT_ID_PROBLEM.to_string()))?;
    let status = read_text(args.get("status"), MAX_WORD_LENGTH).map(|s| s.to_lowercase());
    let parsed_severity = read_severity(args.get("severity"));
    let event_type = match trigger_event {
        "comment-added" => INCIDENT_REPORT_COMMENT_ADDED,
        "closed" => INCIDENT_REPORT_CLOSED,
        _ => INCIDENT_REPORT_CREATED,
    };

    let event = IncidentReport {
        event_type,
        report_id,
        organization_id: read_id(args.get("organization-id")),
        organization_name: read_text(args.get("organization"), MAX_NAME_LENGTH),
        severity: parsed_severity,
        status,
        subject: read_text(args.get("subject"), MAX_SUBJECT_LENGTH),
        summary: read_text(args.get("summary"), MAX_SUMMARY_LENGTH),
        platform: read_text(args.get("platform"), MAX_WORD_LENGTH),
        indicator_counts: read_run_indicator_counts(args.get("indicator-counts")),
        comment: read_text(args.get("comment"), MAX_COMMENT_LENGTH),
    };

    let received_at = read_iso_date(args.get("received-at"))
        .unwrap_or_else(|| now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    Ok(ParsedRunEvent {
        event,
        trigger_event,
        severity: parsed_severity.unwrap_or(HUNTRESS_SEVERITY_WHEN_UNKNOWN),
        received_at,
    })
}

fn build_huntress_trigger_values(parsed: &ParsedRunEvent) -> Map<String, Value> {
    let event = &parsed.event;
    let mut map = Map::new();
    map.insert("event".to_string(), Value::from(parsed.trigger_event));
    map.insert(
        "report-id".to_string(),
        Value::from(event.report_id.as_str()),
    );
    map.insert("severity".to_string(), Value::from(parsed.severity));
    map.insert(
        "status".to_string(),
        Value::from(event.status.as_deref().unwrap_or("")),
    );
    map.insert(
        "subject".to_string(),
        Value::from(event.subject.as_deref().unwrap_or("")),
    );
    map.insert(
        "summary".to_string(),
        Value::from(event.summary.as_deref().unwrap_or("")),
    );
    map.insert(
        "organization".to_string(),
        Value::from(event.organization_name.as_deref().unwrap_or("")),
    );
    map.insert(
        "organization-id".to_string(),
        Value::from(event.organization_id.as_deref().unwrap_or("")),
    );
    map.insert(
        "affected".to_string(),
        Value::from(get_affected_name(event).unwrap_or_default()),
    );
    map.insert(
        "platform".to_string(),
        Value::from(get_platform_title(event.platform.as_deref()).unwrap_or_default()),
    );
    map.insert(
        "indicators".to_string(),
        Value::from(get_indicators_text(&event.indicator_counts)),
    );
    map.insert(
        "comment".to_string(),
        Value::from(event.comment.as_deref().unwrap_or("")),
    );
    map.insert(
        "report-url".to_string(),
        Value::from(get_report_portal_url(event).unwrap_or_default()),
    );
    map.insert(
        "incident-title".to_string(),
        Value::from(get_incident_title(event)),
    );
    map.insert(
        "incident-description".to_string(),
        Value::from(get_incident_description(event, parsed.severity)),
    );
    map.insert(
        "note".to_string(),
        Value::from(get_event_note(event, parsed.trigger_event)),
    );
    map.insert("incident-severity-id".to_string(), Value::from(""));
    map.insert("organization-label-id".to_string(), Value::from(""));
    map.insert(
        "received-at".to_string(),
        Value::from(parsed.received_at.as_str()),
    );
    map
}

async fn resolve_incident_severity_id(
    store: &dyn crate::components::BaseModelStore,
    project_id: &str,
    severity: &str,
    settings: &Map<String, Value>,
    logs: &mut StepLog,
) -> String {
    let severities = match store.list_project_incident_severities(project_id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%project_id, %err, "Huntress trigger: failed to read project incident severities");
            logs.push(
                "Could not read this project's incident severities, so Incident Severity ID is empty."
                    .to_string(),
            );
            return String::new();
        }
    };

    if severities.is_empty() {
        logs.push(
            "This project has no incident severities, so Incident Severity ID is empty. Add one under Incidents > Settings > States & Severities > Incident Severity."
                .to_string(),
        );
        return String::new();
    }

    let setting_key = match severity {
        "critical" => "critical-incident-severity",
        "low" => "low-incident-severity",
        _ => "high-incident-severity",
    };
    let picked = settings
        .get(setting_key)
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("");
    if !picked.is_empty() {
        if let Some(found) = severities.iter().find(|s| s.id == picked) {
            return found.id.clone();
        }
        logs.push(
            "The incident severity picked for this report's severity is gone, so the project's severities decide it in rank order."
                .to_string(),
        );
    }

    let live: Vec<_> = severities.iter().filter(|s| !s.is_archived).collect();
    if live.is_empty() {
        return String::new();
    }
    let rank = match severity {
        "critical" => 0,
        "low" => 2,
        _ => 1,
    };
    live[rank.min(live.len() - 1)].id.clone()
}

async fn resolve_organization_label_id(
    store: &dyn crate::components::BaseModelStore,
    project_id: &str,
    label_name: &str,
    logs: &mut StepLog,
) -> String {
    match store
        .find_or_create_project_label(project_id, label_name)
        .await
    {
        Ok(Some(id)) => id,
        Ok(None) => {
            logs.push(format!(
                "Could not find or make the label {label_name}, so Organization Label ID is empty."
            ));
            String::new()
        }
        Err(err) => {
            tracing::error!(%project_id, %label_name, %err, "Huntress trigger: failed to find or create organization label");
            logs.push(format!(
                "Could not find or make the label {label_name}, so Organization Label ID is empty."
            ));
            String::new()
        }
    }
}

fn get_organization_label_name(event: &IncidentReport) -> String {
    let raw = event
        .organization_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(HUNTRESS_LABEL_WHEN_NO_ORGANIZATION);
    utf16_prefix(raw, HUNTRESS_MAX_LABEL_NAME_LENGTH).to_string()
}

fn severity_title(severity: &str) -> &'static str {
    match severity {
        "critical" => "Critical",
        "low" => "Low",
        _ => "High",
    }
}

fn get_platform_title(platform: Option<&str>) -> Option<String> {
    let platform = platform.filter(|s| !s.is_empty())?;
    let titled = match platform.to_lowercase().as_str() {
        "windows" => "Windows",
        "darwin" => "macOS",
        "linux" => "Linux",
        "microsoft_365" => "Microsoft 365",
        "google" => "Google Workspace",
        "email_security" => "Email security",
        "other" => "Other",
        _ => return Some(platform.to_string()),
    };
    Some(titled.to_string())
}

fn get_indicator_title(kind: &str) -> String {
    match kind {
        "footholds" => return "Footholds".to_string(),
        "monitored_files" => return "Monitored files".to_string(),
        "ransomware_canaries" => return "Ransomware canaries".to_string(),
        "antivirus_detections" => return "Antivirus detections".to_string(),
        "process_detections" => return "Process detections".to_string(),
        "managed_identity" => return "Managed identity".to_string(),
        "mde_detections" => return "Microsoft Defender detections".to_string(),
        "siem_detections" => return "SIEM detections".to_string(),
        "favicon_detections" => return "Favicon detections".to_string(),
        "behavioral_detections" => return "Behavioral detections".to_string(),
        "email_security_detections" => return "Email security detections".to_string(),
        "app_control" => return "App control".to_string(),
        "ai_misuse" => return "AI misuse".to_string(),
        _ => {}
    }
    let words = kind.replace('_', " ");
    let trimmed = js_trim(&words);
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => kind.to_string(),
    }
}

fn get_indicators_text(indicator_counts: &[(String, i64)]) -> String {
    indicator_counts
        .iter()
        .map(|(kind, count)| format!("{} ({count})", get_indicator_title(kind)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn get_report_portal_url(event: &IncidentReport) -> Option<String> {
    let org_id = event.organization_id.as_deref().filter(|s| !s.is_empty())?;
    Some(format!(
        "{HUNTRESS_PORTAL_ORIGIN}/org/{org_id}/incident_reports/{}",
        event.report_id
    ))
}

fn find_ascii_case_insensitive(haystack: &str, needle_ascii: &str) -> Option<usize> {
    let needle = needle_ascii.as_bytes();
    if needle.is_empty() {
        return Some(0);
    }
    // Pure-ASCII bytes never appear inside multi-byte UTF-8 sequences, so any matching byte
    // index is guaranteed to lie on valid UTF-8 character boundaries in `haystack`.
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// Strips a trailing ` (<org_name>)` suffix from `rest` case-insensitively while mapping back to
/// exact UTF-8 byte offsets in `rest`, even when `char::to_lowercase` expands one character into
/// multiple Unicode scalar values (for example `İ` U+0130 -> `i` + U+0307).
fn strip_org_suffix_case_insensitive<'a>(rest: &'a str, org_name: &str) -> Option<&'a str> {
    let suffix_lower = format!(" ({})", org_name.to_lowercase());
    let mut rest_lower = String::with_capacity(rest.len());
    let mut orig_byte_for_lower_byte: Vec<(usize, usize)> = Vec::with_capacity(rest.len());
    for (orig_byte, ch) in rest.char_indices() {
        let lower_start = rest_lower.len();
        for lower_ch in ch.to_lowercase() {
            rest_lower.push(lower_ch);
        }
        orig_byte_for_lower_byte.push((lower_start, orig_byte));
    }
    let prefix_lower_len = rest_lower.len().checked_sub(suffix_lower.len())?;
    if !rest_lower.ends_with(&suffix_lower) {
        return None;
    }
    if prefix_lower_len == rest_lower.len() {
        return Some(rest);
    }
    let idx = orig_byte_for_lower_byte
        .binary_search_by_key(&prefix_lower_len, |(lower_start, _)| *lower_start)
        .ok()?;
    let end_byte = orig_byte_for_lower_byte.get(idx)?.1;
    rest.get(..end_byte)
}

fn get_affected_name(event: &IncidentReport) -> Option<String> {
    let subject = event.subject.as_deref().filter(|s| !s.is_empty())?;
    let marker_at = find_ascii_case_insensitive(subject, SUBJECT_HOST_MARKER)?;
    let after_marker = subject.get(marker_at + SUBJECT_HOST_MARKER.len()..)?;
    let mut rest = js_trim(after_marker);

    let stripped =
        if let Some(org_name) = event.organization_name.as_deref().filter(|s| !s.is_empty()) {
            strip_org_suffix_case_insensitive(rest, org_name).map(js_trim)
        } else {
            None
        };

    if let Some(s) = stripped {
        rest = s;
    } else if let Some(bracket_at) = rest.find(" (").filter(|&at| at > 0) {
        rest = js_trim(&rest[..bracket_at]);
    }

    if rest.is_empty() || rest.starts_with('(') {
        return None;
    }

    Some(utf16_prefix(rest, MAX_AFFECTED_NAME_LENGTH).to_string())
}

fn get_affected_label(platform: Option<&str>) -> &'static str {
    match platform.unwrap_or("").to_lowercase().as_str() {
        "microsoft_365" | "google" => "Identity",
        "windows" | "darwin" | "linux" => "Host",
        _ => "Affected",
    }
}

fn get_subject_without_severity(subject: Option<&str>) -> String {
    let text = js_trim(subject.unwrap_or(""));
    for sev in SEVERITIES {
        let prefix = format!("{sev} -");
        let Some(head) = text.get(..prefix.len()) else {
            continue;
        };
        if head.eq_ignore_ascii_case(&prefix) {
            let after = &text[prefix.len()..];
            if after.is_empty() || after.starts_with(' ') {
                return js_trim(after).to_string();
            }
        }
    }
    text.to_string()
}

fn get_incident_title(event: &IncidentReport) -> String {
    let subject = get_subject_without_severity(event.subject.as_deref());
    if !subject.is_empty() {
        return placed_in_title("Huntress: ", &subject, "");
    }
    if let Some(org_name) = event.organization_name.as_deref().filter(|s| !s.is_empty()) {
        return placed_in_title(
            &format!("Huntress incident report {} (", event.report_id),
            org_name,
            ")",
        );
    }
    format!("Huntress incident report {}", event.report_id)
}

fn placed_in_title(before: &str, name: &str, after: &str) -> String {
    let room = HUNTRESS_MAX_INCIDENT_TITLE_LENGTH
        .saturating_sub(utf16_len(before))
        .saturating_sub(utf16_len(after));
    let placed = reported_value(name);
    if utf16_len(&placed) <= room {
        return format!("{before}{placed}{after}");
    }

    let chars: Vec<char> = name.chars().collect();
    let mut fitting = reported_value("\u{2026}");
    let mut low: usize = 0;
    let mut high: usize = chars.len().saturating_sub(1);
    while low <= high {
        let kept = (low + high) / 2;
        let prefix: String = chars[..kept].iter().collect();
        let trimmed = prefix.trim_end_matches(is_js_whitespace);
        let candidate = reported_value(&format!("{trimmed}\u{2026}"));
        if utf16_len(&candidate) <= room {
            fitting = candidate;
            low = kept + 1;
        } else if kept == 0 {
            break;
        } else {
            high = kept - 1;
        }
    }
    format!("{before}{fitting}{after}")
}

fn get_incident_description(event: &IncidentReport, severity: &str) -> String {
    let mut facts: Vec<String> = Vec::new();
    facts.push(format!(
        "**Severity in Huntress:** {}",
        severity_title(severity)
    ));

    if let Some(org) = event.organization_name.as_deref().filter(|s| !s.is_empty()) {
        facts.push(format!("**Organization:** {}", reported_value(org)));
    }

    let affected_name = get_affected_name(event);
    let platform_title = get_platform_title(event.platform.as_deref());
    let affected_label = get_affected_label(event.platform.as_deref());

    match (affected_name, platform_title) {
        (Some(affected), Some(platform)) => facts.push(format!(
            "**{affected_label}:** {} ({})",
            reported_value(&affected),
            reported_value(&platform)
        )),
        (Some(affected), None) => facts.push(format!(
            "**{affected_label}:** {}",
            reported_value(&affected)
        )),
        (None, Some(platform)) => {
            facts.push(format!("**Platform:** {}", reported_value(&platform)))
        }
        (None, None) => {}
    }

    let indicators = get_indicators_text(&event.indicator_counts);
    if !indicators.is_empty() {
        facts.push(format!("**Indicators:** {indicators}"));
    }

    if let Some(portal_url) = get_report_portal_url(event) {
        facts.push(format!(
            "**Huntress report:** [{}]({portal_url})",
            event.report_id
        ));
    } else {
        facts.push(format!("**Huntress report:** {}", event.report_id));
    }

    let bullets = facts
        .into_iter()
        .map(|fact| format!("- {fact}"))
        .collect::<Vec<_>>()
        .join("\n");

    if let Some(summary) = event.summary.as_deref().filter(|s| !s.is_empty()) {
        format!("{}\n\n{bullets}", reported_value(summary))
    } else {
        bullets
    }
}

fn get_event_note(event: &IncidentReport, trigger_event: &str) -> String {
    if trigger_event == "comment-added" {
        if let Some(comment) = event.comment.as_deref().filter(|s| !s.is_empty()) {
            return format!(
                "**Comment added in Huntress**\n\n{}",
                reported_value(comment)
            );
        }
    }
    if trigger_event == "closed" {
        if let Some(status) = event.status.as_deref().filter(|s| !s.is_empty()) {
            return format!(
                "Huntress closed incident report {} (status: {}).",
                event.report_id,
                reported_value(status)
            );
        }
        return format!("Huntress closed incident report {}.", event.report_id);
    }
    String::new()
}

/// Ports Node's `FeedMarkdown.reportedValue` (`UntrustedMarkdown.ts::neutralizeUntrustedValue`):
/// neutralizes chat mentions, Markdown image/link openers, fenced mermaid directives, raw HTML /
/// Slack links (`<` not followed by whitespace or word joiner), and trailing `]`.
fn reported_value(value: &str) -> String {
    let chat_safe = neutralize_chat_control_sequences(value);
    let mut out = String::with_capacity(chat_safe.len());
    let mut chars = chat_safe.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        match ch {
            '!' if chars.peek() == Some(&'[') => out.push_str(WORD_JOINER_STR),
            ']' if matches!(chars.peek(), Some('(' | '[' | ':') | None) => {
                out.push_str(WORD_JOINER_STR);
            }
            '<' if !matches!(chars.peek(), Some(&c) if c.is_whitespace() || c == '\u{2060}') => {
                out.push_str(WORD_JOINER_STR);
            }
            _ => {}
        }
    }
    neutralize_mermaid_fence_lines(&out)
}

/// Inserts a word joiner before `mermaid` in fenced code info strings, matching
/// `neutralizeUntrustedPlainText`'s `findDiagramInfoStrings` pass.
fn neutralize_mermaid_fence_lines(text: &str) -> String {
    if !text.to_ascii_lowercase().contains("mermaid") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for segment in text.split_inclusive('\n') {
        let trimmed_start = segment.trim_start_matches([' ', '\t']);
        let is_fence = trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~");
        if is_fence {
            let lower = segment.to_ascii_lowercase();
            let mut last = 0usize;
            for (idx, _) in lower.match_indices("mermaid") {
                out.push_str(&segment[last..idx]);
                out.push_str(WORD_JOINER_STR);
                last = idx;
            }
            out.push_str(&segment[last..]);
        } else {
            out.push_str(segment);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn huntress_trigger_fills_incident_fields_severity_and_organization_label() -> TestResult
    {
        let mut harness = StepHarness::new();
        // Seed severities out of order to verify order ASC sorting + archived skipping.
        harness.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-low",
            json!({ "name": "Low", "order": 3, "isArchived": false })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-archived",
            json!({ "name": "Archived Crit", "order": 0, "isArchived": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-crit",
            json!({ "name": "Critical", "order": 1, "isArchived": false })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-high",
            json!({ "name": "High", "order": 2, "isArchived": false })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );

        let args = json!({
            "event": "created",
            "report-id": "1234",
            "severity": "critical",
            "status": "sent",
            "subject": "CRITICAL - Incident on DESKTOP-01 (Acme Corp)",
            "summary": "Suspicious task found on host.",
            "organization": "Acme Corp",
            "organization-id": "42",
            "platform": "windows",
            "indicator-counts": { "footholds": 1, "process_detections": 2 },
            "received-at": "2026-10-09T03:00:00.000Z"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let outcome = run_huntress_trigger(&args, &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "out");
        let rv = &outcome.return_values;
        assert_eq!(rv["event"], "created");
        assert_eq!(rv["report-id"], "1234");
        assert_eq!(rv["severity"], "critical");
        assert_eq!(rv["affected"], "DESKTOP-01");
        assert_eq!(rv["platform"], "Windows");
        assert_eq!(rv["indicators"], "Footholds (1), Process detections (2)");
        assert_eq!(
            rv["report-url"],
            "https://huntress.io/org/42/incident_reports/1234"
        );
        assert_eq!(
            rv["incident-title"],
            "Huntress: Incident on DESKTOP-01 (Acme Corp)"
        );
        assert_eq!(
            rv["incident-description"],
            "Suspicious task found on host.\n\n- **Severity in Huntress:** Critical\n- **Organization:** Acme Corp\n- **Host:** DESKTOP-01 (Windows)\n- **Indicators:** Footholds (1), Process detections (2)\n- **Huntress report:** [1234](https://huntress.io/org/42/incident_reports/1234)"
        );
        assert_eq!(rv["note"], "");
        assert_eq!(rv["incident-severity-id"], "sev-crit");
        let org_label_id = rv["organization-label-id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(!org_label_id.is_empty());
        assert_eq!(
            harness.logs,
            vec!["Huntress incident report 1234: created."]
        );

        // Re-running with different case reuses the exact same organization label ID,
        // and explicit archived severity setting is honoured as configured.
        harness.logs = StepLog::default();
        let comment_args = json!({
            "event": "comment-added",
            "report-id": "1234",
            "severity": "critical",
            "organization": "  acme corp ",
            "comment": "Analyst isolated host <img src=x>",
            "critical-incident-severity": "sev-archived"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let comment_outcome = run_huntress_trigger(&comment_args, &mut harness.context()).await?;
        assert_eq!(
            comment_outcome.return_values["incident-severity-id"],
            "sev-archived"
        );
        assert_eq!(
            comment_outcome.return_values["organization-label-id"],
            org_label_id.as_str()
        );
        assert_eq!(
            comment_outcome.return_values["note"],
            json!(format!("**Comment added in Huntress**\n\nAnalyst isolated host <{WORD_JOINER_STR}img src=x>"))
        );

        // Closed report produces closed note, missing configured severity falls back to rank order.
        harness.logs = StepLog::default();
        let closed_args = json!({
            "event": "closed",
            "report-id": "1234",
            "severity": "low",
            "status": "dismissed",
            "low-incident-severity": "sev-deleted"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let closed_outcome = run_huntress_trigger(&closed_args, &mut harness.context()).await?;
        assert_eq!(
            closed_outcome.return_values["note"],
            "Huntress closed incident report 1234 (status: dismissed)."
        );
        assert_eq!(
            closed_outcome.return_values["incident-severity-id"],
            "sev-low"
        );
        assert!(harness.logs.iter().any(|l| l.contains("is gone")));
        Ok(())
    }

    #[tokio::test]
    async fn huntress_trigger_validates_event_and_report_id_and_neutralizes_untrusted_text(
    ) -> TestResult {
        let mut harness = StepHarness::new();
        let bad_event = json!({ "event": "escalated", "report-id": "1234" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let err = run_huntress_trigger(&bad_event, &mut harness.context())
            .await
            .err()
            .map(|e| e.to_string());
        assert_eq!(err.as_deref(), Some(HUNTRESS_RUN_EVENT_PROBLEM));

        let bad_id = json!({ "event": "created", "report-id": "abc" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let err = run_huntress_trigger(&bad_id, &mut harness.context())
            .await
            .err()
            .map(|e| e.to_string());
        assert_eq!(err.as_deref(), Some(HUNTRESS_RUN_REPORT_ID_PROBLEM));

        // Untrusted Markdown image/link/HTML/chat mention in subject is neutralized in title.
        let untrusted = json!({
            "event": "created",
            "report-id": "99",
            "subject": "HIGH - ![x](https://evil) <!here> <b>hi</b> [link](https://evil)"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let outcome = run_huntress_trigger(&untrusted, &mut harness.context()).await?;
        let title = outcome.return_values["incident-title"]
            .as_str()
            .unwrap_or_default();
        assert!(title.starts_with("Huntress: "));
        assert!(title.contains(&format!("!{WORD_JOINER_STR}[")));
        assert!(title.contains(&format!("]{WORD_JOINER_STR}(")));
        assert!(title.contains(&format!("<{WORD_JOINER_STR}b>")));
        assert!(harness
            .logs
            .iter()
            .any(|l| l.contains("has no incident severities")));
        Ok(())
    }

    #[tokio::test]
    async fn huntress_covers_platforms_indicators_titles_affected_and_iso_dates() -> TestResult {
        for (raw, expected) in [
            ("windows", "Windows"),
            ("darwin", "macOS"),
            ("linux", "Linux"),
            ("microsoft_365", "Microsoft 365"),
            ("google", "Google Workspace"),
            ("email_security", "Email security"),
            ("other", "Other"),
            ("custom_os", "custom_os"),
        ] {
            assert_eq!(get_platform_title(Some(raw)).as_deref(), Some(expected));
        }
        assert_eq!(get_platform_title(None), None);

        assert_eq!(get_affected_label(Some("microsoft_365")), "Identity");
        assert_eq!(get_affected_label(Some("linux")), "Host");
        assert_eq!(get_affected_label(Some("other")), "Affected");

        for kind in [
            "footholds",
            "monitored_files",
            "ransomware_canaries",
            "antivirus_detections",
            "process_detections",
            "managed_identity",
            "mde_detections",
            "siem_detections",
            "favicon_detections",
            "behavioral_detections",
            "email_security_detections",
            "app_control",
            "ai_misuse",
            "custom_signal_type",
            "   ",
        ] {
            assert!(!get_indicator_title(kind).is_empty() || kind.trim().is_empty());
        }

        // read_text truncation + read_iso_date valid/invalid + read_trigger_event null/empty
        assert!(
            read_text(Some(&json!("a".repeat(20))), 10).is_some_and(|s| s.ends_with('\u{2026}'))
        );
        assert!(read_iso_date(Some(&json!("2026-10-13T10:11:09Z"))).is_some());
        assert!(read_iso_date(Some(&json!("   "))).is_none());
        assert!(read_iso_date(Some(&json!("not-a-date"))).is_none());
        assert_eq!(read_trigger_event(None), Some("created"));
        assert_eq!(read_trigger_event(Some(&json!("  "))), Some("created"));
        assert_eq!(read_trigger_event(Some(&json!(42))), None);

        // Incident titles without subject (with org, without org, and very long subject truncation)
        let mut harness = StepHarness::new();
        let org_only = json!({
            "report-id": 500,
            "organization": "Acme Corp",
            "organization-id": 77,
            "platform": "google",
            "indicator-counts": { "footholds": 2, "custom_sig": 1 },
            "received-at": "2026-10-13T10:11:09Z"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let o1 = run_huntress_trigger(&org_only, &mut harness.context()).await?;
        assert_eq!(
            o1.return_values["incident-title"],
            "Huntress incident report 500 (Acme Corp)"
        );
        assert_eq!(
            o1.return_values["report-url"],
            "https://huntress.io/org/77/incident_reports/500"
        );

        let no_org = json!({ "report-id": "501" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let o2 = run_huntress_trigger(&no_org, &mut harness.context()).await?;
        assert_eq!(
            o2.return_values["incident-title"],
            "Huntress incident report 501"
        );

        let long_subj = json!({
            "report-id": "502",
            "subject": format!("CRITICAL - Incident on SRV-01 (OtherOrg) {}", "z".repeat(600))
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let o3 = run_huntress_trigger(&long_subj, &mut harness.context()).await?;
        assert_eq!(o3.return_values["affected"], "SRV-01");
        assert!(o3.return_values["incident-title"]
            .as_str()
            .is_some_and(|t| t.len() <= HUNTRESS_MAX_INCIDENT_TITLE_LENGTH + 4));

        // Explicit severity match + archived-only severities edge case
        let mut h2 = StepHarness::new();
        h2.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-arch",
            json!({ "name": "Old", "order": 1, "isArchived": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        let o_arch = run_huntress_trigger(&no_org, &mut h2.context()).await?;
        assert_eq!(o_arch.return_values["incident-severity-id"], "");

        h2.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-exact",
            json!({ "name": "Crit", "order": 1, "isArchived": false })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        let picked_args = json!({
            "report-id": "503",
            "severity": "critical",
            "critical-incident-severity": "sev-exact"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let o_pick = run_huntress_trigger(&picked_args, &mut h2.context()).await?;
        assert_eq!(o_pick.return_values["incident-severity-id"], "sev-exact");

        // Mermaid fence neutralization protects fenced diagram headers while leaving prose intact.
        let fenced =
            "Summary:\n```mermaid\ngraph TD\n```\n  ~~~MERMAID\nseq\n~~~\nplain mermaid word";
        let safe = neutralize_mermaid_fence_lines(fenced);
        assert!(
            safe.contains(&format!("```{WORD_JOINER_STR}mermaid")),
            "{safe}"
        );
        assert!(
            safe.contains(&format!("~~~{WORD_JOINER_STR}MERMAID")),
            "{safe}"
        );
        assert!(safe.ends_with("plain mermaid word"), "{safe}");

        // placed_in_title binary-search truncation respects UTF-16 length even with surrogate pairs.
        let wide = format!("🔥 {}", "🚨".repeat(400));
        let titled = placed_in_title("Huntress: ", &wide, ")");
        assert!(
            utf16_len(&titled) <= HUNTRESS_MAX_INCIDENT_TITLE_LENGTH,
            "{titled}"
        );
        assert!(titled.ends_with("…)"), "{titled}");

        Ok(())
    }

    /// Regression test for `#21372`: characters whose `.to_lowercase()` expands into multiple
    /// Unicode scalar values (such as `İ` U+0130 -> `i` + U+0307) must not drift byte offsets
    /// when extracting the affected host/identity name or stripping the organization suffix.
    #[test]
    fn huntress_affected_name_handles_multi_char_lowercase_unicode() {
        let report = |subject: &str, org: Option<&str>| IncidentReport {
            event_type: "created",
            report_id: "700".to_string(),
            organization_id: None,
            organization_name: org.map(str::to_string),
            severity: Some("high"),
            status: None,
            subject: Some(subject.to_string()),
            summary: None,
            platform: Some("windows".to_string()),
            indicator_counts: Vec::new(),
            comment: None,
        };

        // Expanding char before "Incident on " must not truncate leading host characters.
        assert_eq!(
            get_affected_name(&report(
                "HIGH - İSTANBUL Incident on HOST-01 (Acme)",
                Some("Acme")
            )),
            Some("HOST-01".to_string())
        );
        // Expanding char before a multi-byte UTF-8 host must not land mid-character and return None.
        assert_eq!(
            get_affected_name(&report("İ Incident on öhost (Acme)", Some("Acme"))),
            Some("öhost".to_string())
        );
        // Expanding char inside the host/identity name and org name must strip the org suffix accurately.
        assert_eq!(
            get_affected_name(&report(
                "High - Incident on İSTANBUL-WEB-01 (İZMİR CORP)",
                Some("İzmir Corp")
            )),
            Some("İSTANBUL-WEB-01".to_string())
        );
        // Host name containing its own parenthetical alongside expanding chars + matching org suffix.
        assert_eq!(
            get_affected_name(&report(
                "High - Incident on İ-srv (prod) (Acme)",
                Some("acme")
            )),
            Some("İ-srv (prod)".to_string())
        );
        // Severity stripping handles ASCII case and multi-byte leading characters cleanly.
        assert_eq!(
            get_subject_without_severity(Some("HIGH - Incident on HOST-01")),
            "Incident on HOST-01"
        );
        assert_eq!(get_subject_without_severity(Some("Critical -")), "");
        assert_eq!(
            get_subject_without_severity(Some("İSTANBUL - Alert")),
            "İSTANBUL - Alert"
        );
    }
}
