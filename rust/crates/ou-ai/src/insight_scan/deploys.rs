//! AI Insights' deploy regression (Node's `DeployRegressionDetector`), the release guardian: a
//! service that got measurably worse right after a recorded deploy or change is flagged on the
//! service, naming the change, before any monitor fires and whether or not anyone declares an
//! incident.
//!
//! Every scan reads the changes recorded between 90 and 30 minutes ago - each one's 30 minutes
//! after it are whole - folds the events of one deploy into one change ([`group_recorded_changes`])
//! and checks the first ten not checked yet: its service's spans, error rate, p99 and exceptions
//! in the 30 minutes on either side of it, and the exception types first seen in the version it
//! shipped, judged as every change is ([`crate::change_impact`]). A change is checked once (the
//! scan's cache keeps it a day); a check that fails is tried again on the next scan. The changes
//! OneUptime made itself (an AI fix, a runbook) are its verifier's to watch, not this one's.
//! Deterministic: no LLM.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::trace_insight::TraceInsightWindow;
use super::traces::ClickHouseTraceReads;
use super::{
    clickhouse_time, DetectorContext, InsightCandidate, InsightDetector, DEPLOY_REGRESSION,
    SEVERITY_HIGH, SEVERITY_MEDIUM,
};
use crate::change_impact::{
    format_duration_ms, format_per_minute, format_rate, ChangeImpact, ChangeImpactVerdict,
    ChangeWindowStats, NewExceptionType,
};
use crate::governance::untrusted_line;
use crate::production_review::repository_profile::read_new_exception_types;
use crate::recent_changes::{
    group_recorded_changes, read_impact, ChangeFields, ChangeTelemetry, RecentChange,
    RecordedChange, IMPACT_WINDOW_MINUTES,
};
use crate::suspect_commits::short_commit_sha;

/// The window on each side of a change (`DEPLOY_REGRESSION_WINDOW_MINUTES`).
pub const DEPLOY_REGRESSION_WINDOW_MINUTES: i64 = IMPACT_WINDOW_MINUTES;
/// How far back, before the window, changes are read (`DEPLOY_REGRESSION_LOOKBACK_MINUTES`).
pub const DEPLOY_REGRESSION_LOOKBACK_MINUTES: i64 = 60;
/// The most changes checked in one scan; the rest wait for the next
/// (`DEPLOY_REGRESSION_MAX_CHECKS_PER_SCAN`).
pub const DEPLOY_REGRESSION_MAX_CHECKS_PER_SCAN: usize = 10;
/// The most change events read in one scan (`DEPLOY_REGRESSION_MAX_CHANGES_READ`).
pub const DEPLOY_REGRESSION_MAX_CHANGES_READ: u32 = 200;
/// An error rate after the change this high is High (`DEPLOY_REGRESSION_HIGH_ERROR_RATE`).
pub const DEPLOY_REGRESSION_HIGH_ERROR_RATE: f64 = 0.1;
/// The cache's marker of a change already checked, kept past its lookback
/// (`DEPLOY_REGRESSION_CHECKED_NAMESPACE`, `DEPLOY_REGRESSION_CHECKED_TTL_IN_SECONDS`).
pub const DEPLOY_REGRESSION_CHECKED_NAMESPACE: &str = "deploy-regression-checked";
pub const DEPLOY_REGRESSION_CHECKED_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// The changes OneUptime made itself, which the remediation verifier watches
/// (`ChangeEventSource.OneUptimeAi`, `ChangeEventSource.Runbook`).
const OWN_CHANGE_SOURCES: [&str; 2] = ["oneuptime-ai", "runbook"];
/// The longest text from a change an insight quotes (`MAX_QUOTED_TEXT_LENGTH`).
const MAX_QUOTED_TEXT_LENGTH: usize = 120;
/// How long a read of a window may take (`INTERACTIVE_READ_TIME_LIMIT`).
const READ_TIME_LIMIT_SECONDS: u32 = 45;

/// Text a pipeline or a collector sent, as an inline code span (`codeSpan`).
fn code_span(text: &str) -> String {
    format!(
        "`{}`",
        untrusted_line(text, MAX_QUOTED_TEXT_LENGTH).replace('`', "'")
    )
}

