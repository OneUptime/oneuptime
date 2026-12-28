//! A pull request OneUptime AI did not open - a person's, a CI job's, or an outside coding
//! agent's - registered to be followed through its merge and deploy to a production verdict
//! (Node's `ExternalPullRequestWatch.watchPullRequest`, #13203):
//! `POST /ai-agent-task-pull-request/watch-pull-request`.
//!
//! It is registered as the caller may: in a repository they may read and ask AI in, for what
//! they may read - an exception, a service, an incident, an alert, monitors, an AI insight. What
//! it is watched for is kept in its row's `productionBaseline.externalWatch`, which the
//! production checks read once it merges; registering it again updates the same row.

use chrono::{DateTime, Utc};
use ou_code_host::hosts::types::is_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedRepository,
};
use ou_code_host::pull_request_link::{pull_request_link_name, repository_page_address};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::{DbError, FindBy, InteractionProps, PgRow, ScopePredicate};
use ou_telemetry::inventory::js::parse_js_date;
use serde_json::{json, Map, Number, Value};
use sqlx::Row;
use uuid::Uuid;

use super::super::access::{ids_query, select_of, table, uuid_at, Repository};
use super::super::present::{js_trim, utf16_len, utf16_prefix};
use super::super::{is_uuid, CodeTaskApiState};
use super::{
    bad, non_empty, parse_external_pull_request_reference, read_optional_pull_request_number,
    read_optional_trimmed_string, read_optional_uuid, resolve_readable_repository, verdict_status,
    PullRequestReference, EXTERNAL_PR_NOT_FOUND_MESSAGE, MAX_PULL_REQUEST_URL_LENGTH,
};
use crate::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use crate::code_fix::fix_production::verdict::fields_when_merged;
use crate::daily_limits::to_iso_string;

/// What a caller who may not ask AI in the repository is refused with
/// (`EXTERNAL_REPO_WRITE_REFUSED_MESSAGE`).
pub const EXTERNAL_REPO_WRITE_REFUSED_MESSAGE: &str = "You do not have permission to watch pull requests in this repository. Watching pull requests requires edit access to the repository.";

/// A pull request closed without merging (`watchPullRequest`).
const CLOSED_MESSAGE: &str =
    "This pull request is closed without merging and cannot be watched in production.";

/// A registration that names nothing to verify.
const NOTHING_TO_VERIFY_MESSAGE: &str = "Specify what to verify: exceptionId/exceptionFingerprint, serviceId (for deploy guardrails, performance, profile, log, metric, or telemetry), incidentId/alertId/monitorIds, or insightId.";

/// The most monitors a watch names (`MAX_EXTERNAL_WATCH_MONITOR_IDS`).
const MAX_EXTERNAL_WATCH_MONITOR_IDS: usize = 20;
/// The most telemetry names a watch waits for (`MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES`).
const MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES: usize = 50;
/// The longest name a watch keeps (`MAX_EXTERNAL_WATCH_TEXT_LENGTH`).
const MAX_EXTERNAL_WATCH_TEXT_LENGTH: usize = 250;
/// The longest title (`MAX_EXTERNAL_WATCH_TITLE_LENGTH`).
const MAX_EXTERNAL_WATCH_TITLE_LENGTH: usize = 100;
/// The longest description (`MAX_EXTERNAL_WATCH_DESCRIPTION_LENGTH`).
const MAX_EXTERNAL_WATCH_DESCRIPTION_LENGTH: usize = 500;
/// The shortest and longest a deploy's health is watched for, in hours.
const MIN_GUARDRAIL_WATCH_HOURS: f64 = 1.0;
const MAX_GUARDRAIL_WATCH_HOURS: f64 = 168.0;

/// What a watch checks (`ExternalPullRequestCheckType`).
const CHECK_TYPES: [&str; 8] = [
    "Exception",
    "Performance",
    "Recurrence",
    "Telemetry",
    "Profile",
    "LogPattern",
    "MetricHealth",
    "DeployGuardrail",
];
/// What raises the incidents or alerts a recurrence watch counts (`IncidentAlertAiSubjectKind`).
const SUBJECT_KINDS: [&str; 2] = ["incident", "alert"];
/// What a telemetry improvement adds to (`TelemetryFixSignal`).
const TELEMETRY_SIGNALS: [&str; 2] = ["Spans", "Logs"];
/// A log problem (`LogPatternFixKind`).
const LOG_KINDS: [&str; 5] = [
    "ErrorPattern",
    "NoisyPattern",
    "ErrorLogSpike",
    "NoTraceContext",
    "SilentFailures",
];
/// A metric problem (`MetricHealthFixKind`).
const METRIC_KINDS: [&str; 6] = [
    "HighCardinalityAttribute",
    "HighCardinalityName",
    "HistogramBuckets",
    "MissingMetrics",
    "MissingRequestMetrics",
    "MetricDrift",
];

/// `readOptionalEnumValue`: one of `allowed`, in any case, as `allowed` writes it.
fn read_optional_choice(
    raw: &Map<String, Value>,
    key: &str,
    allowed: &[&'static str],
) -> Result<Option<&'static str>, DbError> {
    let Some(value) = read_optional_trimmed_string(raw, key, 64)? else {
        return Ok(None);
    };
    let lowered = value.to_lowercase();
    match allowed
        .iter()
        .copied()
        .find(|choice| choice.to_lowercase() == lowered)
    {
        Some(choice) => Ok(Some(choice)),
        None => Err(bad(format!(
            "Invalid '{key}': \"{value}\". Expected one of: {}.",
            allowed.join(", ")
        ))),
    }
}

/// What a list of names is held to (`readOptionalStringArray`'s options).
struct ListRules {
    max_items: usize,
    max_item_length: usize,
    require_uuid: bool,
}

/// `readOptionalStringArray`: the names `raw` lists at `key`, trimmed, blanks left out, each
/// once; `None` when it lists none.
fn read_optional_string_list(
    raw: &Map<String, Value>,
    key: &str,
    rules: &ListRules,
) -> Result<Option<Vec<String>>, DbError> {
    let items = match raw.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(bad(format!("'{key}' must be an array of strings."))),
    };
    if items.len() > rules.max_items {
        return Err(bad(format!(
            "'{key}' accepts at most {} item(s).",
            rules.max_items
        )));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for item in items {
        let Value::String(text) = item else {
            return Err(bad(format!("Every entry in '{key}' must be a string.")));
        };
        let trimmed = js_trim(text);
        if trimmed.is_empty() {
            continue;
        }
        if utf16_len(trimmed) > rules.max_item_length {
            return Err(bad(format!(
                "Entries in '{key}' must be at most {} characters.",
                rules.max_item_length
            )));
        }
        if rules.require_uuid && !is_uuid(trimmed) {
            return Err(bad(format!("Every entry in '{key}' must be a valid UUID.")));
        }
        let once = if rules.require_uuid {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        };
        if !seen.contains(&once) {
            seen.push(once);
            names.push(trimmed.to_string());
        }
    }
    Ok((!names.is_empty()).then_some(names))
}

/// `readOptionalFiniteNumber`, kept as the number it was written as.
fn read_optional_number(raw: &Map<String, Value>, key: &str) -> Result<Option<Number>, DbError> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::Number(number)) => Ok(Some(number.clone())),
        Some(_) => Err(bad(format!("'{key}' must be a finite number."))),
    }
}

/// `readOptionalBoolean`.
fn read_optional_boolean(raw: &Map<String, Value>, key: &str) -> Result<Option<bool>, DbError> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(bad(format!("'{key}' must be a boolean."))),
    }
}

/// `readOptionalIsoDate`: an ISO 8601 time - a date alone, a time with or without its offset
/// (a time with none is the server's, UTC).
fn read_optional_time(
    raw: &Map<String, Value>,
    key: &str,
) -> Result<Option<DateTime<Utc>>, DbError> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => parse_js_date(js_trim(text))
            .map(Some)
            .ok_or_else(|| bad(format!("'{key}' must be a valid ISO-8601 timestamp."))),
        Some(_) => Err(bad(format!("'{key}' must be an ISO-8601 timestamp."))),
    }
}

