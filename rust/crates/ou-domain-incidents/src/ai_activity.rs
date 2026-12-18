//! Incident and Alert AI Activity readers (`#14083`):
//! - `IncidentAlertAiLogsReader` (`POST /ai-activity/{incident,alert}/logs`)
//! - `IncidentAlertAiInsightsReader` (`POST /ai-activity/{incident,alert}/insights`)
//! - `AiOutcomesReader` (`POST /ai-activity/outcomes` and `POST /ai-activity/outcomes/records`)
//!
//! Shapes match `packages/Common/Types/AI/{IncidentAlertAiLogs,IncidentAlertAiInsights,AiActivityInsights,AiOutcomes}.ts`.

use crate::ai_outcomes_data_security::{count_data_security_outcomes, DataSecurityOutcomeRows};
use crate::setup_health::model::locale_compare;
use crate::state::{
    AiActivityLogEntry, AiActivityStoreExtras, AiHeldPageRow, AiPullRequestFixRow, AlertRecord,
    IncidentRecord,
};
use chrono::{DateTime, Duration, NaiveTime, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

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
    /// Caller may read `RunnerJob` (Commands).
    pub can_read_commands: bool,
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

fn clip_text(raw: &str, max_chars: usize) -> Option<String> {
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

fn canonical_log_kind(kind: &str) -> &'static str {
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
    if wants("Fix") && !access.can_read_fixes {
        hidden_kinds.push("Fix");
    }
    if wants("Command") && !access.can_read_commands {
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
        if (kind == "Fix" && !access.can_read_fixes)
            || (kind == "Command" && !access.can_read_commands)
        {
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

fn classify_remediation_outcome(entry: &AiActivityLogEntry) -> Option<&'static str> {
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

fn classify_pull_request_outcome(status: &str) -> Option<&'static str> {
    match status.trim().to_ascii_lowercase().as_str() {
        "verified" | "verifiedfix" => Some("verified"),
        "regressed" => Some("regressed"),
        "watching" => Some("watching"),
        "awaitingdeploy" | "awaiting_deploy" => Some("awaitingDeploy"),
        "unverifiable" => Some("unverifiable"),
        _ => None,
    }
}

fn classify_page_outcome(raw: &str) -> Option<&'static str> {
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

fn problem_key_for_subject(subject: &ReadableSubject) -> (String, String) {
    if let Some(first_monitor) = subject.monitor_ids.first() {
        let title = if subject.title.trim().is_empty() {
            format!("Monitor {first_monitor}")
        } else {
            subject.title.clone()
        };
        (format!("monitor:{first_monitor}"), title)
    } else {
        let normalized = subject.title.trim().to_ascii_lowercase();
        let key = if normalized.is_empty() {
            format!("subject:{}", subject.id)
        } else {
            format!("title:{normalized}")
        };
        let title = if subject.title.trim().is_empty() {
            "Untitled".to_string()
        } else {
            subject.title.clone()
        };
        (key, title)
    }
}

fn is_active_run_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "queued" | "running" | "waitingforapproval"
    )
}

fn is_failed_run_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "error" | "stale" | "failed" | "timedout"
    )
}