/// `buildFingerprint`: one insight per change of one service.
pub fn deploy_regression_fingerprint(service_id: &str, change_id: &str) -> String {
    format!("deploy-regression:{service_id}:{change_id}")
}

/// `selectChanges`: the changes of a service that OneUptime did not make itself, a deploy's
/// events as one change, whose window after them is whole - the oldest first.
pub fn select_changes(changes: &[RecordedChange], now: DateTime<Utc>) -> Vec<RecentChange> {
    let checkable: Vec<RecordedChange> = changes
        .iter()
        .filter(|change| {
            change.service_id.is_some()
                && !OWN_CHANGE_SOURCES
                    .contains(&change.fields.source.as_deref().unwrap_or_default())
        })
        .cloned()
        .collect();
    let mut selected: Vec<RecentChange> = group_recorded_changes(&checkable)
        .into_iter()
        .filter(|change| {
            change.time + ChronoDuration::minutes(DEPLOY_REGRESSION_WINDOW_MINUTES) <= now
        })
        .collect();
    selected.sort_by_key(|change| change.time);
    selected
}

fn error_rate(stats: &ChangeWindowStats) -> f64 {
    if stats.span_count > 0 {
        stats.error_span_count as f64 / stats.span_count as f64
    } else {
        0.0
    }
}

/// `severityFor`: two things worse at once, or one request in ten failing after it, is High.
pub fn deploy_regression_severity(impact: &ChangeImpact) -> &'static str {
    let after_rate = impact.after.as_ref().map_or(0.0, error_rate);
    if impact.reasons.len() >= 2 || after_rate >= DEPLOY_REGRESSION_HIGH_ERROR_RATE {
        SEVERITY_HIGH
    } else {
        SEVERITY_MEDIUM
    }
}

fn per_minute(count: u64, minutes: f64) -> f64 {
    if minutes > 0.0 {
        count as f64 / minutes
    } else {
        0.0
    }
}

fn window_evidence(stats: &ChangeWindowStats) -> Value {
    let number = ou_telemetry::inventory::js::js_number_value;
    json!({
        "durationMinutes": number(stats.duration_minutes),
        "spanCount": stats.span_count,
        "errorSpanCount": stats.error_span_count,
        "p99Ms": number(stats.p99_ms),
        "exceptionCount": stats.exception_count,
    })
}