/// A registration asked for (`WatchPullRequestInput`).
#[derive(Debug, Clone, Default, PartialEq)]
struct WatchAsked {
    pull_request_url: Option<String>,
    code_repository_id: Option<Uuid>,
    pull_request_number: Option<i64>,
    check_type: Option<&'static str>,
    exception_id: Option<Uuid>,
    exception_fingerprint: Option<String>,
    service_id: Option<Uuid>,
    span_name: Option<String>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    monitor_ids: Option<Vec<String>>,
    subject_kind: Option<&'static str>,
    insight_id: Option<Uuid>,
    telemetry_signals: Option<Vec<&'static str>>,
    telemetry_candidates: Option<Vec<String>>,
    profile_function: Option<String>,
    profile_file_name: Option<String>,
    profile_type: Option<String>,
    log_kind: Option<&'static str>,
    log_pattern: Option<String>,
    log_search_text: Option<String>,
    metric_kind: Option<&'static str>,
    metric_name: Option<String>,
    attribute_key: Option<String>,
    name_pattern: Option<String>,
    bucket_problem: Option<String>,
    target_value: Option<Number>,
    title: Option<String>,
    description: Option<String>,
    head_ref_name: Option<String>,
    base_ref_name: Option<String>,
    merge_commit_sha: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    post_verdict_comment: Option<bool>,
    guardrail_watch_hours: Option<f64>,
    source: Option<String>,
}

