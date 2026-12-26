//! Incident and Alert AI Activity readers (`#14083`):
//! - `IncidentAlertAiLogsReader` (`POST /ai-activity/{incident,alert}/logs`)
//! - `IncidentAlertAiInsightsReader` (`POST /ai-activity/{incident,alert}/insights`)
//! - `AiOutcomesReader` (`POST /ai-activity/outcomes` and `POST /ai-activity/outcomes/records`)
//!
//! Shapes match `packages/Common/Types/AI/{IncidentAlertAiLogs,IncidentAlertAiInsights,AiActivityInsights,AiOutcomes}.ts`.

#[cfg(test)]
mod comprehensive_tests;
mod insights;
mod outcomes;

pub use insights::build_insights_response;
pub use outcomes::{
    build_outcomes_records_response, build_outcomes_response, held_page_counts_as_avoided,
    is_in_outcomes_window, outcomes_clip_text, outcomes_week_index, outcomes_window_start,
};

use crate::state::{AiActivityLogEntry, AlertRecord, IncidentRecord};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Page size for `POST /ai-activity/{incident,alert}/logs`.
pub const AI_LOGS_PAGE_SIZE: usize = 50;
/// Maximum character length for fix rationales and command error messages.
pub const AI_LOGS_TEXT_MAX_LENGTH: usize = 300;
/// Maximum character length for displayed command text.
pub const AI_LOGS_COMMAND_MAX_LENGTH: usize = 500;
/// Window in days for `IncidentAlertAiInsights`.
pub const AI_INSIGHTS_WINDOW_DAYS: i64 = 30;
/// Recent comparison window in days for recurring problems.
pub const AI_INSIGHTS_RECENT_DAYS: i64 = 7;
/// Maximum number of recurring problems returned.
pub const AI_INSIGHTS_MAX_PROBLEMS: usize = 10;
/// Maximum number of monitor/service hotspots returned.
pub const AI_INSIGHTS_MAX_HOTSPOTS: usize = 8;
/// Maximum number of prioritized insights returned.
pub const AI_INSIGHTS_MAX_INSIGHTS: usize = 8;
/// Maximum number of preventive `AIInsight` rows returned.
pub const AI_INSIGHTS_MAX_PREVENTIVE: usize = 5;
/// Maximum number of failed commands returned.
pub const AI_INSIGHTS_MAX_FAILED_COMMANDS: usize = 50;
/// Minimum occurrences for a monitor/service hotspot.
pub const AI_INSIGHTS_HOTSPOT_MIN: usize = 2;
/// Minimum occurrences for a recurring problem.
pub const AI_INSIGHTS_RECURRING_MIN: usize = 2;
/// Minimum occurrences for a recurring problem insight.
pub const AI_INSIGHTS_RECURRING_ATTENTION_MIN: usize = 3;
/// Number of weekly buckets returned by `POST /ai-activity/outcomes`.
pub const AI_OUTCOMES_WEEK_COUNT: usize = 12;
/// Page size for `POST /ai-activity/outcomes/records`.
pub const AI_OUTCOMES_RECORDS_PAGE_SIZE: usize = 50;
/// Scan cap for outcomes counts.
pub const AI_OUTCOMES_SCAN_LIMIT: usize = 5000;

/// Canonical kind order for tie-breaking entries in the same millisecond.
const LOG_KIND_ORDER: [&str; 4] = ["Investigation", "Fix", "FixTask", "Command"];

/// Metadata for an incident or alert subject readable by the caller.
#[derive(Debug, Clone)]
pub struct ReadableSubject {
    /// `"incident"` or `"alert"`.
    pub kind: String,
    /// Lowercased UUID.
    pub id: String,
    /// Subject title.
    pub title: String,
    /// Numeric counter (`incidentNumber` / `alertNumber`).
    pub number: Option<i64>,
    /// Prefixed number (`INC-42` / `ALT-7`).
    pub number_with_prefix: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Linked monitor UUIDs (lowercased).
    pub monitor_ids: Vec<String>,
    /// Linked service UUIDs (lowercased).
    pub service_ids: Vec<String>,
}