/// `buildCandidate`: the insight for a change its service regressed after.
pub fn deploy_regression_candidate(
    change: &RecentChange,
    service_name: &str,
    impact: &ChangeImpact,
) -> InsightCandidate {
    let fields: &ChangeFields = &change.fields;
    let before = impact.before.unwrap_or_default();
    let after = impact.after.unwrap_or_default();
    let service = untrusted_line(service_name, MAX_QUOTED_TEXT_LENGTH);
    let version = fields
        .version
        .as_deref()
        .map(|version| untrusted_line(version, 40))
        .unwrap_or_default();
    let title = change
        .titles
        .first()
        .filter(|title| !title.is_empty())
        .cloned()
        .unwrap_or_else(|| change.event_type.clone());
    let time = change.time.to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut lines = vec![
        format!(
            "**{service} got worse right after a {}**",
            if change.event_type == "deployment" {
                "deploy"
            } else {
                "change"
            }
        ),
        String::new(),
        format!("- Change: {} at {time}", code_span(&title)),
    ];
    if let Some(shipped) = &fields.version {
        lines.push(format!(
            "- Version: {}{}",
            fields
                .previous_version
                .as_deref()
                .map(|previous| format!("{} → ", code_span(previous)))
                .unwrap_or_default(),
            code_span(shipped)
        ));
    }
    if let Some(sha) = &fields.commit_sha {
        lines.push(format!("- Commit: {}", code_span(&short_commit_sha(sha))));
    }
    if let Some(environment) = &fields.environment {
        lines.push(format!("- Environment: {}", code_span(environment)));
    }
    lines.push(String::new());
    lines.push(format!("**In the {DEPLOY_REGRESSION_WINDOW_MINUTES} minutes after it, compared with the {DEPLOY_REGRESSION_WINDOW_MINUTES} minutes before:**"));
    lines.push(String::new());
    lines.extend(impact.reasons.iter().map(|reason| format!("- {reason}")));
    lines.push(String::new());
    lines.push("| | Before | After |".to_string());
    lines.push("| --- | --- | --- |".to_string());
    lines.push(format!(
        "| Spans | {} | {} |",
        before.span_count, after.span_count
    ));
    lines.push(format!(
        "| Span error rate | {} | {} |",
        format_rate(error_rate(&before)),
        format_rate(error_rate(&after))
    ));
    lines.push(format!(
        "| p99 latency | {} | {} |",
        format_duration_ms(before.p99_ms),
        format_duration_ms(after.p99_ms)
    ));
    lines.push(format!(
        "| Exceptions | {} | {} |",
        format_per_minute(per_minute(before.exception_count, before.duration_minutes)),
        format_per_minute(per_minute(after.exception_count, after.duration_minutes))
    ));
    lines.push(String::new());
    lines.push(format!(
        "If the change caused it, rolling it back is usually the fastest safe fix. Change id: `{}`.",
        change.id
    ));

    let mut evidence = Map::new();
    evidence.insert("changeId".to_string(), json!(change.id));
    evidence.insert("changeTime".to_string(), json!(time));
    evidence.insert(
        "changeTitle".to_string(),
        json!(untrusted_line(&title, 500)),
    );
    evidence.insert("changeType".to_string(), json!(change.event_type));
    if let Some(shipped) = &fields.version {
        evidence.insert("version".to_string(), json!(untrusted_line(shipped, 200)));
    }
    if let Some(previous) = &fields.previous_version {
        evidence.insert(
            "previousVersion".to_string(),
            json!(untrusted_line(previous, 200)),
        );
    }
    if let Some(sha) = &fields.commit_sha {
        evidence.insert("commitSha".to_string(), json!(short_commit_sha(sha)));
    }
    if let Some(environment) = &fields.environment {
        evidence.insert(
            "environment".to_string(),
            json!(untrusted_line(environment, 200)),
        );
    }
    if let Some(source) = &fields.source {
        evidence.insert("source".to_string(), json!(source));
    }
    evidence.insert("reasons".to_string(), json!(impact.reasons));
    evidence.insert("before".to_string(), window_evidence(&before));
    evidence.insert("after".to_string(), window_evidence(&after));
    evidence.insert(
        "newExceptionTypes".to_string(),
        Value::Array(
            impact
                .new_exception_types
                .iter()
                .map(|exception: &NewExceptionType| {
                    let kind = if exception.exception_type.is_empty() {
                        "Exception"
                    } else {
                        exception.exception_type.as_str()
                    };
                    json!({
                        "exceptionType": untrusted_line(kind, 200),
                        "occurrenceCount": exception.occurrence_count,
                    })
                })
                .collect(),
        ),
    );
    let service_id = change
        .service_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    InsightCandidate {
        insight_type: DEPLOY_REGRESSION,
        fingerprint: deploy_regression_fingerprint(&service_id, &change.id),
        title: format!(
            "{service} got worse right after {}",
            if version.is_empty() {
                "a change".to_string()
            } else {
                format!("deploying {version}")
            }
        ),
        detail_markdown: lines.join("\n"),
        severity: deploy_regression_severity(impact),
        evidence: json!({ "deployRegression": Value::Object(evidence) }),
        service_name: Some(service),
        resource_id: None,
        telemetry_service_id: change.service_id,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// A service's telemetry around a change, as the detector reads it (`readWindowStats`): its
/// spans by status from the per-minute projection, its p99 from the per-service one, and its
/// exceptions.
#[derive(Clone, Copy)]
pub struct DeployTelemetry<'a> {
    pub pool: &'a PgPool,
    pub clickhouse: &'a ClickHouseClient,
}

/// The reads are services, not data: nothing of them is printed.
impl std::fmt::Debug for DeployTelemetry<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeployTelemetry").finish_non_exhaustive()
    }
}