/// `parseWatchPullRequestInput`: a registration as asked, each field held to its kind and
/// length, in Node's order.
fn parse_watch_pull_request_input(raw: &Map<String, Value>) -> Result<WatchAsked, DbError> {
    let text = |key: &str, max: usize| read_optional_trimmed_string(raw, key, max);
    let mut asked = WatchAsked {
        pull_request_url: text("pullRequestUrl", MAX_PULL_REQUEST_URL_LENGTH)?,
        code_repository_id: read_optional_uuid(raw, "codeRepositoryId")?,
        pull_request_number: read_optional_pull_request_number(raw)?,
        check_type: read_optional_choice(raw, "checkType", &CHECK_TYPES)?,
        exception_id: read_optional_uuid(raw, "exceptionId")?,
        exception_fingerprint: text("exceptionFingerprint", 500)?,
        service_id: read_optional_uuid(raw, "serviceId")?,
        span_name: text("spanName", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?,
        incident_id: read_optional_uuid(raw, "incidentId")?,
        alert_id: read_optional_uuid(raw, "alertId")?,
        monitor_ids: read_optional_string_list(
            raw,
            "monitorIds",
            &ListRules {
                max_items: MAX_EXTERNAL_WATCH_MONITOR_IDS,
                max_item_length: 64,
                require_uuid: true,
            },
        )?,
        subject_kind: read_optional_choice(raw, "subjectKind", &SUBJECT_KINDS)?,
        insight_id: read_optional_uuid(raw, "insightId")?,
        ..WatchAsked::default()
    };
    let signals = read_optional_string_list(
        raw,
        "telemetrySignals",
        &ListRules {
            max_items: 2,
            max_item_length: 32,
            require_uuid: false,
        },
    )?;
    if let Some(signals) = signals {
        let mut read = Vec::new();
        for signal in signals {
            let lowered = signal.to_lowercase();
            let known = TELEMETRY_SIGNALS
                .iter()
                .find(|known| known.to_lowercase() == lowered)
                .ok_or_else(|| {
                    bad(format!(
                        "Invalid telemetry signal \"{signal}\". Expected Spans or Logs."
                    ))
                })?;
            read.push(*known);
        }
        asked.telemetry_signals = Some(read);
    }
    asked.telemetry_candidates = read_optional_string_list(
        raw,
        "telemetryCandidates",
        &ListRules {
            max_items: MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES,
            max_item_length: 200,
            require_uuid: false,
        },
    )?;
    asked.profile_function = text("profileFunction", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?;
    asked.profile_file_name = text("profileFileName", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?;
    asked.profile_type = text("profileType", 64)?;
    asked.log_kind = read_optional_choice(raw, "logKind", &LOG_KINDS)?;
    asked.log_pattern = text("logPattern", 500)?;
    asked.log_search_text = text("logSearchText", 500)?;
    asked.metric_kind = read_optional_choice(raw, "metricKind", &METRIC_KINDS)?;
    asked.metric_name = text("metricName", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?;
    asked.attribute_key = text("attributeKey", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?;
    asked.name_pattern = text("namePattern", MAX_EXTERNAL_WATCH_TEXT_LENGTH)?;
    asked.bucket_problem = text("bucketProblem", 64)?;
    asked.target_value = read_optional_number(raw, "targetValue")?;
    asked.title = text("title", MAX_EXTERNAL_WATCH_TITLE_LENGTH)?;
    asked.description = text("description", MAX_EXTERNAL_WATCH_DESCRIPTION_LENGTH)?;
    asked.head_ref_name = text("headRefName", 255)?;
    asked.base_ref_name = text("baseRefName", 255)?;
    asked.merge_commit_sha = text("mergeCommitSha", 64)?;
    if asked
        .merge_commit_sha
        .as_deref()
        .is_some_and(|sha| !is_commit_sha(sha))
    {
        return Err(bad(
            "Provide a valid Git commit SHA (7 to 40 hex characters) for mergeCommitSha.",
        ));
    }
    asked.merged_at = read_optional_time(raw, "mergedAt")?;
    asked.post_verdict_comment = read_optional_boolean(raw, "postVerdictComment")?;
    asked.guardrail_watch_hours =
        read_optional_number(raw, "guardrailWatchHours")?.and_then(|hours| hours.as_f64());
    if asked.guardrail_watch_hours.is_some_and(|hours| {
        !(MIN_GUARDRAIL_WATCH_HOURS..=MAX_GUARDRAIL_WATCH_HOURS).contains(&hours)
    }) {
        return Err(bad(format!(
            "Provide a guardrailWatchHours value between {MIN_GUARDRAIL_WATCH_HOURS} and {MAX_GUARDRAIL_WATCH_HOURS}."
        )));
    }
    asked.source = text("source", 100)?;
    Ok(asked)
}

/// What the plan of a watch is made from (`WatchPlanInput`): the registration, with what its
/// targets resolved to.
#[derive(Debug, Clone, Default)]
struct PlanInput {
    check_type: Option<&'static str>,
    exception_id: Option<String>,
    exception_fingerprint: Option<String>,
    service_id: Option<String>,
    span_name: Option<String>,
    incident_id: Option<String>,
    alert_id: Option<String>,
    monitor_ids: Option<Vec<String>>,
    subject_kind: Option<&'static str>,
    insight_id: Option<String>,
    insight_type: Option<String>,
    telemetry_signals: Option<Vec<&'static str>>,
    telemetry_candidates: Option<Vec<String>>,
    profile_function: Option<String>,
    profile_file_name: Option<String>,
    profile_type: Option<String>,
    log_kind: Option<&'static str>,
    log_pattern: Option<String>,
    log_search_text: Option<String>,
    metric_kind: Option<&'static str>,
    metric_name: Option<String>,
    attribute_key: Option<String>,
    name_pattern: Option<String>,
    bucket_problem: Option<String>,
    target_value: Option<Number>,
    post_verdict_comment: bool,
    guardrail_watch_hours: Option<f64>,
    source: Option<String>,
    user_id: Option<String>,
}

/// How a registered pull request is watched (`ResolvedExternalWatchPlan`).
#[derive(Debug, Clone, PartialEq)]
struct WatchPlan {
    /// The check its row is watched with.
    production_check: FixProductionCheck,
    /// `TargetCheck`, or `DeployGuardrail`: its deploy's health.
    mode: &'static str,
    /// `productionBaseline.externalWatch`.
    external_watch: Map<String, Value>,
}

/// `inferMetricKind`.
fn infer_metric_kind(input: &PlanInput) -> Option<&'static str> {
    if input.metric_kind.is_some() {
        return input.metric_kind;
    }
    match (
        input.metric_name.is_some(),
        input.attribute_key.is_some(),
        input.name_pattern.is_some(),
        input.bucket_problem.is_some(),
    ) {
        (true, true, _, _) => Some("HighCardinalityAttribute"),
        (_, _, true, _) => Some("HighCardinalityName"),
        (true, _, _, true) => Some("HistogramBuckets"),
        (true, _, _, _) => Some("MetricDrift"),
        _ => input.service_id.is_some().then_some("MissingMetrics"),
    }
}

/// `inferLogKind`.
fn infer_log_kind(input: &PlanInput) -> &'static str {
    if let Some(kind) = input.log_kind {
        kind
    } else if input.log_pattern.is_some() || input.log_search_text.is_some() {
        "ErrorPattern"
    } else if input.span_name.is_some() {
        "SilentFailures"
    } else {
        "ErrorLogSpike"
    }
}

/// Sets `key` of `watch` to `value`, when there is one (`...(value ? { key: value } : {})`).
fn put(watch: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        watch.insert(key.to_string(), value);
    }
}

fn infer_watch_check_type(input: &PlanInput, has_monitors: bool) -> Option<&'static str> {
    let inferred = if input.exception_id.is_some() || input.exception_fingerprint.is_some() {
        Some("Exception")
    } else if input.profile_function.is_some() {
        Some("Profile")
    } else if input.incident_id.is_some() || input.alert_id.is_some() {
        Some("Recurrence")
    } else if input.metric_kind.is_some()
        || input.metric_name.is_some()
        || input.name_pattern.is_some()
        || input.attribute_key.is_some()
    {
        Some("MetricHealth")
    } else if input.log_kind.is_some()
        || input.log_pattern.is_some()
        || input.log_search_text.is_some()
    {
        Some("LogPattern")
    } else if input.span_name.is_some() {
        Some("Performance")
    } else if input
        .telemetry_signals
        .as_ref()
        .is_some_and(|s| !s.is_empty())
        || input
            .telemetry_candidates
            .as_ref()
            .is_some_and(|c| !c.is_empty())
    {
        Some("Telemetry")
    } else {
        // The check its insight's fixes are watched with - when a registration can name
        // it: Node took any, and a frontend UX or LLM insight's failed the request.
        input
            .insight_type
            .as_deref()
            .and_then(FixProductionCheck::for_insight_type)
            .and_then(|check| CHECK_TYPES.iter().copied().find(|t| *t == check.as_str()))
    };
    inferred.or_else(|| (input.service_id.is_some() || has_monitors).then_some("DeployGuardrail"))
}

fn apply_log_pattern_plan(
    input: &PlanInput,
    watch: &mut Map<String, Value>,
) -> Result<(FixProductionCheck, &'static str), DbError> {
    let log_kind = infer_log_kind(input);
    if input.insight_id.is_none() {
        if matches!(
            log_kind,
            "NoisyPattern" | "NoTraceContext" | "SilentFailures"
        ) && input.service_id.is_none()
        {
            return Err(bad(format!(
                "LogPattern check '{log_kind}' requires serviceId."
            )));
        }
        if matches!(log_kind, "ErrorPattern" | "NoisyPattern")
            && input.log_pattern.is_none()
            && input.log_search_text.is_none()
        {
            return Err(bad(format!(
                "LogPattern check '{log_kind}' requires logPattern or logSearchText."
            )));
        }
        if log_kind == "SilentFailures" && input.span_name.is_none() {
            return Err(bad(
                "LogPattern check 'SilentFailures' requires spanName (operation name).",
            ));
        }
    }
    watch.insert("targetLogKind".to_string(), json!(log_kind));
    put(
        watch,
        "targetLogPattern",
        input.log_pattern.clone().map(Value::from),
    );
    put(
        watch,
        "targetLogSearchText",
        input.log_search_text.clone().map(Value::from),
    );
    put(
        watch,
        "targetSpanName",
        input.span_name.clone().map(Value::from),
    );
    Ok((FixProductionCheck::LogPattern, "TargetCheck"))
}

fn apply_metric_health_plan(
    input: &PlanInput,
    watch: &mut Map<String, Value>,
) -> Result<(FixProductionCheck, &'static str), DbError> {
    let metric_kind = infer_metric_kind(input);
    if input.insight_id.is_none() {
        let Some(kind) = metric_kind else {
            return Err(bad("MetricHealth verification requires metricKind, metricName, namePattern, or serviceId."));
        };
        if kind != "MetricDrift" && input.service_id.is_none() {
            return Err(bad(format!(
                "MetricHealth check '{kind}' requires serviceId."
            )));
        }
        if kind == "HighCardinalityAttribute"
            && (input.metric_name.is_none() || input.attribute_key.is_none())
        {
            return Err(bad("MetricHealth check 'HighCardinalityAttribute' requires metricName and attributeKey."));
        }
        if kind == "HighCardinalityName" && input.name_pattern.is_none() {
            return Err(bad(
                "MetricHealth check 'HighCardinalityName' requires namePattern.",
            ));
        }
        if matches!(kind, "HistogramBuckets" | "MetricDrift") && input.metric_name.is_none() {
            return Err(bad(format!(
                "MetricHealth check '{kind}' requires metricName."
            )));
        }
    }
    put(watch, "targetMetricKind", metric_kind.map(Value::from));
    put(
        watch,
        "targetMetricName",
        input.metric_name.clone().map(Value::from),
    );
    put(
        watch,
        "targetMetricAttributeKey",
        input.attribute_key.clone().map(Value::from),
    );
    put(
        watch,
        "targetMetricNamePattern",
        input.name_pattern.clone().map(Value::from),
    );
    put(
        watch,
        "targetMetricBucketProblem",
        input.bucket_problem.clone().map(Value::from),
    );
    put(
        watch,
        "targetMetricTargetValue",
        input.target_value.clone().map(Value::Number),
    );
    Ok((FixProductionCheck::MetricHealth, "TargetCheck"))
}

/// `resolveExternalWatchPlan`: what a registration is watched for, and how - each check held
/// to what it needs, so a watch that could never be decided is refused when it is registered.
fn resolve_external_watch_plan(
    input: &PlanInput,
    now: DateTime<Utc>,
) -> Result<WatchPlan, DbError> {
    let has_monitors = input
        .monitor_ids
        .as_ref()
        .is_some_and(|ids| !ids.is_empty());
    let chosen = input
        .check_type
        .or_else(|| infer_watch_check_type(input, has_monitors));
    let Some(chosen) = chosen else {
        return Err(bad(NOTHING_TO_VERIFY_MESSAGE));
    };

    let mut watch = Map::new();
    watch.insert("registeredByExternalAgent".to_string(), json!(true));
    watch.insert(
        "postVerdictComment".to_string(),
        json!(input.post_verdict_comment),
    );
    watch.insert("registeredAt".to_string(), json!(to_iso_string(now)));
    put(
        &mut watch,
        "registeredBySource",
        input.source.clone().map(Value::from),
    );
    put(
        &mut watch,
        "registeredByUserId",
        input.user_id.clone().map(Value::from),
    );
    put(
        &mut watch,
        "targetServiceId",
        input.service_id.clone().map(Value::from),
    );
    put(
        &mut watch,
        "targetInsightId",
        input.insight_id.clone().map(Value::from),
    );

    let (check, mode) = match chosen {
        "Exception" => {
            if input.exception_id.is_none()
                && input.exception_fingerprint.is_none()
                && input.insight_id.is_none()
            {
                return Err(bad("Exception verification requires exceptionId, exceptionFingerprint, or an exception insightId."));
            }
            put(
                &mut watch,
                "targetExceptionId",
                input.exception_id.clone().map(Value::from),
            );
            put(
                &mut watch,
                "targetExceptionFingerprint",
                input.exception_fingerprint.clone().map(Value::from),
            );
            (FixProductionCheck::Exception, "TargetCheck")
        }
        "Performance" => {
            if input.service_id.is_none() && input.insight_id.is_none() {
                return Err(bad("Performance verification requires serviceId (with optional spanName) or a performance insightId."));
            }
            put(
                &mut watch,
                "targetSpanName",
                input.span_name.clone().map(Value::from),
            );
            (FixProductionCheck::Performance, "TargetCheck")
        }
        "Recurrence" => {
            if input.incident_id.is_none() && input.alert_id.is_none() && !has_monitors {
                return Err(bad(
                    "Recurrence verification requires incidentId, alertId, or monitorIds.",
                ));
            }
            let subject_kind = input.subject_kind.unwrap_or(if input.alert_id.is_some() {
                "alert"
            } else {
                "incident"
            });
            put(
                &mut watch,
                "targetIncidentId",
                input.incident_id.clone().map(Value::from),
            );
            put(
                &mut watch,
                "targetAlertId",
                input.alert_id.clone().map(Value::from),
            );
            if has_monitors {
                put(
                    &mut watch,
                    "targetMonitorIds",
                    input.monitor_ids.clone().map(Value::from),
                );
            }
            watch.insert("targetSubjectKind".to_string(), json!(subject_kind));
            (FixProductionCheck::Recurrence, "TargetCheck")
        }
        "Telemetry" => {
            let signals: Vec<&str> = match &input.telemetry_signals {
                Some(signals) if !signals.is_empty() => signals.clone(),
                _ => TELEMETRY_SIGNALS.to_vec(),
            };
            watch.insert("targetTelemetrySignals".to_string(), json!(signals));
            if let Some(candidates) = input
                .telemetry_candidates
                .as_ref()
                .filter(|c| !c.is_empty())
            {
                watch.insert("targetTelemetryCandidates".to_string(), json!(candidates));
            }
            (FixProductionCheck::Telemetry, "TargetCheck")
        }
        "Profile" => {
            if (input.service_id.is_none() || input.profile_function.is_none())
                && input.insight_id.is_none()
            {
                return Err(bad("Profile verification requires serviceId and profileFunction (or a profile insightId)."));
            }
            put(
                &mut watch,
                "targetFunctionName",
                input.profile_function.clone().map(Value::from),
            );
            put(
                &mut watch,
                "targetFileName",
                input.profile_file_name.clone().map(Value::from),
            );
            put(
                &mut watch,
                "targetProfileType",
                input.profile_type.clone().map(Value::from),
            );
            (FixProductionCheck::Profile, "TargetCheck")
        }
        "LogPattern" => apply_log_pattern_plan(input, &mut watch)?,
        "MetricHealth" => apply_metric_health_plan(input, &mut watch)?,
        _ => {
            // DeployGuardrail: kept under the telemetry check, which its mode sends to the
            // side-effect guard.
            if input.service_id.is_none() && !has_monitors {
                return Err(bad(
                    "DeployGuardrail verification requires serviceId or monitorIds.",
                ));
            }
            if has_monitors {
                put(
                    &mut watch,
                    "targetMonitorIds",
                    input.monitor_ids.clone().map(Value::from),
                );
            }
            put(
                &mut watch,
                "guardrailWatchHours",
                input
                    .guardrail_watch_hours
                    .map(|hours| json!(hours.round() as i64)),
            );
            (FixProductionCheck::Telemetry, "DeployGuardrail")
        }
    };
    watch.insert("mode".to_string(), json!(mode));
    watch.insert("productionCheck".to_string(), json!(check.as_str()));
    Ok(WatchPlan {
        production_check: check,
        mode,
        external_watch: watch,
    })
}

/// `buildPullRequestUrlForRepository`: the page of `repository`'s pull request `number`, on
/// GitHub, GitLab, Forgejo or Gitea.
fn build_pull_request_url_for_repository(repository: &Repository, number: i64) -> Option<String> {
    let page = repository_page_address(
        repository.repository_url.as_deref(),
        repository.repository_hosted_at.as_deref(),
        repository.organization_name.as_deref(),
        repository.repository_name.as_deref(),
    );
    let page = js_trim(&page).trim_end_matches('/');
    let page = match page.len().checked_sub(4) {
        Some(cut)
            if page
                .get(cut..)
                .is_some_and(|end| end.eq_ignore_ascii_case(".git")) =>
        {
            &page[..cut]
        }
        _ => page,
    };
    if page.is_empty() {
        return None;
    }
    match repository.provider() {
        CodeRepositoryType::GitHub => Some(format!("{page}/pull/{number}")),
        CodeRepositoryType::GitLab => Some(format!("{page}/-/merge_requests/{number}")),
        CodeRepositoryType::Forgejo => Some(format!("{page}/pulls/{number}")),
        CodeRepositoryType::Git => None,
    }
}

/// What a registration's targets resolved to, read as the caller may read them.
#[derive(Debug, Default)]
struct Targets {
    exception_id: Option<String>,
    exception_fingerprint: Option<String>,
    service_id: Option<String>,
    insight_type: Option<String>,
    incident_ids: Vec<String>,
    alert_ids: Vec<String>,
}

/// The first row of `table_name` `query` finds, as `props` may read it.
async fn find_first(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    table_name: &str,
    query: Map<String, Value>,
    columns: &[&str],
    narrowed_by: Vec<ScopePredicate>,
) -> Result<Option<PgRow>, DbError> {
    let mut find = FindBy::new(query, props.clone());
    find.select = Some(select_of(columns));
    find.limit = 1;
    find.narrowed_by = narrowed_by;
    let found = state.db.find_with(table(table_name)?, find).await?;
    Ok(found.rows.into_iter().next())
}

fn text_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Step 3 of `watchPullRequest`: every record a registration names, read under the caller's
/// own rights in the project - what it resolves to fills in what was not named.
async fn resolve_targets(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    asked: &WatchAsked,
) -> Result<Targets, DbError> {
    let in_project = |pairs: &[(&str, Value)]| -> Map<String, Value> {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        for (key, value) in pairs {
            query.insert((*key).to_string(), value.clone());
        }
        query
    };
    let not_found = |what: &str| {
        DbError::NotFound(format!(
            "{what} not found in this project, or you do not have access to it."
        ))
    };
    let mut targets = Targets {
        exception_id: asked.exception_id.map(|id| id.to_string()),
        exception_fingerprint: asked.exception_fingerprint.clone(),
        service_id: asked.service_id.map(|id| id.to_string()),
        ..Targets::default()
    };

    if asked.exception_id.is_some() || asked.exception_fingerprint.is_some() {
        let by = match (asked.exception_id, &asked.exception_fingerprint) {
            (Some(id), _) => ("_id", json!(id.to_string())),
            (None, fingerprint) => ("fingerprint", json!(fingerprint)),
        };
        let exception = find_first(
            state,
            props,
            "TelemetryException",
            in_project(&[by]),
            &["_id", "projectId", "fingerprint", "primaryEntityId"],
            Vec::new(),
        )
        .await?;
        let Some((exception, id)) =
            exception.and_then(|row| uuid_at(&row, "_id").map(|id| (row, id)))
        else {
            return Err(not_found("Telemetry exception"));
        };
        targets.exception_id = Some(id.to_string());
        targets.exception_fingerprint =
            text_of(&exception, "fingerprint").or_else(|| asked.exception_fingerprint.clone());
        if targets.service_id.is_none() {
            targets.service_id = uuid_at(&exception, "primaryEntityId").map(|id| id.to_string());
        }
    }

    if let Some(service_id) = asked.service_id {
        let service = find_first(
            state,
            props,
            "Service",
            in_project(&[("_id", json!(service_id.to_string()))]),
            &["_id", "name"],
            Vec::new(),
        )
        .await?;
        if service.and_then(|row| uuid_at(&row, "_id")).is_none() {
            return Err(not_found("Service"));
        }
    }

    if let Some(incident_id) = asked.incident_id {
        let incident = find_first(
            state,
            props,
            "Incident",
            in_project(&[("_id", json!(incident_id.to_string()))]),
            &["_id"],
            Vec::new(),
        )
        .await?;
        let id = incident
            .and_then(|row| uuid_at(&row, "_id"))
            .ok_or_else(|| not_found("Incident"))?;
        targets.incident_ids.push(id.to_string());
    }

    if let Some(alert_id) = asked.alert_id {
        let alert = find_first(
            state,
            props,
            "Alert",
            in_project(&[("_id", json!(alert_id.to_string()))]),
            &["_id"],
            Vec::new(),
        )
        .await?;
        let id = alert
            .and_then(|row| uuid_at(&row, "_id"))
            .ok_or_else(|| not_found("Alert"))?;
        targets.alert_ids.push(id.to_string());
    }

    if let Some(monitor_ids) = asked.monitor_ids.as_ref().filter(|ids| !ids.is_empty()) {
        let ids: Vec<Uuid> = monitor_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let mut find = FindBy::new(in_project(&[("_id", ids_query(&ids))]), props.clone());
        find.select = Some(select_of(&["_id"]));
        find.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = state.db.find_with(table("Monitor")?, find).await?;
        if found.rows.len() != monitor_ids.len() {
            return Err(DbError::NotFound("One or more monitors were not found in this project, or you do not have access to them.".to_string()));
        }
    }

    if let Some(insight_id) = asked.insight_id {
        // Besides the insight's own permissions, the AI runs that triaged or fixed it are read
        // only by whoever may read them (`AIRunOutputReadFilter.applyToRunKey`).
        let reader = AiRunReader::of(props);
        let narrowing = if reader.reads_every_run {
            Vec::new()
        } else {
            ["triageAiRunId", "fixAiRunId"]
                .into_iter()
                .map(|column| {
                    ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                        column: column.to_string(),
                        reader: reader.clone(),
                    })
                })
                .collect()
        };
        let insight = find_first(
            state,
            props,
            "AIInsight",
            in_project(&[("_id", json!(insight_id.to_string()))]),
            &[
                "_id",
                "insightType",
                "telemetryServiceId",
                "telemetryExceptionId",
            ],
            narrowing,
        )
        .await?;
        let Some(insight) = insight.filter(|row| uuid_at(row, "_id").is_some()) else {
            return Err(not_found("AI Insight"));
        };
        targets.insight_type = text_of(&insight, "insightType");
        if targets.service_id.is_none() {
            targets.service_id = uuid_at(&insight, "telemetryServiceId").map(|id| id.to_string());
        }
        if targets.exception_id.is_none() {
            targets.exception_id =
                uuid_at(&insight, "telemetryExceptionId").map(|id| id.to_string());
        }
    }
    Ok(targets)
}