fn is_command_failed(entry: &AiActivityLogEntry) -> bool {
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

fn is_command_timed_out(entry: &AiActivityLogEntry) -> bool {
    let st = entry
        .status
        .as_deref()
        .unwrap_or(entry.outcome.as_str())
        .trim()
        .to_ascii_lowercase();
    matches!(st.as_str(), "timedout" | "timeout" | "expired")
}

/// Builds the full `IncidentAlertAiInsights` response for
/// `POST /ai-activity/{incident,alert}/insights`.
#[allow(clippy::too_many_arguments)]
pub fn build_insights_response(
    subject_kind: &str,
    now: DateTime<Utc>,
    window_subjects: &[ReadableSubject],
    logs: &[AiActivityLogEntry],
    subjects_by_key: &HashMap<(String, String), ReadableSubject>,
    monitor_names: &HashMap<String, String>,
    service_names: &HashMap<String, String>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
    caller_user_id: Option<&str>,
) -> Value {
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let recent_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS);
    let previous_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS * 2);
    let fixes_hidden = !access.can_read_fixes;

    // Filter window logs for this subject_kind & readable subjects.
    let mut investigations: Vec<(&AiActivityLogEntry, &ReadableSubject)> = Vec::new();
    let mut fixes: Vec<(&AiActivityLogEntry, &ReadableSubject)> = Vec::new();
    let mut fix_tasks: Vec<(&AiActivityLogEntry, &ReadableSubject)> = Vec::new();
    let mut commands: Vec<(&AiActivityLogEntry, &ReadableSubject)> = Vec::new();

    for entry in logs {
        if !entry.subject_kind.eq_ignore_ascii_case(subject_kind) || entry.created_at < window_start
        {
            continue;
        }
        let key = (subject_kind.to_string(), entry.subject_id.to_lowercase());
        let Some(subject) = subjects_by_key.get(&key) else {
            continue;
        };
        match canonical_log_kind(&entry.kind) {
            "Investigation" => investigations.push((entry, subject)),
            "Fix" if access.can_read_fixes => fixes.push((entry, subject)),
            "FixTask" => fix_tasks.push((entry, subject)),
            "Command" if access.can_read_commands => commands.push((entry, subject)),
            _ => {}
        }
    }

    // Coverage across window subjects.
    let investigated_subject_ids: HashSet<String> =
        investigations.iter().map(|(_, s)| s.id.clone()).collect();
    let mut not_investigated_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut investigated_subjects_in_window = 0usize;
    for subj in window_subjects {
        if investigated_subject_ids.contains(&subj.id) {
            investigated_subjects_in_window += 1;
        } else if let Some(code) = extras
            .not_started_codes
            .get(&(subject_kind.to_string(), subj.id.clone()))
        {
            *not_investigated_counts.entry(code.clone()).or_insert(0) += 1;
        }
    }
    let mut not_investigated: Vec<(String, usize)> = not_investigated_counts.into_iter().collect();
    not_investigated.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    // Totals for investigations.
    let mut completed_investigations = 0usize;
    let mut failed_investigations = 0usize;
    let mut active_investigations = 0usize;
    let mut confirmed_findings = 0usize;
    let mut rejected_findings = 0usize;

    for (inv, _) in &investigations {
        let st = inv.status.as_deref().unwrap_or("Completed");
        if is_active_run_status(st) {
            active_investigations += 1;
        } else if is_failed_run_status(st) {
            failed_investigations += 1;
        } else if st.eq_ignore_ascii_case("completed") {
            completed_investigations += 1;
        }
        match classify_root_cause_outcome(inv) {
            Some("confirmed") => confirmed_findings += 1,
            Some("wrong") => rejected_findings += 1,
            _ => {}
        }
    }

    // Fix outcomes.
    let mut fix_planning = 0usize;
    let mut fix_awaiting = 0usize;
    let mut fix_auto = 0usize;
    let mut fix_approved = 0usize;
    let mut fix_dismissed = 0usize;
    let mut fix_no_fix = 0usize;
    let mut fix_verified = 0usize;
    let mut fix_failed = 0usize;
    let mut fix_verifying = 0usize;
    let mut approved_dashboard = 0usize;
    let mut approved_slack = 0usize;
    let mut approved_teams = 0usize;
    let mut approved_first_by_reader = 0usize;

    for (fix, _) in &fixes {
        let st = fix
            .status
            .as_deref()
            .unwrap_or(fix.outcome.as_str())
            .trim()
            .to_ascii_lowercase();
        match st.as_str() {
            "planning" => fix_planning += 1,
            "suggested" => {
                fix_awaiting += 1;
                if let (Some(first_by), Some(caller)) =
                    (fix.first_approved_by_user_id.as_deref(), caller_user_id)
                {
                    if first_by.eq_ignore_ascii_case(caller) {
                        approved_first_by_reader += 1;
                    }
                }
            }
            "autoexecuted" => fix_auto += 1,
            "approved" => {
                fix_approved += 1;
                match fix
                    .approved_from
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "dashboard" => approved_dashboard += 1,
                    "slack" => approved_slack += 1,
                    "microsoftteams" => approved_teams += 1,
                    _ => {}
                }
            }
            "dismissed" => fix_dismissed += 1,
            "noneapplicable" => fix_no_fix += 1,
            _ => {}
        }
        match classify_remediation_outcome(fix) {
            Some("verified") => fix_verified += 1,
            Some("failed") => fix_failed += 1,
            Some("pending") => fix_verifying += 1,
            _ => {}
        }
    }

    // FixTask outcomes.
    let mut ft_pr_opened = 0usize;
    let mut ft_no_fix = 0usize;
    let mut ft_in_progress = 0usize;
    let mut ft_failed = 0usize;
    let mut ft_cancelled = 0usize;
    for (task, _) in &fix_tasks {
        let st = task
            .status
            .as_deref()
            .unwrap_or("Completed")
            .trim()
            .to_ascii_lowercase();
        match st.as_str() {
            "completed" => ft_pr_opened += 1,
            "nofixfound" => ft_no_fix += 1,
            "cancelled" => ft_cancelled += 1,
            s if is_active_run_status(s) => ft_in_progress += 1,
            s if is_failed_run_status(s) => ft_failed += 1,
            _ => {}
        }
    }

    // Commands totals + failed command list.
    let mut failed_commands = 0usize;
    let mut timed_out_commands = 0usize;
    let mut failed_command_list: Vec<Value> = Vec::new();
    let mut sorted_cmds = commands.clone();
    sorted_cmds.sort_by_key(|(a, _)| std::cmp::Reverse(a.created_at));
    for (cmd, subj) in &sorted_cmds {
        if is_command_timed_out(cmd) {
            timed_out_commands += 1;
        } else if is_command_failed(cmd) {
            failed_commands += 1;
            if failed_command_list.len() < AI_INSIGHTS_MAX_FAILED_COMMANDS {
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(cmd.id));
                obj.insert(
                    "at".to_string(),
                    json!(cmd.completed_at.unwrap_or(cmd.created_at).to_rfc3339()),
                );
                if let Some(c) = clip_text(&cmd.summary, AI_LOGS_COMMAND_MAX_LENGTH) {
                    obj.insert("command".to_string(), json!(c));
                }
                if let Some(code) = cmd.exit_code {
                    obj.insert("exitCode".to_string(), json!(code));
                }
                if let Some(err) = cmd
                    .error_message
                    .as_deref()
                    .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("errorMessage".to_string(), json!(err));
                }
                if let Some(orig) = cmd
                    .command_origin
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    obj.insert("origin".to_string(), json!(orig));
                }
                obj.insert("subject".to_string(), subj.to_wire());
                failed_command_list.push(Value::Object(obj));
            }
        }
    }

    // Problem grouping across window occurrences + investigated subjects.
    struct ProblemAcc<'a> {
        key: String,
        title: String,
        occurrence_count: usize,
        recent_count: usize,
        previous_count: usize,
        investigation_count: usize,
        subject_ids: HashSet<String>,
        first_seen: Option<DateTime<Utc>>,
        last_seen: Option<DateTime<Utc>>,
        latest_subject: &'a ReadableSubject,
        monitor_ids: HashSet<String>,
        latest_finding: Option<(DateTime<Utc>, Value)>,
        verdicts: [usize; 5], // confirmed, rejected, matched, partly, mismatched
        fixes: [usize; 5],    // proposed, applied, verified, failed, awaiting
    }

    let mut problems_map: HashMap<String, ProblemAcc<'_>> = HashMap::new();
    // Seed occurrences from window_subjects.
    for subj in window_subjects {
        let (key, title) = problem_key_for_subject(subj);
        let entry = problems_map
            .entry(key.clone())
            .or_insert_with(|| ProblemAcc {
                key,
                title,
                occurrence_count: 0,
                recent_count: 0,
                previous_count: 0,
                investigation_count: 0,
                subject_ids: HashSet::new(),
                first_seen: None,
                last_seen: None,
                latest_subject: subj,
                monitor_ids: HashSet::new(),
                latest_finding: None,
                verdicts: [0; 5],
                fixes: [0; 5],
            });
        entry.occurrence_count += 1;
        if subj.created_at >= recent_cutoff {
            entry.recent_count += 1;
        } else if subj.created_at >= previous_cutoff {
            entry.previous_count += 1;
        }
        entry.first_seen = Some(
            entry
                .first_seen
                .map_or(subj.created_at, |t| t.min(subj.created_at)),
        );
        if entry.last_seen.is_none_or(|t| subj.created_at >= t) {
            entry.last_seen = Some(subj.created_at);
            entry.latest_subject = subj;
            if !subj.title.trim().is_empty() {
                entry.title = subj.title.clone();
            }
        }
        for mid in &subj.monitor_ids {
            entry.monitor_ids.insert(mid.clone());
        }
    }

    // Attach investigations to their problems.
    for (inv, subj) in &investigations {
        let (key, title) = problem_key_for_subject(subj);
        let entry = problems_map
            .entry(key.clone())
            .or_insert_with(|| ProblemAcc {
                key,
                title,
                occurrence_count: 1,
                recent_count: usize::from(subj.created_at >= recent_cutoff),
                previous_count: usize::from(
                    subj.created_at < recent_cutoff && subj.created_at >= previous_cutoff,
                ),
                investigation_count: 0,
                subject_ids: HashSet::new(),
                first_seen: Some(subj.created_at),
                last_seen: Some(subj.created_at),
                latest_subject: subj,
                monitor_ids: subj.monitor_ids.iter().cloned().collect(),
                latest_finding: None,
                verdicts: [0; 5],
                fixes: [0; 5],
            });
        entry.investigation_count += 1;
        entry.subject_ids.insert(subj.id.clone());
        let inv_at = inv.completed_at.unwrap_or(inv.created_at);
        if let Some(txt) = clip_text(&inv.summary, AI_LOGS_TEXT_MAX_LENGTH) {
            if entry
                .latest_finding
                .as_ref()
                .is_none_or(|(prev_at, _)| inv_at >= *prev_at)
            {
                entry.latest_finding = Some((
                    inv_at,
                    json!({
                        "aiRunId": inv.id,
                        "text": txt,
                        "source": "tldr",
                        "at": inv_at.to_rfc3339(),
                    }),
                ));
            }
        } else if let Some(txt) = inv
            .report_summary
            .as_deref()
            .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
        {
            if entry
                .latest_finding
                .as_ref()
                .is_none_or(|(prev_at, _)| inv_at >= *prev_at)
            {
                entry.latest_finding = Some((
                    inv_at,
                    json!({
                        "aiRunId": inv.id,
                        "text": txt,
                        "source": "report",
                        "at": inv_at.to_rfc3339(),
                    }),
                ));
            }
        }
        if let Some(v) = inv.human_verdict.as_deref() {
            if v.eq_ignore_ascii_case("confirmed") {
                entry.verdicts[0] += 1;
            } else if v.eq_ignore_ascii_case("rejected") {
                entry.verdicts[1] += 1;
            }
        }
        if let Some(g) = inv.auto_grade.as_deref() {
            if g.eq_ignore_ascii_case("match") {
                entry.verdicts[2] += 1;
            } else if g.eq_ignore_ascii_case("partial") {
                entry.verdicts[3] += 1;
            } else if g.eq_ignore_ascii_case("mismatch") {
                entry.verdicts[4] += 1;
            }
        }
    }

    // Attach fixes to their problems.
    for (fix, subj) in &fixes {
        let (key, _) = problem_key_for_subject(subj);
        if let Some(entry) = problems_map.get_mut(&key) {
            entry.fixes[0] += 1;
            let st = fix
                .status
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(st.as_str(), "approved" | "autoexecuted") {
                entry.fixes[1] += 1;
            } else if st == "suggested" {
                entry.fixes[4] += 1;
            }
            match classify_remediation_outcome(fix) {
                Some("verified") => entry.fixes[2] += 1,
                Some("failed") => entry.fixes[3] += 1,
                _ => {}
            }
        }
    }

    // Filter to problems that have at least one investigation or are recurring.
    let mut problem_accs: Vec<ProblemAcc<'_>> = problems_map
        .into_values()
        .filter(|p| p.investigation_count > 0 || p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN)
        .collect();
    problem_accs.sort_by(|a, b| {
        b.occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| b.investigation_count.cmp(&a.investigation_count))
            .then_with(|| b.last_seen.cmp(&a.last_seen))
    });
    let total_problems = problem_accs.len();
    let recurring_problems_count = problem_accs
        .iter()
        .filter(|p| p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN)
        .count();

    let problems_out: Vec<Value> = problem_accs
        .iter()
        .take(AI_INSIGHTS_MAX_PROBLEMS)
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("key".to_string(), json!(p.key));
            obj.insert("title".to_string(), json!(p.title));
            obj.insert("occurrenceCount".to_string(), json!(p.occurrence_count));
            obj.insert("recentOccurrenceCount".to_string(), json!(p.recent_count));
            obj.insert(
                "previousOccurrenceCount".to_string(),
                json!(p.previous_count),
            );
            obj.insert(
                "investigationCount".to_string(),
                json!(p.investigation_count),
            );
            obj.insert("subjectCount".to_string(), json!(p.subject_ids.len()));
            obj.insert(
                "isRecurring".to_string(),
                json!(p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN),
            );
            if let Some(fs) = p.first_seen {
                obj.insert("firstSeenAt".to_string(), json!(fs.to_rfc3339()));
            }
            if let Some(ls) = p.last_seen {
                obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
            }
            obj.insert("latestSubject".to_string(), p.latest_subject.to_wire());
            obj.insert("objects".to_string(), json!([]));
            if access.can_read_monitors {
                let mut mons: Vec<Value> = p
                    .monitor_ids
                    .iter()
                    .filter_map(|mid| {
                        monitor_names
                            .get(mid)
                            .map(|name| json!({ "id": mid, "name": name }))
                    })
                    .take(3)
                    .collect();
                mons.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                if !mons.is_empty() {
                    obj.insert("monitors".to_string(), Value::Array(mons));
                }
            }
            if let Some((_, ref finding)) = p.latest_finding {
                obj.insert("latestFinding".to_string(), finding.clone());
            }
            obj.insert(
                "verdicts".to_string(),
                json!({
                    "confirmed": p.verdicts[0],
                    "rejected": p.verdicts[1],
                    "matched": p.verdicts[2],
                    "partlyMatched": p.verdicts[3],
                    "mismatched": p.verdicts[4],
                }),
            );
            obj.insert(
                "fixes".to_string(),
                json!({
                    "proposed": p.fixes[0],
                    "applied": p.fixes[1],
                    "verified": p.fixes[2],
                    "failed": p.fixes[3],
                    "awaitingApproval": p.fixes[4],
                }),
            );
            Value::Object(obj)
        })
        .collect();

    // Monitor & Service hotspots (occurrenceCount >= 2).
    let monitors_out = if access.can_read_monitors {
        build_resource_hotspots(window_subjects, &investigations, monitor_names, true)
    } else {
        Vec::new()
    };
    let services_out = if access.can_read_services {
        build_resource_hotspots(window_subjects, &investigations, service_names, false)
    } else {
        Vec::new()
    };

    // Daily trend: 30 UTC days, oldest first.
    let mut trend_by_day: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for offset in (0..AI_INSIGHTS_WINDOW_DAYS).rev() {
        let day = (now - Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        trend_by_day.insert(day, (0, 0, 0));
    }
    for (inv, _) in &investigations {
        let day = inv.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_by_day.get_mut(&day) {
            bucket.0 += 1;
            let st = inv.status.as_deref().unwrap_or("Completed");
            if is_failed_run_status(st) {
                bucket.1 += 1;
            }
        }
    }
    for (fix, _) in &fixes {
        let day = fix.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_by_day.get_mut(&day) {
            bucket.2 += 1;
        }
    }
    let trend_out: Vec<Value> = trend_by_day
        .into_iter()
        .map(|(date, (inv, fail_inv, fx))| {
            json!({
                "date": date,
                "investigations": inv,
                "failedInvestigations": fail_inv,
                "fixes": fx,
            })
        })
        .collect();

    // Preventive insights (top 5 when caller can read AIInsight).
    let preventive_out: Vec<Value> = if access.can_read_preventive_insights {
        extras
            .preventive_insights
            .iter()
            .take(AI_INSIGHTS_MAX_PREVENTIVE)
            .map(|row| {
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(row.id));
                obj.insert("title".to_string(), json!(row.title));
                obj.insert("insightType".to_string(), json!(row.insight_type));
                obj.insert("severity".to_string(), json!(row.severity));
                obj.insert("status".to_string(), json!(row.status));
                if let Some(ls) = row.last_seen_at {
                    obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
                }
                if let Some(oc) = row.occurrence_count {
                    obj.insert("occurrenceCount".to_string(), json!(oc));
                }
                Value::Object(obj)
            })
            .collect()
    } else {
        Vec::new()
    };

    // Build prioritized insights list.
    let mut insights_out: Vec<Value> = Vec::new();
    for p in problem_accs
        .iter()
        .filter(|p| p.occurrence_count >= AI_INSIGHTS_RECURRING_ATTENTION_MIN)
        .take(2)
    {
        let tone = if p.recent_count > p.previous_count && p.recent_count >= 2 {
            "Critical"
        } else {
            "Warning"
        };
        let mut ins = Map::new();
        ins.insert("kind".to_string(), json!("RecurringProblem"));
        ins.insert("tone".to_string(), json!(tone));
        ins.insert("count".to_string(), json!(p.occurrence_count));
        ins.insert("recentCount".to_string(), json!(p.recent_count));
        ins.insert("previousCount".to_string(), json!(p.previous_count));
        ins.insert("problemKey".to_string(), json!(p.key));
        ins.insert("title".to_string(), json!(p.title));
        if let Some(fs) = p.first_seen {
            ins.insert("firstSeenAt".to_string(), json!(fs.to_rfc3339()));
        }
        if let Some(ls) = p.last_seen {
            ins.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
        }
        if let Some((_, ref finding)) = p.latest_finding {
            ins.insert("finding".to_string(), finding.clone());
        }
        ins.insert("subject".to_string(), p.latest_subject.to_wire());
        insights_out.push(Value::Object(ins));
    }
    if fix_awaiting > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        let mut ins = Map::new();
        ins.insert("kind".to_string(), json!("FixesAwaitingApproval"));
        ins.insert("tone".to_string(), json!("Warning"));
        ins.insert("count".to_string(), json!(fix_awaiting));
        if approved_first_by_reader > 0 {
            ins.insert(
                "approvedFirstByReaderCount".to_string(),
                json!(approved_first_by_reader),
            );
        }
        insights_out.push(Value::Object(ins));
    }
    if fix_failed > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixesDidNotHelp",
            "tone": "Warning",
            "count": fix_failed,
            "total": fix_verified + fix_failed,
        }));
    }
    if fix_auto > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixedAutomatically",
            "tone": "Positive",
            "count": fix_auto,
            "verifiedCount": fix_verified,
        }));
    }
    if let Some((code, count)) = not_investigated.first() {
        if *count > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
            let mut ins = Map::new();
            ins.insert("kind".to_string(), json!("NotInvestigated"));
            ins.insert("tone".to_string(), json!("Pattern"));
            ins.insert("count".to_string(), json!(count));
            if !window_subjects.is_empty() {
                ins.insert("total".to_string(), json!(window_subjects.len()));
            }
            ins.insert("reason".to_string(), json!(code));
            insights_out.push(Value::Object(ins));
        }
    }

    let mut out = Map::new();
    out.insert("subjectKind".to_string(), json!(subject_kind));
    out.insert("windowInDays".to_string(), json!(AI_INSIGHTS_WINDOW_DAYS));
    out.insert("windowStart".to_string(), json!(window_start.to_rfc3339()));
    out.insert("generatedAt".to_string(), json!(now.to_rfc3339()));
    out.insert(
        "totals".to_string(),
        json!({
            "occurrences": window_subjects.len(),
            "investigations": investigations.len(),
            "completedInvestigations": completed_investigations,
            "failedInvestigations": failed_investigations,
            "activeInvestigations": active_investigations,
            "confirmedFindings": confirmed_findings,
            "rejectedFindings": rejected_findings,
            "problems": total_problems,
            "recurringProblems": recurring_problems_count,
            "fixes": fixes.len(),
            "commands": commands.len(),
            "failedCommands": failed_commands,
            "timedOutCommands": timed_out_commands,
            "fixTasks": fix_tasks.len(),
        }),
    );
    out.insert(
        "coverage".to_string(),
        json!({
            "subjects": window_subjects.len(),
            "investigatedSubjects": investigated_subjects_in_window,
            "notInvestigated": not_investigated
                .into_iter()
                .map(|(code, count)| json!({ "code": code, "count": count }))
                .collect::<Vec<_>>(),
        }),
    );
    out.insert("insights".to_string(), Value::Array(insights_out));
    out.insert("problems".to_string(), Value::Array(problems_out));
    out.insert("hotspots".to_string(), json!([]));
    out.insert("monitors".to_string(), Value::Array(monitors_out));
    out.insert("services".to_string(), Value::Array(services_out));
    out.insert(
        "fixOutcomes".to_string(),
        json!({
            "total": fixes.len(),
            "planning": fix_planning,
            "awaitingApproval": fix_awaiting,
            "appliedAutomatically": fix_auto,
            "appliedAfterApproval": fix_approved,
            "dismissed": fix_dismissed,
            "noFixFound": fix_no_fix,
            "verified": fix_verified,
            "failed": fix_failed,
            "verifying": fix_verifying,
            "approvedFrom": {
                "dashboard": approved_dashboard,
                "slack": approved_slack,
                "microsoftTeams": approved_teams,
            },
        }),
    );
    out.insert(
        "fixTaskOutcomes".to_string(),
        json!({
            "total": fix_tasks.len(),
            "pullRequestsOpened": ft_pr_opened,
            "noFixFound": ft_no_fix,
            "inProgress": ft_in_progress,
            "failed": ft_failed,
            "cancelled": ft_cancelled,
        }),
    );
    out.insert("fixesHidden".to_string(), json!(fixes_hidden));
    out.insert("trend".to_string(), Value::Array(trend_out));
    out.insert(
        "preventiveInsights".to_string(),
        Value::Array(preventive_out),
    );
    if !failed_command_list.is_empty() {
        out.insert(
            "failedCommandList".to_string(),
            Value::Array(failed_command_list),
        );
    }
    out.insert(
        "isPartial".to_string(),
        json!(
            window_subjects.len() >= 1000
                || investigations.len() >= 1000
                || fixes.len() >= 1000
                || fix_tasks.len() >= 1000
        ),
    );
    Value::Object(out)
}