impl ReadableSubject {
    /// Builds a subject summary from an `IncidentRecord`.
    pub fn from_incident(inc: &IncidentRecord) -> Self {
        Self {
            kind: "incident".to_string(),
            id: inc.id.to_lowercase(),
            title: inc.title.clone(),
            number: (inc.incident_number > 0).then_some(inc.incident_number),
            number_with_prefix: (!inc.incident_number_with_prefix.trim().is_empty())
                .then(|| inc.incident_number_with_prefix.clone()),
            created_at: inc.created_at,
            monitor_ids: inc.monitor_ids.iter().map(|m| m.to_lowercase()).collect(),
            service_ids: inc.service_ids.iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    /// Builds a subject summary from an `AlertRecord`.
    pub fn from_alert(alert: &AlertRecord) -> Self {
        Self {
            kind: "alert".to_string(),
            id: alert.id.to_lowercase(),
            title: alert.title.clone(),
            number: (alert.alert_number > 0).then_some(alert.alert_number),
            number_with_prefix: (!alert.alert_number_with_prefix.trim().is_empty())
                .then(|| alert.alert_number_with_prefix.clone()),
            created_at: alert.created_at,
            monitor_ids: alert.monitor_id.iter().map(|m| m.to_lowercase()).collect(),
            service_ids: alert.service_ids.iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    /// Serializes to `IncidentAlertAiLogSubject` / `AiActivitySubject` / `AiOutcomesRecordSubject`.
    pub fn to_wire(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("kind".to_string(), json!(self.kind));
        obj.insert("id".to_string(), json!(self.id));
        if !self.title.trim().is_empty() {
            obj.insert("title".to_string(), json!(self.title));
        }
        if let Some(n) = self.number {
            obj.insert("number".to_string(), json!(n));
        }
        if let Some(ref np) = self.number_with_prefix {
            obj.insert("numberWithPrefix".to_string(), json!(np));
        }
        Value::Object(obj)
    }
}

/// Permissions snapshot computed by the HTTP handler for AI activity endpoints.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiActivityAccess {
    /// Caller may read incidents.
    pub can_read_incidents: bool,
    /// Caller may read alerts.
    pub can_read_alerts: bool,
    /// Caller may read `AutoRemediationSuggestion` (Fixes).
    pub can_read_fixes: bool,
    /// Caller may read `RunnerJob` (Commands): that one ran, how it ended and its error.
    pub can_read_commands: bool,
    /// Caller may read what a `RunnerJob` ran (`payload` and `script`), which fewer people read
    /// than the job.
    pub can_read_command_text: bool,
    /// Caller may read `OnCallDutyPolicyExecutionLog` (Held Pages).
    pub can_read_pages: bool,
    /// Caller may read `AIAgentTaskPullRequest` (Pull Request Fixes).
    pub can_read_pull_requests: bool,
    /// Caller may read `LlmLog` (Models breakdown).
    pub can_read_models: bool,
    /// Caller may read `AIInsight` (Preventive Insights).
    pub can_read_preventive_insights: bool,
    /// Caller may read `Monitor` names.
    pub can_read_monitors: bool,
    /// Caller may read `Service` names.
    pub can_read_services: bool,
    /// Caller may read `DataSecurityAiProposal`.
    pub can_read_data_security_proposals: bool,
    /// Caller may read `DataSecurityAiDecision`.
    pub can_read_data_security_decisions: bool,
    /// Caller may read `DataSecurityIssue`.
    pub can_read_data_security_issues: bool,
    /// Caller may read `CodeRepository`.
    pub can_read_code_repositories: bool,
}

pub(super) fn clip_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        Some(trimmed.to_string())
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
}

pub(super) fn canonical_log_kind(kind: &str) -> &'static str {
    match kind.trim().to_ascii_lowercase().as_str() {
        "investigation" => "Investigation",
        "fix" => "Fix",
        "fixtask" | "codefix" | "pullrequest" => "FixTask",
        "command" => "Command",
        _ => "Investigation",
    }
}

fn log_kind_rank(kind: &str) -> usize {
    LOG_KIND_ORDER
        .iter()
        .position(|k| *k == kind)
        .unwrap_or(LOG_KIND_ORDER.len())
}

/// Builds the `IncidentAlertAiLogs` JSON response for `POST /ai-activity/{incident,alert}/logs`.
pub fn build_logs_response(
    subject_kind: &str,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    access: AiActivityAccess,
    before: Option<DateTime<Utc>>,
    requested_kinds: Option<&[String]>,
) -> Value {
    let mut hidden_kinds: Vec<&'static str> = Vec::new();
    let wants = |k: &str| requested_kinds.is_none_or(|ks| ks.iter().any(|r| r == k));
    // The page tells of a command by what it ran, so whoever may not read that reads none.
    let reads_commands = access.can_read_commands && access.can_read_command_text;
    if wants("Fix") && !access.can_read_fixes {
        hidden_kinds.push("Fix");
    }
    if wants("Command") && !reads_commands {
        hidden_kinds.push("Command");
    }

    let mut filtered: Vec<(&AiActivityLogEntry, &'static str, &ReadableSubject)> = Vec::new();
    for entry in logs {
        if !entry.subject_kind.eq_ignore_ascii_case(subject_kind) {
            continue;
        }
        let kind = canonical_log_kind(&entry.kind);
        if !wants(kind) {
            continue;
        }
        if (kind == "Fix" && !access.can_read_fixes) || (kind == "Command" && !reads_commands) {
            continue;
        }
        if let Some(b) = before {
            if entry.created_at >= b {
                continue;
            }
        }
        let key = (subject_kind.to_string(), entry.subject_id.to_lowercase());
        let Some(subject) = subjects.get(&key) else {
            continue;
        };
        filtered.push((entry, kind, subject));
    }

    // Newest first, breaking millisecond ties by kind order then id ascending.
    filtered.sort_by(|(a, ak, _), (b, bk, _)| {
        b.created_at
            .timestamp_millis()
            .cmp(&a.created_at.timestamp_millis())
            .then_with(|| log_kind_rank(ak).cmp(&log_kind_rank(bk)))
            .then_with(|| a.id.cmp(&b.id))
    });

    let (page_slice, next_before): (&[_], Option<String>) = if filtered.len() > AI_LOGS_PAGE_SIZE {
        let last_ms = filtered[AI_LOGS_PAGE_SIZE - 1]
            .0
            .created_at
            .timestamp_millis();
        let mut cut = AI_LOGS_PAGE_SIZE;
        while cut < filtered.len() && filtered[cut].0.created_at.timestamp_millis() == last_ms {
            cut += 1;
        }
        let next = if cut < filtered.len() {
            DateTime::from_timestamp_millis(last_ms).map(|dt| dt.to_rfc3339())
        } else {
            None
        };
        (&filtered[..cut], next)
    } else {
        (&filtered[..], None)
    };

    let entries: Vec<Value> = page_slice
        .iter()
        .map(|(entry, kind, subject)| build_log_entry_wire(entry, kind, subject))
        .collect();

    json!({
        "subjectKind": subject_kind,
        "entries": entries,
        "nextBefore": next_before,
        "hiddenKinds": hidden_kinds,
    })
}

fn build_log_entry_wire(
    entry: &AiActivityLogEntry,
    kind: &str,
    subject: &ReadableSubject,
) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(kind));
    obj.insert("id".to_string(), json!(entry.id));
    obj.insert("at".to_string(), json!(entry.created_at.to_rfc3339()));
    obj.insert("subject".to_string(), subject.to_wire());