/// The repository's columns its pull requests' state is read by (`CODE_HOST_REPOSITORY_SELECT`).
const HOST_REPOSITORY_SQL: &str = r#"SELECT "_id", "projectId", "repositoryHostedAt",
       "organizationName", "repositoryName", "gitHubAppInstallationId"
FROM "CodeRepository"
WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "Registering a pull request to follow in production failed: {error}"
    ))
}

/// `readHostPullRequestState`: the pull request's state on its host, best effort - one the
/// host does not have is refused; one that could not be read is registered as asked.
async fn read_host_pull_request_state(
    state: &CodeTaskApiState,
    project_id: Uuid,
    repository_id: Uuid,
    number: i64,
) -> Result<Option<LinkedPullRequestState>, DbError> {
    let Some(reader) = state.linked_pull_requests.as_ref() else {
        return Ok(None);
    };
    let Some(row) = sqlx::query(HOST_REPOSITORY_SQL)
        .bind(repository_id)
        .bind(project_id)
        .fetch_optional(state.pool())
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let repository = LinkedRepository {
        id: repository_id,
        project_id,
        kind: CodeRepositoryType::read(text("repositoryHostedAt").as_deref()),
        organization_name: text("organizationName"),
        repository_name: text("repositoryName"),
        github_app_installation_id: text("gitHubAppInstallationId"),
    };
    match reader.read_state(&repository, number).await {
        Ok(read) => Ok(Some(read)),
        Err(LinkedPullRequestReadProblem::NotFound) => Err(DbError::NotFound(format!(
            "Pull request #{number} was not found on the code host, or this repository's connection cannot access it."
        ))),
        Err(problem) => {
            tracing::debug!(
                %repository_id,
                number,
                ?problem,
                "ExternalPullRequestWatch: could not read the pull request's state from its host; registering it as asked"
            );
            Ok(None)
        }
    }
}