fn build_resource_hotspots(
    window_subjects: &[ReadableSubject],
    investigations: &[(&AiActivityLogEntry, &ReadableSubject)],
    names: &HashMap<String, String>,
    is_monitors: bool,
) -> Vec<Value> {
    struct Acc {
        id: String,
        name: String,
        occurrence_count: usize,
        investigated_subjects: HashSet<String>,
        investigation_count: usize,
        problem_keys: HashSet<String>,
        last_seen: Option<DateTime<Utc>>,
    }
    let mut map: HashMap<String, Acc> = HashMap::new();
    for subj in window_subjects {
        let (pkey, _) = problem_key_for_subject(subj);
        let ids = if is_monitors {
            &subj.monitor_ids
        } else {
            &subj.service_ids
        };
        for rid in ids {
            let Some(name) = names.get(rid) else {
                continue;
            };
            let acc = map.entry(rid.clone()).or_insert_with(|| Acc {
                id: rid.clone(),
                name: name.clone(),
                occurrence_count: 0,
                investigated_subjects: HashSet::new(),
                investigation_count: 0,
                problem_keys: HashSet::new(),
                last_seen: None,
            });
            acc.occurrence_count += 1;
            acc.problem_keys.insert(pkey.clone());
            acc.last_seen = Some(
                acc.last_seen
                    .map_or(subj.created_at, |t| t.max(subj.created_at)),
            );
        }
    }
    for (_, subj) in investigations {
        let ids = if is_monitors {
            &subj.monitor_ids
        } else {
            &subj.service_ids
        };
        for rid in ids {
            if let Some(acc) = map.get_mut(rid) {
                acc.investigation_count += 1;
                acc.investigated_subjects.insert(subj.id.clone());
            }
        }
    }
    let mut list: Vec<Acc> = map
        .into_values()
        .filter(|a| a.occurrence_count >= AI_INSIGHTS_HOTSPOT_MIN)
        .collect();
    list.sort_by(|a, b| {
        b.occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| b.problem_keys.len().cmp(&a.problem_keys.len()))
            .then_with(|| a.name.cmp(&b.name))
    });
    list.into_iter()
        .take(AI_INSIGHTS_MAX_HOTSPOTS)
        .map(|a| {
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(a.id));
            obj.insert("name".to_string(), json!(a.name));
            obj.insert("occurrenceCount".to_string(), json!(a.occurrence_count));
            obj.insert(
                "subjectCount".to_string(),
                json!(a.investigated_subjects.len()),
            );
            obj.insert(
                "investigationCount".to_string(),
                json!(a.investigation_count),
            );
            obj.insert("problemCount".to_string(), json!(a.problem_keys.len()));
            if let Some(ls) = a.last_seen {
                obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
            }
            Value::Object(obj)
        })
        .collect()
}