fn number(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn count_of(value: f64) -> u64 {
    if value.is_finite() && value > 0.0 {
        value as u64
    } else {
        0
    }
}

#[async_trait]
impl ChangeTelemetry for DeployTelemetry<'_> {
    async fn window_stats(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        let duration_minutes = ((end - start).num_milliseconds() as f64 / 60_000.0).max(0.0);
        let service = service_id.to_string();
        // Its spans by status, by whole minutes: the end's own minute is the after window's.
        let mut counts = Statement::new();
        counts
            .push_sql("SELECT statusCode, count() AS cnt FROM SpanItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(") AND toStartOfMinute(startTime) < toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(") AND primaryEntityId IN (")
            .push_param(ChParamType::String, service.clone())
            .push_sql(") GROUP BY statusCode");
        let mut exceptions = Statement::new();
        exceptions
            .push_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service.clone())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end));
        let projection = QuerySettings {
            max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            optimize_use_projections: Some(true),
            ..QuerySettings::default()
        };
        let interactive = QuerySettings {
            max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..QuerySettings::default()
        };
        let traces = ClickHouseTraceReads {
            pool: self.pool,
            clickhouse: self.clickhouse,
        };
        let (counts, latency, exceptions) = tokio::join!(
            self.clickhouse
                .query_statement_json_values(&counts, &projection),
            traces.latency_profile(
                project_id,
                TraceInsightWindow { start, end },
                1,
                Some(&service)
            ),
            self.clickhouse
                .query_statement_json_values(&exceptions, &interactive),
        );
        let counts = counts.map_err(|error| error.to_string())?;
        let latency = latency?;
        let exceptions = exceptions.map_err(|error| error.to_string())?;
        let mut span_count = 0;
        let mut error_span_count = 0;
        for row in &counts {
            let spans = count_of(number(row, "cnt"));
            span_count += spans;
            if number(row, "statusCode") == 2.0 {
                error_span_count += spans;
            }
        }
        // A p99 cut short by the time limit says nothing.
        let p99_ms = if latency.is_partial {
            0.0
        } else {
            latency
                .rows
                .iter()
                .find(|row| row.primary_entity_id == service)
                .map_or(0.0, |row| row.p99_ms)
        };
        Ok(ChangeWindowStats {
            duration_minutes,
            span_count,
            error_span_count,
            p99_ms,
            exception_count: exceptions
                .first()
                .map_or(0, |row| count_of(number(row, "cnt"))),
        })
    }

    async fn new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        read_new_exception_types(self.pool, project_id, service_id, version, from, to).await
    }
}

/// `readChanges`: the change events recorded in the lookback before the window, the oldest
/// first (`toRecordedChange`).
async fn read_changes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<RecordedChange>, String> {
    let window_end = now - ChronoDuration::minutes(DEPLOY_REGRESSION_WINDOW_MINUTES);
    let window_start = window_end - ChronoDuration::minutes(DEPLOY_REGRESSION_LOOKBACK_MINUTES);
    let mut statement = Statement::new();
    statement
        .push_sql(
            "SELECT _id, time, eventType, title, primaryEntityId, attributes FROM ChangeEventV1 WHERE projectId = ",
        )
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window_start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window_end))
        .push_sql(" ORDER BY time ASC LIMIT ")
        .push_param(
            ChParamType::UInt64,
            DEPLOY_REGRESSION_MAX_CHANGES_READ.to_string(),
        );
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            // A change with no time is not one.
            let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
            let attributes = row
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let event_type = text(row, "eventType");
            Some(RecordedChange {
                id: text(row, "_id"),
                time,
                event_type: if event_type.is_empty() {
                    "change".to_string()
                } else {
                    event_type
                },
                title: text(row, "title"),
                service_id: Uuid::parse_str(text(row, "primaryEntityId").trim()).ok(),
                fields: ChangeFields::read(&attributes),
            })
        })
        .collect())
}

/// `readServiceNames`: the changed services' names, by id; none when they cannot be read.
async fn read_service_names(
    pool: &PgPool,
    project_id: Uuid,
    changes: &[RecentChange],
) -> HashMap<Uuid, String> {
    let mut ids: Vec<Uuid> = Vec::new();
    for id in changes.iter().filter_map(|change| change.service_id) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let read = sqlx::query(
        r#"SELECT "_id", "name" FROM "Service"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await;
    match read {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let name: Option<String> = row.try_get("name").ok()?;
                name.filter(|name| !name.is_empty()).map(|name| (id, name))
            })
            .collect(),
        Err(error) => {
            tracing::debug!(project_id = %project_id, error = %error, "AI Insights: could not name the changed services");
            HashMap::new()
        }
    }
}