/// A pull request already followed, as the server reads it.
struct Existing {
    id: Uuid,
    pull_request_url: Option<String>,
    pull_request_state: Option<String>,
    merge_commit_sha: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    production_status: Option<String>,
    production_summary: Option<String>,
    production_baseline: Option<Value>,
    carried_incident_ids: Vec<String>,
    carried_alert_ids: Vec<String>,
}

const EXISTING_SQL: &str = r#"SELECT "_id", "pullRequestUrl", "pullRequestState", "mergeCommitSha",
       "mergedAt", "productionStatus", "productionSummary", "productionBaseline",
       "carriedIncidentIds", "carriedAlertIds"
FROM "AIAgentTaskPullRequest"
WHERE "projectId" = $1 AND "codeRepositoryId" = $2 AND "pullRequestNumber" = $3
  AND "deletedAt" IS NULL
ORDER BY "createdAt" DESC, "_id" ASC
LIMIT 1"#;

/// The ids a list column holds, each a lower-case UUID, once (`CarriedRecords.ofRow`).
fn carried_ids(value: Option<Value>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in value
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| js_trim(id).to_lowercase())
        .filter(|id| is_uuid(id))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// `lists`, each id once, in the order first named (`CarriedRecords.merge`).
fn merged(lists: &[&[String]]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in lists.iter().flat_map(|list| list.iter()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

async fn read_existing(
    state: &CodeTaskApiState,
    project_id: Uuid,
    repository_id: Uuid,
    number: i64,
) -> Result<Option<Existing>, DbError> {
    let Some(row) = sqlx::query(EXISTING_SQL)
        .bind(project_id)
        .bind(repository_id)
        .bind(number)
        .fetch_optional(state.pool())
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    let text = |column: &str| -> Result<Option<String>, DbError> {
        Ok(row
            .try_get::<Option<String>, _>(column)
            .map_err(failed)?
            .filter(|text| !text.is_empty()))
    };
    Ok(Some(Existing {
        id: row.try_get("_id").map_err(failed)?,
        pull_request_url: text("pullRequestUrl")?,
        pull_request_state: text("pullRequestState")?,
        merge_commit_sha: text("mergeCommitSha")?,
        merged_at: row.try_get("mergedAt").map_err(failed)?,
        production_status: text("productionStatus")?,
        production_summary: text("productionSummary")?,
        production_baseline: row.try_get("productionBaseline").map_err(failed)?,
        carried_incident_ids: carried_ids(row.try_get("carriedIncidentIds").map_err(failed)?),
        carried_alert_ids: carried_ids(row.try_get("carriedAlertIds").map_err(failed)?),
    }))
}

/// A value a row's column is set to.
enum Column {
    Text(String),
    Json(Value),
    At(DateTime<Utc>),
}

/// Sets `columns` on the row `id`, as the server.
async fn update_row(
    state: &CodeTaskApiState,
    id: Uuid,
    columns: Vec<(&'static str, Column)>,
) -> Result<(), DbError> {
    let sets: Vec<String> = columns
        .iter()
        .enumerate()
        .map(|(index, (column, _))| format!("\"{column}\" = ${}", index + 2))
        .collect();
    let sql = format!(
        "UPDATE \"AIAgentTaskPullRequest\" SET {}, \"version\" = \"version\" + 1, \"updatedAt\" = now() WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        sets.join(", ")
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(id);
    for (_, value) in columns {
        query = match value {
            Column::Text(text) => query.bind(text),
            Column::Json(json) => query.bind(json),
            Column::At(at) => query.bind(at),
        };
    }
    query.execute(state.pool()).await.map_err(failed)?;
    Ok(())
}

const INSERT_SQL: &str = r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId",
       "codeRepositoryId", "pullRequestNumber", "title", "pullRequestState", "productionCheck",
       "productionBaseline", "pullRequestUrl", "description", "headRefName", "baseRefName",
       "repoOrganizationName", "repoName", "carriedIncidentIds", "carriedAlertIds",
       "createdByUserId", "mergedAt", "mergeCommitSha", "productionStatus",
       "productionStatusAt", "productionSummary", "nextSyncAt", "createdByActorType",
       "createdByActorId")
VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
        $19, $20, $21, $22, $23, $24, $25)"#;

/// `ExternalPullRequestWatch.watchPullRequest`: registers the pull request `raw` names in
/// `project_id` - or updates its registration - to be followed through its merge and deploy to
/// a production verdict, as `props` may.
pub(crate) async fn watch_pull_request(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    raw: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let asked = parse_watch_pull_request_input(raw)?;
    let reference = parse_external_pull_request_reference(
        asked.pull_request_url.as_deref(),
        asked.code_repository_id,
        asked.pull_request_number,
    )?;
    let number = reference.number();

    // 1. The repository, among those the caller may read; 2. they may ask AI in it.
    let access = state.access(props, project_id);
    let repository = resolve_readable_repository(&access, &reference).await?;
    if !access.can_ask(repository.id).await? {
        return Err(DbError::NotAuthorized(
            EXTERNAL_REPO_WRITE_REFUSED_MESSAGE.to_string(),
        ));
    }

    // 3. What it names, as the caller may read it; 4. what it is watched for.
    let targets = resolve_targets(state, props, project_id, &asked).await?;
    let plan = resolve_external_watch_plan(
        &PlanInput {
            check_type: asked.check_type,
            exception_id: targets.exception_id.clone(),
            exception_fingerprint: targets.exception_fingerprint.clone(),
            service_id: targets.service_id.clone(),
            span_name: asked.span_name.clone(),
            incident_id: asked.incident_id.map(|id| id.to_string()),
            alert_id: asked.alert_id.map(|id| id.to_string()),
            monitor_ids: asked.monitor_ids.clone(),
            subject_kind: asked.subject_kind,
            insight_id: asked.insight_id.map(|id| id.to_string()),
            insight_type: targets.insight_type.clone(),
            telemetry_signals: asked.telemetry_signals.clone(),
            telemetry_candidates: asked.telemetry_candidates.clone(),
            profile_function: asked.profile_function.clone(),
            profile_file_name: asked.profile_file_name.clone(),
            profile_type: asked.profile_type.clone(),
            log_kind: asked.log_kind,
            log_pattern: asked.log_pattern.clone(),
            log_search_text: asked.log_search_text.clone(),
            metric_kind: asked.metric_kind,
            metric_name: asked.metric_name.clone(),
            attribute_key: asked.attribute_key.clone(),
            name_pattern: asked.name_pattern.clone(),
            bucket_problem: asked.bucket_problem.clone(),
            target_value: asked.target_value.clone(),
            post_verdict_comment: asked.post_verdict_comment != Some(false),
            guardrail_watch_hours: asked.guardrail_watch_hours,
            source: asked.source.clone(),
            user_id: props.user_id.clone(),
        },
        now,
    )?;

    // 5. Its state on its host, best effort.
    let host = read_host_pull_request_state(state, project_id, repository.id, number).await?;
    let host_state = host.as_ref().map(|host| host.state);
    if host_state == Some(PullRequestState::Closed) {
        return Err(bad(CLOSED_MESSAGE));
    }
    let merged_now =
        host_state == Some(PullRequestState::Merged) || asked.merge_commit_sha.is_some();
    let merge_commit_sha = host
        .as_ref()
        .and_then(|host| host.merge_commit_sha.clone())
        .or_else(|| asked.merge_commit_sha.clone());
    let merged_at = host
        .as_ref()
        .and_then(|host| host.merged_at)
        .or(asked.merged_at)
        .or(merged_now.then_some(now));
    let canonical_url = match &reference {
        PullRequestReference::Url { link, .. } => Some(link.url.clone()),
        PullRequestReference::Repository { .. } => {
            build_pull_request_url_for_repository(&repository, number)
        }
    };
    let default_title = pull_request_link_name(
        non_empty(repository.organization_name.as_deref()).unwrap_or("repo"),
        non_empty(repository.repository_name.as_deref())
            .or_else(|| non_empty(repository.name.as_deref()))
            .unwrap_or("pr"),
        number,
    );
    let title = utf16_prefix(
        asked.title.as_deref().unwrap_or(&default_title),
        MAX_EXTERNAL_WATCH_TITLE_LENGTH,
    )
    .to_string();
    let carried_incidents = merged(&[&targets.incident_ids]);
    let carried_alerts = merged(&[&targets.alert_ids]);

    let write_ctx = WatchRowWriteContext {
        project_id,
        repository: &repository,
        number,
        asked: &asked,
        plan: &plan,
        host_state,
        merged_now,
        merge_commit_sha,
        merged_at,
        canonical_url,
        title,
        carried_incidents,
        carried_alerts,
        now,
    };

    // 6. The same pull request registered again updates its row.
    if let Some(existing) = read_existing(state, project_id, repository.id, number).await? {
        return update_existing_external_watch(state, props, existing, write_ctx).await;
    }

    // A new row: an open one is read by the next sync at once.
    insert_new_external_watch(state, props, write_ctx).await
}

struct WatchRowWriteContext<'a> {
    project_id: Uuid,
    repository: &'a Repository,
    number: i64,
    asked: &'a WatchAsked,
    plan: &'a WatchPlan,
    host_state: Option<PullRequestState>,
    merged_now: bool,
    merge_commit_sha: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    canonical_url: Option<String>,
    title: String,
    carried_incidents: Vec<String>,
    carried_alerts: Vec<String>,
    now: DateTime<Utc>,
}

async fn update_existing_external_watch(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    existing: Existing,
    ctx: WatchRowWriteContext<'_>,
) -> Result<Value, DbError> {
    // Never a row carrying a private incident or alert hidden from the caller.
    if !props.is_root && !props.is_master_admin {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(existing.id.to_string()));
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        let visible = state
            .db
            .find_by(
                table("AIAgentTaskPullRequest")?,
                query,
                Some(&select_of(&["_id"])),
                None,
                0,
                1,
                props,
                false,
            )
            .await?;
        if visible.rows.is_empty() {
            return Err(DbError::NotFound(EXTERNAL_PR_NOT_FOUND_MESSAGE.to_string()));
        }
    }
    let existing_state = existing.pull_request_state.as_deref();
    if existing_state == Some(PullRequestState::Closed.as_str())
        && ctx.host_state != Some(PullRequestState::Open)
        && !ctx.merged_now
    {
        return Err(bad(CLOSED_MESSAGE));
    }
    let mut baseline = existing
        .production_baseline
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    baseline.insert(
        "externalWatch".to_string(),
        Value::Object(ctx.plan.external_watch.clone()),
    );
    let incidents = merged(&[&existing.carried_incident_ids, &ctx.carried_incidents]);
    let alerts = merged(&[&existing.carried_alert_ids, &ctx.carried_alerts]);
    let final_merged = existing_state == Some(PullRequestState::Merged.as_str()) || ctx.merged_now;

    let mut columns: Vec<(&'static str, Column)> = vec![
        (
            "productionCheck",
            Column::Text(ctx.plan.production_check.as_str().to_string()),
        ),
        ("productionBaseline", Column::Json(Value::Object(baseline))),
    ];
    if let Some(url) = ctx
        .canonical_url
        .clone()
        .filter(|_| existing.pull_request_url.is_none())
    {
        columns.push(("pullRequestUrl", Column::Text(url)));
    }
    if ctx.asked.title.is_some() {
        columns.push(("title", Column::Text(ctx.title.clone())));
    }
    for (column, value) in [
        ("description", &ctx.asked.description),
        ("headRefName", &ctx.asked.head_ref_name),
        ("baseRefName", &ctx.asked.base_ref_name),
    ] {
        if let Some(value) = value {
            columns.push((column, Column::Text(value.clone())));
        }
    }
    if !incidents.is_empty() {
        columns.push(("carriedIncidentIds", Column::Json(json!(incidents))));
    }
    if !alerts.is_empty() {
        columns.push(("carriedAlertIds", Column::Json(json!(alerts))));
    }

    let mut status = existing.production_status.clone();
    let mut summary = existing.production_summary.clone();
    let mut result_merged_at = existing.merged_at;
    let mut result_sha = existing.merge_commit_sha.clone();
    if final_merged {
        columns.push((
            "pullRequestState",
            Column::Text(PullRequestState::Merged.as_str().to_string()),
        ));
        result_sha = existing.merge_commit_sha.clone().or(ctx.merge_commit_sha);
        result_merged_at = Some(existing.merged_at.or(ctx.merged_at).unwrap_or(ctx.now));
        if existing.production_status.is_none() {
            let fields = fields_when_merged(
                result_sha.as_deref(),
                result_merged_at,
                Some(ctx.plan.production_check),
                ctx.now,
            );
            columns.push(("mergedAt", Column::At(fields.merged_at)));
            if let Some(sha) = &fields.merge_commit_sha {
                columns.push(("mergeCommitSha", Column::Text(sha.clone())));
            }
            if let Some(start) = &fields.production {
                columns.push((
                    "productionStatus",
                    Column::Text(start.status.as_str().to_string()),
                ));
                columns.push(("productionStatusAt", Column::At(start.status_at)));
                columns.push(("productionSummary", Column::Text(start.summary.to_string())));
                status = Some(start.status.as_str().to_string());
                summary = Some(start.summary.to_string());
            }
            result_merged_at = Some(fields.merged_at);
            result_sha = fields.merge_commit_sha.or(result_sha);
        } else {
            if let Some(sha) = result_sha
                .clone()
                .filter(|_| existing.merge_commit_sha.is_none())
            {
                columns.push(("mergeCommitSha", Column::Text(sha)));
            }
            if let Some(at) = result_merged_at.filter(|_| existing.merged_at.is_none()) {
                columns.push(("mergedAt", Column::At(at)));
            }
        }
    }
    update_row(state, existing.id, columns).await?;

    Ok(answer(Answer {
        pull_request_id: existing.id,
        repository_id: ctx.repository.id,
        number: ctx.number,
        url: existing.pull_request_url.or(ctx.canonical_url),
        merged: final_merged,
        status,
        plan: ctx.plan,
        already_registered: true,
        summary,
        merged_at: result_merged_at,
        merge_commit_sha: result_sha,
    }))
}