/// `AiOutcomesBuilder.getWindowStart`: the window's first moment - `AI_OUTCOMES_WEEK_COUNT` whole
/// weeks of UTC days, the last of them ending with today.
pub fn outcomes_window_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let start_of_today = Utc.from_utc_datetime(&now.date_naive().and_time(NaiveTime::MIN));
    start_of_today + Duration::days(1) - Duration::weeks(AI_OUTCOMES_WEEK_COUNT as i64)
}

/// `AiOutcomesBuilder.getWeekIndex`: which week of the window that starts at `window_start` a
/// moment falls in, or `None` outside it.
pub fn outcomes_week_index(window_start: DateTime<Utc>, at: DateTime<Utc>) -> Option<usize> {
    let offset = at.timestamp_millis() - window_start.timestamp_millis();
    if offset < 0 {
        return None;
    }
    let index = usize::try_from(offset / Duration::weeks(1).num_milliseconds()).ok()?;
    (index < AI_OUTCOMES_WEEK_COUNT).then_some(index)
}

/// `AiOutcomesBuilder.isInWindow`: whether a moment falls in the window that ends at `now`.
pub fn is_in_outcomes_window(now: DateTime<Utc>, at: DateTime<Utc>) -> bool {
    outcomes_week_index(outcomes_window_start(now), at).is_some()
}