fn checked_key(change: &RecentChange) -> String {
    format!("{DEPLOY_REGRESSION_CHECKED_NAMESPACE}-{}", change.id)
}

/// Claims a change for this scan's check (`wasChecked`, `markChecked`): true when no scan
/// checked it in the last day. Without a cache - or one that cannot answer - a change may be
/// checked twice, never not at all.
async fn claim(cache: Option<&dyn ou_cache::AtomicCacheBackend>, change: &RecentChange) -> bool {
    let Some(cache) = cache else {
        return true;
    };
    cache
        .set_if_absent(
            &checked_key(change),
            "1".to_string(),
            DEPLOY_REGRESSION_CHECKED_TTL,
        )
        .await
        .unwrap_or(true)
}

/// A check that failed is tried again on the next scan.
async fn release(cache: Option<&dyn ou_cache::AtomicCacheBackend>, change: &RecentChange) {
    if let Some(cache) = cache {
        let _ = cache.delete_if_value(&checked_key(change), "1").await;
    }
}

/// Node's `DeployRegressionDetector`. Reads the project's changes and spans in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeployRegressionDetector;

#[async_trait]
impl InsightDetector for DeployRegressionDetector {
    fn insight_type(&self) -> &'static str {
        DEPLOY_REGRESSION
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let recorded = read_changes(clickhouse, ctx.project_id, ctx.now).await?;
        let mut to_check: Vec<RecentChange> = Vec::new();
        for change in select_changes(&recorded, ctx.now) {
            if to_check.len() >= DEPLOY_REGRESSION_MAX_CHECKS_PER_SCAN {
                break;
            }
            if claim(ctx.cache, &change).await {
                to_check.push(change);
            }
        }
        if to_check.is_empty() {
            return Ok(Vec::new());
        }
        let names = read_service_names(ctx.pool, ctx.project_id, &to_check).await;
        let telemetry = DeployTelemetry {
            pool: ctx.pool,
            clickhouse,
        };
        let mut candidates = Vec::new();
        for change in &to_check {
            let Some(service_id) = change.service_id else {
                continue;
            };
            match read_impact(
                &telemetry,
                ctx.project_id,
                service_id,
                change.time,
                change.fields.version.as_deref(),
                ctx.now,
            )
            .await
            {
                Ok(impact) => {
                    if impact.verdict != ChangeImpactVerdict::Suspect {
                        continue;
                    }
                    let name = names.get(&service_id).map_or("A service", String::as_str);
                    candidates.push(deploy_regression_candidate(change, name, &impact));
                }
                Err(error) => {
                    release(ctx.cache, change).await;
                    tracing::debug!(project_id = %ctx.project_id, change_id = %change.id, error = %error, "AI Insights: could not check a change for a regression; the next scan tries again");
                }
            }
        }
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKOUT: Uuid = Uuid::from_u128(0x5229_aaaa_0000_4000_8000_0000_0000_0002);

    fn now() -> DateTime<Utc> {
        "2026-12-18T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap_or_default()
    }

    fn recorded(id: &str, minutes_ago: i64, source: Option<&str>) -> RecordedChange {
        RecordedChange {
            id: id.to_string(),
            time: now() - ChronoDuration::minutes(minutes_ago),
            event_type: "deployment".to_string(),
            title: format!("Deploy {id}"),
            service_id: Some(CHECKOUT),
            fields: ChangeFields {
                source: source.map(str::to_string),
                version: Some("v2.4.1".to_string()),
                ..ChangeFields::default()
            },
        }
    }

    fn stats(spans: u64, errors: u64, p99_ms: f64, exceptions: u64) -> ChangeWindowStats {
        ChangeWindowStats {
            duration_minutes: 30.0,
            span_count: spans,
            error_span_count: errors,
            p99_ms,
            exception_count: exceptions,
        }
    }