    let status = entry
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if kind == "Investigation" || kind == "FixTask" {
                Some("Completed")
            } else {
                (!entry.outcome.trim().is_empty()).then_some(entry.outcome.trim())
            }
        });
    if let Some(st) = status {
        obj.insert("status".to_string(), json!(st));
    }

    match kind {
        "Investigation" => {
            if let Some(done) = entry.completed_at {
                obj.insert("completedAt".to_string(), json!(done.to_rfc3339()));
            }
            if let Some(summary) = clip_text(&entry.summary, AI_LOGS_TEXT_MAX_LENGTH) {
                obj.insert("summary".to_string(), json!(summary));
            } else if let Some(ref rs) = entry.report_summary {
                if let Some(clipped) = clip_text(rs, AI_LOGS_TEXT_MAX_LENGTH) {
                    obj.insert("reportSummary".to_string(), json!(clipped));
                }
            }
            if let Some(v) = entry
                .human_verdict
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("humanVerdict".to_string(), json!(v));
            }
            if let Some(g) = entry
                .auto_grade
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("autoGrade".to_string(), json!(g));
            }
        }
        "Fix" => {
            if let Some(st) = entry
                .suggestion_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("suggestionType".to_string(), json!(st));
            }
            if let Some(em) = entry
                .execution_mode
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("executionMode".to_string(), json!(em));
            }
            if let Some(rationale) = clip_text(&entry.summary, AI_LOGS_TEXT_MAX_LENGTH) {
                obj.insert("rationale".to_string(), json!(rationale));
            }
            if let Some(vs) = entry
                .verification_status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("verificationStatus".to_string(), json!(vs));
            }
            if let Some(rn) = entry
                .runbook_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("runbookName".to_string(), json!(rn));
            }
            if let Some(rule) = entry
                .rule_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("ruleName".to_string(), json!(rule));
            }
        }
        "FixTask" => {
            if let Some(done) = entry.completed_at {
                obj.insert("completedAt".to_string(), json!(done.to_rfc3339()));
            }
            if let Some(tn) = entry.task_number {
                obj.insert("taskNumber".to_string(), json!(tn));
            }
            if let Some(ct) = entry
                .code_fix_task_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("codeFixTaskType".to_string(), json!(ct));
            }
            if let Some(ps) = entry
                .production_status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let mut prod = Map::new();
                prod.insert("status".to_string(), json!(ps));
                if let Some(pc) = entry
                    .production_check
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    prod.insert("check".to_string(), json!(pc));
                }
                if let Some(psum) = entry
                    .production_summary
                    .as_deref()
                    .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    prod.insert("summary".to_string(), json!(psum));
                }
                if let Some(pat) = entry.production_status_at {
                    prod.insert("statusAt".to_string(), json!(pat.to_rfc3339()));
                }
                obj.insert("production".to_string(), Value::Object(prod));
            }
        }
        "Command" => {
            if let Some(cmd) = clip_text(&entry.summary, AI_LOGS_COMMAND_MAX_LENGTH) {
                obj.insert("command".to_string(), json!(cmd));
            }
            if let Some(orig) = entry
                .command_origin
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("commandOrigin".to_string(), json!(orig));
            }
            if let Some(code) = entry.exit_code {
                obj.insert("exitCode".to_string(), json!(code));
            }
            if let Some(err) = entry
                .error_message
                .as_deref()
                .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
            {
                obj.insert("errorMessage".to_string(), json!(err));
            }
        }
        _ => {}
    }

    Value::Object(obj)
}