async fn insert_new_external_watch(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    ctx: WatchRowWriteContext<'_>,
) -> Result<Value, DbError> {
    let id = Uuid::new_v4();
    let fields = ctx.merged_now.then(|| {
        fields_when_merged(
            ctx.merge_commit_sha.as_deref(),
            ctx.merged_at,
            Some(ctx.plan.production_check),
            ctx.now,
        )
    });
    let start = fields
        .as_ref()
        .and_then(|fields| fields.production.as_ref());
    let state_text = if ctx.merged_now {
        PullRequestState::Merged
    } else {
        PullRequestState::Open
    };
    let creator = props.record_actor();
    sqlx::query(INSERT_SQL)
        .bind(id)
        .bind(ctx.project_id)
        .bind(ctx.repository.id)
        .bind(ctx.number)
        .bind(ctx.title)
        .bind(state_text.as_str())
        .bind(ctx.plan.production_check.as_str())
        .bind(json!({ "externalWatch": ctx.plan.external_watch }))
        .bind(ctx.canonical_url.as_deref())
        .bind(ctx.asked.description.as_deref())
        .bind(ctx.asked.head_ref_name.as_deref())
        .bind(ctx.asked.base_ref_name.as_deref())
        .bind(non_empty(ctx.repository.organization_name.as_deref()))
        .bind(non_empty(ctx.repository.repository_name.as_deref()))
        .bind((!ctx.carried_incidents.is_empty()).then(|| json!(ctx.carried_incidents)))
        .bind((!ctx.carried_alerts.is_empty()).then(|| json!(ctx.carried_alerts)))
        .bind(
            props
                .user_id
                .as_deref()
                .and_then(|user| Uuid::parse_str(user).ok()),
        )
        .bind(fields.as_ref().map(|fields| fields.merged_at))
        .bind(
            fields
                .as_ref()
                .and_then(|fields| fields.merge_commit_sha.clone()),
        )
        .bind(start.map(|start| start.status.as_str()))
        .bind(start.map(|start| start.status_at))
        .bind(start.map(|start| start.summary))
        .bind((!ctx.merged_now).then_some(ctx.now))
        .bind(creator.as_ref().map(|creator| creator.kind.as_str()))
        .bind(creator.and_then(|creator| Uuid::parse_str(&creator.actor_id?).ok()))
        .execute(state.pool())
        .await
        .map_err(failed)?;

    Ok(answer(Answer {
        pull_request_id: id,
        repository_id: ctx.repository.id,
        number: ctx.number,
        url: ctx.canonical_url,
        merged: ctx.merged_now,
        status: start.map(|start| start.status.as_str().to_string()),
        plan: ctx.plan,
        already_registered: false,
        summary: start.map(|start| start.summary.to_string()),
        merged_at: fields.as_ref().map(|fields| fields.merged_at),
        merge_commit_sha: fields.and_then(|fields| fields.merge_commit_sha),
    }))
}