    #[test]
    fn the_changes_checked_are_a_service_s_with_their_window_whole() {
        let mut no_service = recorded("no-service", 60, None);
        no_service.service_id = None;
        let selected = select_changes(
            &[
                recorded("old", 80, None),
                // Its window after it is not whole yet.
                recorded("young", 20, None),
                // OneUptime's own: its verifier watches them.
                recorded("ai-fix", 70, Some("oneuptime-ai")),
                recorded("runbook", 65, Some("runbook")),
                no_service,
                // The same deploy's next event, within ten minutes.
                recorded("old-step-2", 75, Some("github")),
            ],
            now(),
        );
        let ids: Vec<&str> = selected.iter().map(|change| change.id.as_str()).collect();
        assert_eq!(ids, ["old"]);
        assert_eq!(selected[0].ids, ["old", "old-step-2"]);
    }

    #[test]
    fn a_regression_after_a_deploy_names_the_deploy() {
        let mut change = select_changes(&[recorded("chg-1", 60, Some("github"))], now())
            .pop()
            .unwrap_or_else(|| group_recorded_changes(&[recorded("chg-1", 60, None)])[0].clone());
        change.fields.previous_version = Some("v2.4.0".to_string());
        change.fields.commit_sha = Some("4bf92f3577b34da6a3ce929d0e0e4736aaaaaaaa".to_string());
        change.fields.environment = Some("production".to_string());
        let impact = ChangeImpact {
            verdict: ChangeImpactVerdict::Suspect,
            reasons: vec!["The span error rate went from 0.1% to 12%".to_string()],
            before: Some(stats(1000, 1, 120.0, 3)),
            after: Some(stats(1000, 120, 130.0, 3)),
            new_exception_types: vec![NewExceptionType {
                exception_type: String::new(),
                message: "boom".to_string(),
                occurrence_count: 7,
                stack_trace: None,
            }],
        };
        let candidate = deploy_regression_candidate(&change, "checkout", &impact);
        assert_eq!(candidate.insight_type, "DeployRegression");
        assert_eq!(
            candidate.fingerprint,
            format!("deploy-regression:{CHECKOUT}:chg-1")
        );
        assert_eq!(
            candidate.title,
            "checkout got worse right after deploying v2.4.1"
        );
        // One request in ten failing after it is High.
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.telemetry_service_id, Some(CHECKOUT));
        let detail = &candidate.detail_markdown;
        assert!(detail.starts_with("**checkout got worse right after a deploy**\n\n- Change: `Deploy chg-1` at 2026-12-18T11:00:00.000Z\n- Version: `v2.4.0` → `v2.4.1`\n- Commit: `4bf92f3`\n- Environment: `production`\n\n**In the 30 minutes after it, compared with the 30 minutes before:**\n\n- The span error rate went from 0.1% to 12%\n\n| | Before | After |\n| --- | --- | --- |\n| Spans | 1000 | 1000 |\n"), "{detail}");
        assert!(detail.ends_with("Change id: `chg-1`."), "{detail}");
        let evidence = &candidate.evidence["deployRegression"];
        assert_eq!(evidence["changeTime"], "2026-12-18T11:00:00.000Z");
        assert_eq!(evidence["commitSha"], "4bf92f3");
        assert_eq!(evidence["source"], "github");
        assert_eq!(evidence["after"]["errorSpanCount"], 120);
        assert_eq!(
            evidence["newExceptionTypes"],
            json!([{ "exceptionType": "Exception", "occurrenceCount": 7 }])
        );
        // Without a version, it is a change; one thing worse at a low error rate is Medium.
        change.fields.version = None;
        change.event_type = "config".to_string();
        let medium = ChangeImpact {
            after: Some(stats(1000, 50, 130.0, 3)),
            ..impact
        };
        let candidate = deploy_regression_candidate(&change, "checkout", &medium);
        assert_eq!(candidate.title, "checkout got worse right after a change");
        assert_eq!(candidate.severity, "Medium");
        assert!(candidate
            .detail_markdown
            .starts_with("**checkout got worse right after a change**"));
        assert!(candidate.evidence["deployRegression"]
            .get("version")
            .is_none());
    }
}