/// Classifies an investigation into a root-cause outcome (`"confirmed"`, `"partial"`, `"wrong"`).
pub fn classify_root_cause_outcome(entry: &AiActivityLogEntry) -> Option<&'static str> {
    // Human verdict wins over auto grade, matching `AiOutcomesBuilder.getRootCauseOutcome`.
    if let Some(v) = entry
        .human_verdict
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match v.to_ascii_lowercase().as_str() {
            "confirmed" => Some("confirmed"),
            "rejected" | "wrong" => Some("wrong"),
            _ => None,
        };
    }
    if let Some(g) = entry
        .auto_grade
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match g.to_ascii_lowercase().as_str() {
            "match" | "confirmed" => Some("confirmed"),
            "partial" => Some("partial"),
            "mismatch" | "wrong" | "rejected" => Some("wrong"),
            _ => None,
        };
    }
    match entry.outcome.trim().to_ascii_lowercase().as_str() {
        "confirmed" | "match" | "confirmedrootcause" => Some("confirmed"),
        "partial" => Some("partial"),
        "wrong" | "rejected" | "mismatch" => Some("wrong"),
        _ => None,
    }
}

pub(super) fn classify_remediation_outcome(entry: &AiActivityLogEntry) -> Option<&'static str> {
    let raw = entry
        .verification_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(entry.outcome.trim());
    match raw.to_ascii_lowercase().as_str() {
        "verified" | "verifiedfix" => Some("verified"),
        "failed" => Some("failed"),
        "pending" => Some("pending"),
        "skipped" => Some("skipped"),
        _ => None,
    }
}