/// What a registration answers (`WatchPullRequestResult`).
struct Answer<'a> {
    pull_request_id: Uuid,
    repository_id: Uuid,
    number: i64,
    url: Option<String>,
    merged: bool,
    status: Option<String>,
    plan: &'a WatchPlan,
    already_registered: bool,
    summary: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    merge_commit_sha: Option<String>,
}

fn answer(answer: Answer<'_>) -> Value {
    let mut json = Map::new();
    json.insert(
        "pullRequestId".to_string(),
        json!(answer.pull_request_id.to_string()),
    );
    json.insert(
        "codeRepositoryId".to_string(),
        json!(answer.repository_id.to_string()),
    );
    json.insert("pullRequestNumber".to_string(), json!(answer.number));
    if let Some(url) = answer.url {
        json.insert("pullRequestUrl".to_string(), json!(url));
    }
    let state = if answer.merged {
        PullRequestState::Merged
    } else {
        PullRequestState::Open
    };
    json.insert("pullRequestState".to_string(), json!(state.as_str()));
    json.insert(
        "status".to_string(),
        json!(verdict_status(FixProductionStatus::from_database_value(
            answer.status.as_deref()
        ))),
    );
    if let Some(status) = &answer.status {
        json.insert("productionStatus".to_string(), json!(status));
    }
    json.insert(
        "productionCheck".to_string(),
        json!(answer.plan.production_check.as_str()),
    );
    json.insert("watchMode".to_string(), json!(answer.plan.mode));
    json.insert(
        "postVerdictComment".to_string(),
        answer
            .plan
            .external_watch
            .get("postVerdictComment")
            .cloned()
            .unwrap_or(Value::Bool(true)),
    );
    json.insert(
        "alreadyRegistered".to_string(),
        json!(answer.already_registered),
    );
    if let Some(summary) = answer.summary {
        json.insert("productionSummary".to_string(), json!(summary));
    }
    if let Some(at) = answer.merged_at {
        json.insert("mergedAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(sha) = answer.merge_commit_sha {
        json.insert("mergeCommitSha".to_string(), json!(sha));
    }
    Value::Object(json)
}

#[cfg(test)]
#[path = "register_tests.rs"]
mod register_tests;

#[cfg(test)]
mod tests {
    //! Node's `ExternalPullRequestWatch.test.ts`: the plans and the input's caps.
    use super::*;

    type TestResult = Result<(), String>;

    const SERVICE_ID: &str = "11111111-1111-4111-8111-111111111111";
    const EXCEPTION_ID: &str = "22222222-2222-4222-8222-222222222222";
    const INCIDENT_ID: &str = "33333333-3333-4333-8333-333333333333";
    const ALERT_ID: &str = "44444444-4444-4444-8444-444444444444";
    const MONITOR_ID: &str = "55555555-5555-4555-8555-555555555555";
    const INSIGHT_ID: &str = "66666666-6666-4666-8666-666666666666";

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-07T12:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn input() -> PlanInput {
        PlanInput {
            post_verdict_comment: true,
            ..PlanInput::default()
        }
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    fn plan(input: PlanInput) -> Result<WatchPlan, String> {
        resolve_external_watch_plan(&input, now()).map_err(|error| error.to_string())
    }

    fn refusal(result: Result<impl std::fmt::Debug, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused as bad data: {other:?}"),
        }
    }

    fn raw(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn every_target_is_watched_with_its_check_and_mode() -> TestResult {
        let exception = plan(PlanInput {
            exception_id: some(EXCEPTION_ID),
            exception_fingerprint: some("fp-null-ref"),
            ..input()
        })?;
        assert_eq!(exception.production_check, FixProductionCheck::Exception);
        assert_eq!(exception.mode, "TargetCheck");
        assert_eq!(
            exception.external_watch.get("targetExceptionId"),
            Some(&json!(EXCEPTION_ID))
        );
        assert_eq!(
            Value::Object(exception.external_watch),
            json!({
                "registeredByExternalAgent": true,
                "postVerdictComment": true,
                "registeredAt": "2026-12-07T12:00:00.000Z",
                "targetExceptionId": EXCEPTION_ID,
                "targetExceptionFingerprint": "fp-null-ref",
                "mode": "TargetCheck",
                "productionCheck": "Exception",
            })
        );

        let performance = plan(PlanInput {
            service_id: some(SERVICE_ID),
            span_name: some("POST /checkout"),
            ..input()
        })?;
        assert_eq!(
            performance.production_check,
            FixProductionCheck::Performance
        );
        assert_eq!(
            performance.external_watch.get("targetSpanName"),
            Some(&json!("POST /checkout"))
        );

        let incident = plan(PlanInput {
            incident_id: some(INCIDENT_ID),
            ..input()
        })?;
        assert_eq!(incident.production_check, FixProductionCheck::Recurrence);
        assert_eq!(
            incident.external_watch.get("targetIncidentId"),
            Some(&json!(INCIDENT_ID))
        );
        assert_eq!(
            incident.external_watch.get("targetSubjectKind"),
            Some(&json!("incident"))
        );
        let alert = plan(PlanInput {
            alert_id: some(ALERT_ID),
            post_verdict_comment: false,
            ..PlanInput::default()
        })?;
        assert_eq!(alert.production_check, FixProductionCheck::Recurrence);
        assert_eq!(
            alert.external_watch.get("targetSubjectKind"),
            Some(&json!("alert"))
        );
        assert_eq!(
            alert.external_watch.get("postVerdictComment"),
            Some(&json!(false))
        );

        let telemetry = plan(PlanInput {
            service_id: some(SERVICE_ID),
            telemetry_signals: Some(vec!["Spans"]),
            telemetry_candidates: Some(vec!["checkout.charge".to_string()]),
            ..input()
        })?;
        assert_eq!(telemetry.production_check, FixProductionCheck::Telemetry);
        assert_eq!(telemetry.mode, "TargetCheck");
        assert_eq!(
            telemetry.external_watch.get("targetTelemetryCandidates"),
            Some(&json!(["checkout.charge"]))
        );
        // Both signals when none is named.
        let both = plan(PlanInput {
            check_type: Some("Telemetry"),
            ..input()
        })?;
        assert_eq!(
            both.external_watch.get("targetTelemetrySignals"),
            Some(&json!(["Spans", "Logs"]))
        );

        let profile = plan(PlanInput {
            service_id: some(SERVICE_ID),
            profile_function: some("renderInvoice"),
            profile_file_name: some("src/invoice.ts"),
            profile_type: some("cpu"),
            ..input()
        })?;
        assert_eq!(profile.production_check, FixProductionCheck::Profile);
        assert_eq!(
            profile.external_watch.get("targetFunctionName"),
            Some(&json!("renderInvoice"))
        );

        let log = plan(PlanInput {
            service_id: some(SERVICE_ID),
            log_pattern: some("connection pool exhausted"),
            ..input()
        })?;
        assert_eq!(log.production_check, FixProductionCheck::LogPattern);
        assert_eq!(
            log.external_watch.get("targetLogKind"),
            Some(&json!("ErrorPattern"))
        );

        let metric = plan(PlanInput {
            service_id: some(SERVICE_ID),
            metric_name: some("http.server.duration"),
            attribute_key: some("user_id"),
            ..input()
        })?;
        assert_eq!(metric.production_check, FixProductionCheck::MetricHealth);
        assert_eq!(
            metric.external_watch.get("targetMetricKind"),
            Some(&json!("HighCardinalityAttribute"))
        );

        let guardrail = plan(PlanInput {
            service_id: some(SERVICE_ID),
            monitor_ids: Some(vec![MONITOR_ID.to_string()]),
            guardrail_watch_hours: Some(6.4),
            ..input()
        })?;
        assert_eq!(guardrail.mode, "DeployGuardrail");
        assert_eq!(guardrail.production_check, FixProductionCheck::Telemetry);
        assert_eq!(
            guardrail.external_watch.get("guardrailWatchHours"),
            Some(&json!(6))
        );
        assert_eq!(
            guardrail.external_watch.get("targetMonitorIds"),
            Some(&json!([MONITOR_ID]))
        );

        let insight = plan(PlanInput {
            insight_id: some(INSIGHT_ID),
            insight_type: some("ProfileHotspot"),
            ..input()
        })?;
        assert_eq!(insight.production_check, FixProductionCheck::Profile);
        assert_eq!(
            insight.external_watch.get("targetInsightId"),
            Some(&json!(INSIGHT_ID))
        );
        Ok(())
    }

    #[test]
    fn an_insight_whose_fixes_no_registration_can_name_is_not_taken_as_one() -> TestResult {
        // Node took the check of a frontend UX or LLM insight, which no case of its plan
        // handles, and failed the request; here it is not taken - its service's deploy is
        // watched, or nothing to verify is named.
        let with_service = plan(PlanInput {
            insight_id: some(INSIGHT_ID),
            insight_type: some("RumFrustrationSpike"),
            service_id: some(SERVICE_ID),
            ..input()
        })?;
        assert_eq!(with_service.mode, "DeployGuardrail");
        assert_eq!(
            refusal(resolve_external_watch_plan(
                &PlanInput {
                    insight_id: some(INSIGHT_ID),
                    insight_type: some("LlmToolLoop"),
                    ..input()
                },
                now(),
            )),
            NOTHING_TO_VERIFY_MESSAGE
        );
        Ok(())
    }

    #[test]
    fn a_registration_naming_nothing_or_too_little_is_refused() {
        assert_eq!(
            refusal(resolve_external_watch_plan(&input(), now())),
            NOTHING_TO_VERIFY_MESSAGE
        );
        for (input, words) in [
            (
                PlanInput {
                    check_type: Some("Profile"),
                    service_id: some(SERVICE_ID),
                    ..input()
                },
                "Profile verification requires serviceId and profileFunction (or a profile insightId).",
            ),
            (
                PlanInput {
                    check_type: Some("Recurrence"),
                    ..input()
                },
                "Recurrence verification requires incidentId, alertId, or monitorIds.",
            ),
            (
                PlanInput {
                    check_type: Some("LogPattern"),
                    log_kind: Some("NoisyPattern"),
                    ..input()
                },
                "LogPattern check 'NoisyPattern' requires serviceId.",
            ),
            (
                PlanInput {
                    check_type: Some("LogPattern"),
                    service_id: some(SERVICE_ID),
                    span_name: some("charge"),
                    log_kind: Some("ErrorPattern"),
                    ..input()
                },
                "LogPattern check 'ErrorPattern' requires logPattern or logSearchText.",
            ),
            (
                PlanInput {
                    check_type: Some("MetricHealth"),
                    metric_name: some("http.server.duration"),
                    attribute_key: some("user_id"),
                    ..input()
                },
                "MetricHealth check 'HighCardinalityAttribute' requires serviceId.",
            ),
            (
                PlanInput {
                    check_type: Some("MetricHealth"),
                    ..input()
                },
                "MetricHealth verification requires metricKind, metricName, namePattern, or serviceId.",
            ),
            (
                PlanInput {
                    check_type: Some("DeployGuardrail"),
                    ..input()
                },
                "DeployGuardrail verification requires serviceId or monitorIds.",
            ),
        ] {
            assert_eq!(refusal(resolve_external_watch_plan(&input, now())), words);
        }
    }

    #[test]
    fn what_a_registration_asks_is_held_to_its_kind_and_caps() {
        let url = "https://github.com/acme/checkout/pull/10";
        let monitors: Vec<String> = (0..=MAX_EXTERNAL_WATCH_MONITOR_IDS)
            .map(|index| format!("55555555-5555-4555-8555-{index:012}"))
            .collect();
        let candidates: Vec<String> = (0..=MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES)
            .map(|index| format!("cand-{index}"))
            .collect();
        for (body, words) in [
            (
                json!({ "pullRequestUrl": url, "mergeCommitSha": "not-a-sha" }),
                "Provide a valid Git commit SHA (7 to 40 hex characters) for mergeCommitSha."
                    .to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "guardrailWatchHours": 500 }),
                "Provide a guardrailWatchHours value between 1 and 168.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "monitorIds": monitors }),
                "'monitorIds' accepts at most 20 item(s).".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "telemetryCandidates": candidates }),
                "'telemetryCandidates' accepts at most 50 item(s).".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "checkType": "Latency" }),
                "Invalid 'checkType': \"Latency\". Expected one of: Exception, Performance, Recurrence, Telemetry, Profile, LogPattern, MetricHealth, DeployGuardrail.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "telemetrySignals": ["Metrics"] }),
                "Invalid telemetry signal \"Metrics\". Expected Spans or Logs.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "monitorIds": ["nope"] }),
                "Every entry in 'monitorIds' must be a valid UUID.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "monitorIds": "nope" }),
                "'monitorIds' must be an array of strings.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "monitorIds": [7] }),
                "Every entry in 'monitorIds' must be a string.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "targetValue": "12" }),
                "'targetValue' must be a finite number.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "postVerdictComment": "no" }),
                "'postVerdictComment' must be a boolean.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "mergedAt": "yesterday" }),
                "'mergedAt' must be a valid ISO-8601 timestamp.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "mergedAt": 1_765_000_000 }),
                "'mergedAt' must be an ISO-8601 timestamp.".to_string(),
            ),
            (
                json!({ "pullRequestUrl": url, "title": "t".repeat(101) }),
                "'title' exceeds maximum length of 100 characters.".to_string(),
            ),
        ] {
            assert_eq!(
                refusal(parse_watch_pull_request_input(&raw(body.clone()))),
                words,
                "{body}"
            );
        }
    }

    #[test]
    fn a_registration_is_read_in_any_case_each_name_once() -> TestResult {
        let asked = parse_watch_pull_request_input(&raw(json!({
            "pullRequestUrl": " https://github.com/acme/checkout/pull/10 ",
            "checkType": "deployguardrail",
            "subjectKind": "ALERT",
            "telemetrySignals": ["logs", " spans "],
            "monitorIds": [MONITOR_ID, MONITOR_ID.to_uppercase(), "  "],
            "telemetryCandidates": ["a", "a", "b"],
            "logKind": "silentfailures",
            "metricKind": "metricdrift",
            "targetValue": 12.5,
            "mergeCommitSha": "ABCDEF1",
            "mergedAt": "2026-12-06T10:00:00+02:00",
            "postVerdictComment": false,
            "guardrailWatchHours": 24,
        })))
        .map_err(|error| error.to_string())?;
        assert_eq!(
            asked.pull_request_url.as_deref(),
            Some("https://github.com/acme/checkout/pull/10")
        );
        assert_eq!(asked.check_type, Some("DeployGuardrail"));
        assert_eq!(asked.subject_kind, Some("alert"));
        assert_eq!(asked.telemetry_signals, Some(vec!["Logs", "Spans"]));
        assert_eq!(asked.monitor_ids, Some(vec![MONITOR_ID.to_string()]));
        assert_eq!(
            asked.telemetry_candidates,
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(asked.log_kind, Some("SilentFailures"));
        assert_eq!(asked.metric_kind, Some("MetricDrift"));
        assert_eq!(
            asked.target_value.and_then(|value| value.as_f64()),
            Some(12.5)
        );
        assert_eq!(asked.merge_commit_sha.as_deref(), Some("ABCDEF1"));
        assert_eq!(
            asked.merged_at.map(to_iso_string).as_deref(),
            Some("2026-12-06T08:00:00.000Z")
        );
        assert_eq!(asked.post_verdict_comment, Some(false));
        assert_eq!(asked.guardrail_watch_hours, Some(24.0));
        Ok(())
    }

    fn repository(hosted_at: &str, url: &str) -> Repository {
        Repository {
            organization_name: Some("acme".to_string()),
            repository_name: Some("checkout".to_string()),
            repository_hosted_at: Some(hosted_at.to_string()),
            repository_url: Some(url.to_string()),
            ..Repository::default()
        }
    }

    #[test]
    fn a_repositorys_pull_request_page_is_built_for_each_kind_of_host() {
        assert_eq!(
            build_pull_request_url_for_repository(&repository("GitHub", ""), 42).as_deref(),
            Some("https://github.com/acme/checkout/pull/42")
        );
        assert_eq!(
            build_pull_request_url_for_repository(
                &repository("GitLab", "https://gitlab.com/acme/checkout.git"),
                42
            )
            .as_deref(),
            Some("https://gitlab.com/acme/checkout/-/merge_requests/42")
        );
        assert_eq!(
            build_pull_request_url_for_repository(
                &repository("Forgejo", "https://codeberg.org/acme/checkout/"),
                42
            )
            .as_deref(),
            Some("https://codeberg.org/acme/checkout/pulls/42")
        );
        assert_eq!(
            build_pull_request_url_for_repository(
                &repository("Git", "https://git.example.com/acme/checkout"),
                42
            ),
            None
        );
    }
}