/// The first day of each week of the window that starts at `window_start`, `YYYY-MM-DD` (UTC),
/// oldest first.
fn outcomes_week_starts(window_start: DateTime<Utc>) -> Vec<String> {
    (0..AI_OUTCOMES_WEEK_COUNT)
        .map(|index| {
            (window_start + Duration::weeks(index as i64))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect()
}

/// Whether `c` is space JavaScript's `trim` takes away.
fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `clipText` of the AI Results records: the text trimmed, and cut with an ellipsis when it is
/// longer than `max_length` - counted, and cut, as JavaScript counts a string, in UTF-16 units.
pub fn outcomes_clip_text(text: &str, max_length: usize) -> Option<String> {
    let trimmed = text.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return None;
    }
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= max_length {
        return Some(trimmed.to_string());
    }
    let cut = String::from_utf16_lossy(&units[..max_length.saturating_sub(1)]);
    Some(format!("{}…", cut.trim_end_matches(is_js_space)))
}

/// A link only when it is a web address (`toWebUrl`: `/^https?:\/\//i`), as stored.
fn outcomes_web_url(url: &str) -> Option<&str> {
    crate::ai_outcomes_data_security::is_web_address(url).then_some(url)
}

/// Whether a row's incident or alert is one the caller may read (`isReadable`): a row about
/// neither is not.
fn subject_key_is_readable(
    kind: Option<&str>,
    id: Option<&str>,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> bool {
    match (kind, id) {
        (Some(k), Some(i)) => subjects.contains_key(&(k.to_ascii_lowercase(), i.to_lowercase())),
        _ => false,
    }
}

/// Whether a fix pull request counts for the caller: one about an incident or alert when they
/// may read it, as a fix OneUptime AI ran does; one about neither (an exception's, an insight's)
/// as it always was.
fn subject_is_readable(
    kind: Option<&str>,
    id: Option<&str>,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> bool {
    match (kind, id) {
        (None, None) => true,
        _ => subject_key_is_readable(kind, id, subjects),
    }
}

/// Whether an investigation completed: the outcomes count completed investigations alone
/// (`AIRunStatus.Completed`). An entry with no status is a finished one.
fn is_completed_investigation(entry: &AiActivityLogEntry) -> bool {
    entry
        .status
        .as_deref()
        .is_none_or(|status| status.trim().eq_ignore_ascii_case("completed"))
}

/// Collects merged pull request fixes from `extras` (authoritative `AIAgentTaskPullRequest`
/// rows when present), falling back to `FixTask` log entries for in-memory fixtures.
fn collect_pull_request_fixes(
    logs: &[AiActivityLogEntry],
    extras: &AiActivityStoreExtras,
) -> Vec<AiPullRequestFixRow> {
    if !extras.pull_request_fixes.is_empty() {
        return extras.pull_request_fixes.clone();
    }
    let mut out = Vec::new();
    for entry in logs {
        if canonical_log_kind(&entry.kind) != "FixTask" {
            continue;
        }
        let status = entry
            .production_status
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(entry.outcome.as_str());
        if classify_pull_request_outcome(status).is_none() {
            continue;
        }
        out.push(AiPullRequestFixRow {
            id: entry.id.clone(),
            subject_kind: Some(entry.subject_kind.to_lowercase()),
            subject_id: Some(entry.subject_id.to_lowercase()),
            production_status: status.to_string(),
            production_check: entry.production_check.clone(),
            pull_request_number: entry.pull_request_number,
            pull_request_title: entry.pull_request_title.clone(),
            pull_request_url: entry.pull_request_url.clone(),
            created_at: entry.created_at,
            fix_started_at: Some(entry.created_at),
        });
    }
    out
}

/// An investigation the outcomes count: completed, in the window, about an incident or alert the
/// caller may read (`AiOutcomesInvestigationRow`).
struct CountedInvestigation {
    created_at: DateTime<Utc>,
    week: usize,
    /// The model that wrote its answer, trimmed; `""` before OneUptime recorded it
    /// (`AI_OUTCOMES_UNKNOWN_MODEL`).
    model_name: String,
    subject: (String, String),
    outcome: Option<&'static str>,
}

/// What went well and what was counted, model by model (`ModelTally`).
#[derive(Default)]
struct ModelTally(Vec<(String, usize, usize)>);

impl ModelTally {
    fn add(&mut self, model_name: &str, went_well: bool) {
        let index = self
            .0
            .iter()
            .position(|(name, _, _)| name == model_name)
            .unwrap_or_else(|| {
                self.0.push((model_name.to_string(), 0, 0));
                self.0.len() - 1
            });
        let (_, value, total) = &mut self.0[index];
        *total += 1;
        if went_well {
            *value += 1;
        }
    }

    /// The most counted first, by name among equals; work with no model last.
    fn results(mut self) -> Value {
        self.0.sort_by(|a, b| {
            a.0.is_empty()
                .cmp(&b.0.is_empty())
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| locale_compare(&a.0, &b.0))
        });
        Value::Array(
            self.0
                .into_iter()
                .map(|(model_name, value, total)| {
                    json!({ "modelName": model_name, "value": value, "total": total })
                })
                .collect(),
        )
    }
}

/// `getModelChanges`: the weeks OneUptime AI's investigations changed model - a week whose main
/// model (the one that ran most of its investigations) is not the main model of the last week
/// before it that had one. A tie keeps the model the weeks before ran on, when it is one of
/// them. Investigations with no model recorded say nothing either way.
fn model_changes(investigations: &[CountedInvestigation], week_starts: &[String]) -> Vec<Value> {
    let mut counts_by_week: BTreeMap<usize, BTreeMap<&str, usize>> = BTreeMap::new();
    for investigation in investigations {
        if investigation.model_name.is_empty() {
            continue;
        }
        *counts_by_week
            .entry(investigation.week)
            .or_default()
            .entry(investigation.model_name.as_str())
            .or_default() += 1;
    }
    let mut changes = Vec::new();
    let mut previous: Option<&str> = None;
    for (week, counts) in counts_by_week {
        let most = counts.values().copied().max().unwrap_or(0);
        // A `BTreeMap` lists its models in order: the leaders sorted.
        let leaders: Vec<&str> = counts
            .iter()
            .filter(|(_, count)| **count == most)
            .map(|(model_name, _)| *model_name)
            .collect();
        let Some(first) = leaders.first().copied() else {
            continue;
        };
        let main = match previous {
            Some(previous) if leaders.contains(&previous) => previous,
            _ => first,
        };
        if previous.is_some_and(|previous| previous != main) {
            changes.push(json!({
                "weekStart": week_starts.get(week).cloned().unwrap_or_default(),
                "modelName": main,
            }));
        }
        previous = Some(main);
    }
    changes
}

/// Builds the full `AiOutcomes` response for `POST /ai-activity/outcomes`, as Node's
/// `AiOutcomesBuilder.build` counts it: every row in the week the work started (a Data Security
/// proposal in the week it settled), each under one outcome.
pub fn build_outcomes_response(
    now: DateTime<Utc>,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
    data_security: &DataSecurityOutcomeRows,
) -> Value {
    let window_start = outcomes_window_start(now);
    let week_starts = outcomes_week_starts(window_start);
    let week_of = |at: DateTime<Utc>| outcomes_week_index(window_start, at);
    // The held pages, fixes and investigations of a caller who may read neither incidents nor
    // alerts are left out (`canReadSubjects`).
    let can_read_subjects = access.can_read_incidents || access.can_read_alerts;

    #[derive(Default)]
    struct WeekCounts {
        pages_avoided: usize,
        pages_held: usize,
        fixes_verified: usize,
        fixes_checked: usize,
        root_causes_confirmed: usize,
        root_causes_judged: usize,
    }
    let mut week_data: Vec<WeekCounts> = (0..AI_OUTCOMES_WEEK_COUNT)
        .map(|_| WeekCounts::default())
        .collect();
    let mut is_partial = data_security.is_partial;

    // 1. Held pages: each about an incident or alert the caller may read.
    let pages_val = if access.can_read_pages && can_read_subjects {
        let mut resolved_by_ai = 0usize;
        let mut recovered = 0usize;
        let mut handled = 0usize;
        let mut handed_off = 0usize;
        let mut time_out = 0usize;
        let mut page_now = 0usize;
        let mut holding = 0usize;
        if extras.held_pages.len() >= AI_OUTCOMES_SCAN_LIMIT {
            is_partial = true;
        }
        for row in &extras.held_pages {
            let Some(week) = week_of(row.created_at) else {
                continue;
            };
            if !subject_key_is_readable(
                row.subject_kind.as_deref(),
                row.subject_id.as_deref(),
                subjects,
            ) {
                continue;
            }
            let Some(outcome) = classify_page_outcome(&row.outcome) else {
                continue;
            };
            match outcome {
                "resolvedByAi" => resolved_by_ai += 1,
                "recoveredOnItsOwn" => recovered += 1,
                "handledByPerson" => handled += 1,
                "handedOff" => handed_off += 1,
                "holdTimeRanOut" => time_out += 1,
                "pageNowPressed" => page_now += 1,
                "holding" => holding += 1,
                _ => {}
            }
            // Still held: counted as held, in no week yet.
            if outcome != "holding" {
                week_data[week].pages_held += 1;
                if outcome == "resolvedByAi" {
                    week_data[week].pages_avoided += 1;
                }
            }
        }
        json!({
            "resolvedByAi": resolved_by_ai,
            "recoveredOnItsOwn": recovered,
            "handledByPerson": handled,
            "handedOff": handed_off,
            "holdTimeRanOut": time_out,
            "pageNowPressed": page_now,
            "holding": holding,
        })
    } else {
        Value::Null
    };

    // 2. Investigations (root causes): the completed ones of the window.
    let mut investigations: Vec<CountedInvestigation> = Vec::new();
    let root_causes_val = if can_read_subjects {
        let mut confirmed = 0usize;
        let mut partial = 0usize;
        let mut wrong = 0usize;
        let mut judged_by_people = 0usize;
        let mut scanned = 0usize;
        for entry in logs {
            if canonical_log_kind(&entry.kind) != "Investigation"
                || !is_completed_investigation(entry)
            {
                continue;
            }
            let Some(week) = week_of(entry.created_at) else {
                continue;
            };
            let subject = (
                entry.subject_kind.to_lowercase(),
                entry.subject_id.to_lowercase(),
            );
            if !subjects.contains_key(&subject) {
                continue;
            }
            scanned += 1;
            let outcome = classify_root_cause_outcome(entry);
            if let Some(outcome) = outcome {
                match outcome {
                    "confirmed" => confirmed += 1,
                    "partial" => partial += 1,
                    "wrong" => wrong += 1,
                    _ => {}
                }
                if entry
                    .human_verdict
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty())
                {
                    judged_by_people += 1;
                }
                week_data[week].root_causes_judged += 1;
                if outcome == "confirmed" {
                    week_data[week].root_causes_confirmed += 1;
                }
            }
            investigations.push(CountedInvestigation {
                created_at: entry.created_at,
                week,
                model_name: entry.model.trim().to_string(),
                subject,
                outcome,
            });
        }
        if scanned >= AI_OUTCOMES_SCAN_LIMIT {
            is_partial = true;
        }
        json!({
            "confirmed": confirmed,
            "partial": partial,
            "wrong": wrong,
            "judgedByPeople": judged_by_people,
            "completed": scanned,
        })
    } else {
        Value::Null
    };

    // The investigation a fix came from (`getSourceInvestigationFinder`): the latest one of its
    // incident or alert, counted here, that started before the fix did.
    let source_model = |subject: &(String, String), fix_started_at: DateTime<Utc>| {
        investigations
            .iter()
            .filter(|investigation| {
                investigation.subject == *subject && investigation.created_at <= fix_started_at
            })
            .fold(
                None::<&CountedInvestigation>,
                |source, investigation| match source {
                    Some(source) if source.created_at >= investigation.created_at => Some(source),
                    _ => Some(investigation),
                },
            )
            .map(|investigation| investigation.model_name.clone())
    };
    let mut fix_models = ModelTally::default();

    // 3. Remediation fixes: each about an incident or alert the caller may read.
    let remediation_val = if access.can_read_fixes && can_read_subjects {
        let mut verified = 0usize;
        let mut failed = 0usize;
        let mut pending = 0usize;
        let mut skipped = 0usize;
        for entry in logs {
            if canonical_log_kind(&entry.kind) != "Fix" {
                continue;
            }
            let Some(week) = week_of(entry.created_at) else {
                continue;
            };
            let subject = (
                entry.subject_kind.to_lowercase(),
                entry.subject_id.to_lowercase(),
            );
            if !subjects.contains_key(&subject) {
                continue;
            }
            let Some(outcome) = classify_remediation_outcome(entry) else {
                continue;
            };
            match outcome {
                "verified" => verified += 1,
                "failed" => failed += 1,
                "pending" => pending += 1,
                "skipped" => skipped += 1,
                _ => {}
            }
            if matches!(outcome, "verified" | "failed") {
                week_data[week].fixes_checked += 1;
                if outcome == "verified" {
                    week_data[week].fixes_verified += 1;
                }
                if let Some(model_name) = source_model(&subject, entry.created_at) {
                    fix_models.add(&model_name, outcome == "verified");
                }
            }
        }
        json!({
            "verified": verified,
            "failed": failed,
            "pending": pending,
            "skipped": skipped,
        })
    } else {
        Value::Null
    };

    // 4. Pull request fixes + pullRequestFixKinds.
    let (pr_fixes_val, pr_fix_kinds_val) = if access.can_read_pull_requests {
        let pr_rows = collect_pull_request_fixes(logs, extras);
        if pr_rows.len() >= AI_OUTCOMES_SCAN_LIMIT {
            is_partial = true;
        }
        let mut totals = [0usize; 5]; // verified, regressed, watching, awaitingDeploy, unverifiable
        let mut by_check: Vec<(String, [usize; 5])> = Vec::new();
        for pr in &pr_rows {
            let Some(week) = week_of(pr.created_at) else {
                continue;
            };
            if !subject_is_readable(
                pr.subject_kind.as_deref(),
                pr.subject_id.as_deref(),
                subjects,
            ) {
                continue;
            }
            let Some(outcome) = classify_pull_request_outcome(&pr.production_status) else {
                continue;
            };
            let idx_o = match outcome {
                "verified" => 0,
                "regressed" => 1,
                "watching" => 2,
                "awaitingDeploy" => 3,
                "unverifiable" => 4,
                _ => continue,
            };
            totals[idx_o] += 1;
            // A row with no check is an exception's fix, watched before the column existed.
            let check = pr
                .production_check
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Exception");
            match by_check.iter_mut().find(|(name, _)| name == check) {
                Some((_, counts)) => counts[idx_o] += 1,
                None => {
                    let mut counts = [0usize; 5];
                    counts[idx_o] += 1;
                    by_check.push((check.to_string(), counts));
                }
            }

            if matches!(outcome, "verified" | "regressed") {
                week_data[week].fixes_checked += 1;
                if outcome == "verified" {
                    week_data[week].fixes_verified += 1;
                }
                if let (Some(sk_kind), Some(sk_id)) = (&pr.subject_kind, &pr.subject_id) {
                    let subject = (sk_kind.to_lowercase(), sk_id.to_lowercase());
                    let fix_started_at = pr.fix_started_at.unwrap_or(pr.created_at);
                    if let Some(model_name) = source_model(&subject, fix_started_at) {
                        fix_models.add(&model_name, outcome == "verified");
                    }
                }
            }
        }
        // Every kind with one counted, the most checked first.
        by_check.sort_by(|a, b| {
            (b.1[0] + b.1[1])
                .cmp(&(a.1[0] + a.1[1]))
                .then_with(|| locale_compare(&a.0, &b.0))
        });
        let kinds_out: Vec<Value> = by_check
            .into_iter()
            .map(|(check, c)| {
                json!({
                    "check": check,
                    "verified": c[0],
                    "regressed": c[1],
                    "watching": c[2],
                    "awaitingDeploy": c[3],
                    "unverifiable": c[4],
                })
            })
            .collect();
        (
            json!({
                "verified": totals[0],
                "regressed": totals[1],
                "watching": totals[2],
                "awaitingDeploy": totals[3],
                "unverifiable": totals[4],
            }),
            Value::Array(kinds_out),
        )
    } else {
        (Value::Null, Value::Null)
    };

    // 5. Models: named only to a caller who may read the project's AI Logs (`LlmLog`).
    let models_val = if access.can_read_models {
        let mut root_cause_models = ModelTally::default();
        for investigation in &investigations {
            if let Some(outcome) = investigation.outcome {
                root_cause_models.add(&investigation.model_name, outcome == "confirmed");
            }
        }
        json!({
            "rootCauses": root_cause_models.results(),
            "fixes": fix_models.results(),
            "changes": model_changes(&investigations, &week_starts),
        })
    } else {
        Value::Null
    };

    // 6. Data Security, its verdicts on issues and the leaks caught
    // (`crate::ai_outcomes_data_security`).
    let data_security_counts = count_data_security_outcomes(now, data_security);

    let weeks_out: Vec<Value> = week_starts
        .into_iter()
        .zip(week_data)
        .zip(data_security_counts.weeks)
        .map(|((week_start_str, w), ds)| {
            json!({
                "weekStart": week_start_str,
                "pagesAvoided": w.pages_avoided,
                "pagesHeld": w.pages_held,
                "fixesVerified": w.fixes_verified,
                "fixesChecked": w.fixes_checked,
                "rootCausesConfirmed": w.root_causes_confirmed,
                "rootCausesJudged": w.root_causes_judged,
                "dataSecurityChangesProven": ds.changes_proven,
                "dataSecurityChangesMade": ds.changes_made,
                "verdictsAgreed": ds.verdicts_agreed,
                "verdictsDecided": ds.verdicts_decided,
                "leaksCaught": ds.leaks_caught,
                "leaksCounted": ds.leaks_counted,
            })
        })
        .collect();

    json!({
        "windowStart": node_iso(window_start),
        "windowEnd": node_iso(now),
        "pages": pages_val,
        "remediationFixes": remediation_val,
        "pullRequestFixes": pr_fixes_val,
        "pullRequestFixKinds": pr_fix_kinds_val,
        "rootCauses": root_causes_val,
        "dataSecurity": data_security_counts.data_security,
        "models": models_val,
        "issueVerdicts": data_security_counts.issue_verdicts,
        "leaks": data_security_counts.leaks,
        "weeks": weeks_out,
        "isPartial": is_partial,
    })
}

/// A moment as Node's `toISOString` writes it: UTC, to the millisecond.
fn node_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Builds the `AiOutcomesRecords` response for `POST /ai-activity/outcomes/records` for the
/// held pages, fixes, fix pull requests and investigations (Node's `readRecords`): the rows of
/// the part that count under `outcome` in the window that ends at `window_end`, newest first
/// (the same moment by id), `page_size` at a time. `None` when the caller may not read what the
/// number counts; the Data Security parts are read by `crate::ai_outcomes_data_security`.
#[allow(clippy::too_many_arguments)]
pub fn build_outcomes_records_response(
    part: &str,
    outcome: &str,
    window_end: DateTime<Utc>,
    skip: usize,
    page_size: usize,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
) -> Option<Value> {
    let window_start = outcomes_window_start(window_end);
    // Read up to the window's end, and counted in its weeks.
    let in_window =
        |at: DateTime<Utc>| at <= window_end && outcomes_week_index(window_start, at).is_some();
    let can_read_subjects = access.can_read_incidents || access.can_read_alerts;
    let mut matched: Vec<(DateTime<Utc>, String, Value)> = Vec::new();

    match part {
        "pages" if access.can_read_pages && can_read_subjects => {
            for row in &extras.held_pages {
                if !in_window(row.created_at) {
                    continue;
                }
                let (Some(kind), Some(id)) = (&row.subject_kind, &row.subject_id) else {
                    continue;
                };
                let Some(subj) = subjects.get(&(kind.to_lowercase(), id.to_lowercase())) else {
                    continue;
                };
                if classify_page_outcome(&row.outcome) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(row.id));
                obj.insert("at".to_string(), json!(node_iso(row.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                matched.push((row.created_at, row.id.to_lowercase(), Value::Object(obj)));
            }
        }
        "remediationFixes" if access.can_read_fixes && can_read_subjects => {
            for entry in logs {
                if canonical_log_kind(&entry.kind) != "Fix" || !in_window(entry.created_at) {
                    continue;
                }
                let sk = (
                    entry.subject_kind.to_lowercase(),
                    entry.subject_id.to_lowercase(),
                );
                let Some(subj) = subjects.get(&sk) else {
                    continue;
                };
                if classify_remediation_outcome(entry) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(entry.id));
                obj.insert("at".to_string(), json!(node_iso(entry.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                if let Some(rn) = entry
                    .runbook_name
                    .as_deref()
                    .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("runbookName".to_string(), json!(rn));
                }
                if let Some(st) = entry.suggestion_type.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("suggestionType".to_string(), json!(st));
                }
                matched.push((
                    entry.created_at,
                    entry.id.to_lowercase(),
                    Value::Object(obj),
                ));
            }
        }
        "pullRequestFixes" if access.can_read_pull_requests => {
            for pr in collect_pull_request_fixes(logs, extras) {
                if !in_window(pr.created_at) {
                    continue;
                }
                if !subject_is_readable(
                    pr.subject_kind.as_deref(),
                    pr.subject_id.as_deref(),
                    subjects,
                ) {
                    continue;
                }
                if classify_pull_request_outcome(&pr.production_status) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(pr.id));
                obj.insert("at".to_string(), json!(node_iso(pr.created_at)));
                if let (Some(sk_kind), Some(sk_id)) = (&pr.subject_kind, &pr.subject_id) {
                    if let Some(subj) =
                        subjects.get(&(sk_kind.to_lowercase(), sk_id.to_lowercase()))
                    {
                        obj.insert("subject".to_string(), subj.to_wire());
                    }
                }
                if let Some(num) = pr.pull_request_number {
                    obj.insert("pullRequestNumber".to_string(), json!(num));
                }
                if let Some(title) = pr
                    .pull_request_title
                    .as_deref()
                    .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("pullRequestTitle".to_string(), json!(title));
                }
                if let Some(url) = pr.pull_request_url.as_deref().and_then(outcomes_web_url) {
                    obj.insert("pullRequestUrl".to_string(), json!(url));
                }
                matched.push((pr.created_at, pr.id.to_lowercase(), Value::Object(obj)));
            }
        }
        "rootCauses" if can_read_subjects => {
            for entry in logs {
                if canonical_log_kind(&entry.kind) != "Investigation"
                    || !is_completed_investigation(entry)
                    || !in_window(entry.created_at)
                {
                    continue;
                }
                let sk = (
                    entry.subject_kind.to_lowercase(),
                    entry.subject_id.to_lowercase(),
                );
                let Some(subj) = subjects.get(&sk) else {
                    continue;
                };
                if classify_root_cause_outcome(entry) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(entry.id));
                obj.insert("at".to_string(), json!(node_iso(entry.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                // A run with no TL;DR has its posted report's own Summary instead.
                if let Some(sum) = outcomes_clip_text(&entry.summary, AI_LOGS_TEXT_MAX_LENGTH)
                    .or_else(|| {
                        entry
                            .report_summary
                            .as_deref()
                            .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                    })
                {
                    obj.insert("summary".to_string(), json!(sum));
                }
                if let Some(v) = entry.human_verdict.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("humanVerdict".to_string(), json!(v));
                }
                if let Some(g) = entry.auto_grade.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("autoGrade".to_string(), json!(g));
                }
                matched.push((
                    entry.created_at,
                    entry.id.to_lowercase(),
                    Value::Object(obj),
                ));
            }
        }
        _ => return None,
    }

    // Newest first; records of the same moment by id.
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = matched.len();
    let page: Vec<Value> = matched
        .into_iter()
        .skip(skip)
        .take(page_size.max(1))
        .map(|(_, _, v)| v)
        .collect();
    let next_skip = if skip + page.len() < total {
        Some(skip + page.len())
    } else {
        None
    };

    Some(json!({
        "part": part,
        "outcome": outcome,
        "total": total,
        "records": page,
        "nextSkip": next_skip,
    }))
}

/// Converts a single `AiHeldPageRow` into a normalized subject-keyed view (helper for tests).
pub fn held_page_counts_as_avoided(row: &AiHeldPageRow) -> bool {
    classify_page_outcome(&row.outcome) == Some("resolvedByAi")
}