pub(super) fn classify_pull_request_outcome(status: &str) -> Option<&'static str> {
    match status.trim().to_ascii_lowercase().as_str() {
        "verified" | "verifiedfix" => Some("verified"),
        "regressed" => Some("regressed"),
        "watching" => Some("watching"),
        "awaitingdeploy" | "awaiting_deploy" => Some("awaitingDeploy"),
        "unverifiable" => Some("unverifiable"),
        _ => None,
    }
}

pub(super) fn classify_page_outcome(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "resolved by ai" | "resolvedbyai" => Some("resolvedByAi"),
        "recovered on its own" | "recoveredonitsown" => Some("recoveredOnItsOwn"),
        "handled by a person" | "handledbyperson" => Some("handledByPerson"),
        "handed off" | "handedoff" => Some("handedOff"),
        "hold time ran out" | "holdtimeranout" => Some("holdTimeRanOut"),
        "page now pressed" | "pagenowpressed" => Some("pageNowPressed"),
        "holding" => Some("holding"),
        _ => None,
    }
}

pub(super) fn problem_key_for_subject(subject: &ReadableSubject) -> (String, String) {
    let title = subject.title.trim();
    let key = match subject.monitor_ids.first() {
        Some(first_monitor) => format!("monitor:{first_monitor}"),
        None if title.is_empty() => format!("subject:{}", subject.id),
        None => format!("title:{}", title.to_ascii_lowercase()),
    };
    let title = if title.is_empty() {
        "Untitled".to_string()
    } else {
        subject.title.clone()
    };
    (key, title)
}

/// A problem's key as it leaves the server (`toPublicProblemKey`): the same for the same problem,
/// and without the monitor it is grouped by, which is not always the reader's to know.
pub(super) fn public_problem_key(key: &str) -> String {
    let hash = key.encode_utf16().fold(0x811c_9dc5_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193)
    });
    format!("problem-{hash:08x}")
}

pub(super) fn is_active_run_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "queued" | "running" | "waitingforapproval"
    )
}

pub(super) fn is_failed_run_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "error" | "stale" | "failed" | "timedout"
    )
}

pub(super) fn is_command_failed(entry: &AiActivityLogEntry) -> bool {
    let st = entry
        .status
        .as_deref()
        .unwrap_or(entry.outcome.as_str())
        .trim()
        .to_ascii_lowercase();
    matches!(st.as_str(), "failed" | "error")
        || entry.exit_code.is_some_and(|c| c != 0)
        || entry
            .error_message
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty())
}

pub(super) fn is_command_timed_out(entry: &AiActivityLogEntry) -> bool {
    let st = entry
        .status
        .as_deref()
        .unwrap_or(entry.outcome.as_str())
        .trim()
        .to_ascii_lowercase();
    matches!(st.as_str(), "timedout" | "timeout" | "expired")
}
