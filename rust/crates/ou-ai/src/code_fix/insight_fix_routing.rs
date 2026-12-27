//! AI INSIGHTS' OWN PULL REQUESTS (Node's `InsightFixRouting`, with the deterministic half of
//! `InsightScanner.routeNewInsight` and `resweepUnroutedCodeFaults`): while the project has AI
//! on and "Open a fix pull request when an insight points at your code"
//! (`enableInsightFixTasks`), what AI Insights itself finds gets the fix its evidence points at,
//! for the team to review - never merged:
//!
//! - a trace latency regression, as it asks for attention: the performance fix the findings of its
//!   slowest request's spans ground (`FixPerformance`), only with a finding worth fixing
//!   ([`route_new_latency_fix`]);
//! - a new or rising exception, once its investigation found a fault of the code: the
//!   exception's own fix (`FixException`), as its page starts it, when OneUptime AI can work on
//!   it now. Looked at on every scan for a day after the verdict, so a fix that could not start
//!   yet starts once it can ([`start_waiting_code_fault_fixes`]).
//!
//! A finding the Traces or Exceptions product opens its own pull requests for (its "Open pull
//! requests automatically" on) is that product's ([`super::telemetry_ai_routing`]), never fixed
//! twice. Each fix is OneUptime's own - no person asked - and one per finding (and per correlated
//! episode): a fix of the same trace or exception on its way, or that did its work, is not opened
//! again.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::exception_fix::ExceptionFixAsked;
use super::exception_insight_fix::read_exception;
use super::fix_performance::create_from_findings;
use super::span_tree::PerformanceFinding;
use crate::code_task::CodeTaskApiState;
use crate::insight_scan::correlator::{is_duplicate_fix_suppressed, read_episode_key};
use crate::insight_scan::priority_ranker::{rank_insights_for_routing, RankableInsight};

/// The kind of a latency regression (`AIInsightType.TraceLatencyRegression`).
const TRACE_LATENCY_REGRESSION: &str = "TraceLatencyRegression";

/// How long after its verdict an exception's fix is looked at again, in hours
/// (`resweepUnroutedCodeFaults`'s day).
const CODE_FAULT_LOOK_HOURS: i64 = 24;

/// What a project says of AI Insights' own pull requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Switches {
    /// AI on, and `enableInsightFixTasks` strictly on.
    opens_fixes: bool,
    /// The Traces product opens its own pull requests (`isFixOn`).
    traces_fix_on: bool,
    /// The Exceptions product opens its own pull requests (`isFixOn`).
    exceptions_fix_on: bool,
}

async fn switches(pool: &PgPool, project_id: Uuid) -> Result<Option<Switches>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT COALESCE("enableAi", TRUE) AND COALESCE("enableInsightFixTasks", FALSE) AS "opensFixes",
                  COALESCE("enableTraceInsights", FALSE)
                      AND COALESCE("enableAutomaticTraceRemediation", FALSE) AS "tracesFixOn",
                  COALESCE("enableExceptionInsights", FALSE)
                      AND COALESCE("enableAutomaticExceptionRemediation", FALSE) AS "exceptionsFixOn"
             FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Switches {
            opens_fixes: row.try_get("opensFixes")?,
            traces_fix_on: row.try_get("tracesFixOn")?,
            exceptions_fix_on: row.try_get("exceptionsFixOn")?,
        })
    })
    .transpose()
}

/// Links the fix to its finding (`AIInsightService.updateOneBy`): only a finding still waiting
/// for one takes it, so a dismissal meanwhile is never undone.
async fn link_fix(pool: &PgPool, insight_id: Uuid, run_id: Uuid) -> Result<bool, sqlx::Error> {
    let linked = sqlx::query(
        r#"UPDATE "AIInsight" SET "status" = 'FixOpened', "fixAiRunId" = $2,
                  "version" = "version" + 1, "updatedAt" = now()
            WHERE "_id" = $1 AND "status" = 'ActionRequired' AND "fixAiRunId" IS NULL
              AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(linked.rows_affected() > 0)
}

/// A latency regression's findings and the request they were read in, as its evidence keeps
/// them: none without a finding or a trace to fix by.
fn latency_fix_of(
    trace_id: Option<String>,
    evidence: &Value,
) -> Option<(String, Vec<PerformanceFinding>, Vec<Value>)> {
    let latency = evidence.get("latency")?;
    let findings: Vec<PerformanceFinding> = latency
        .get("performanceFindings")
        .cloned()
        .and_then(|findings| serde_json::from_value(findings).ok())
        .unwrap_or_default();
    let trace_id = trace_id.filter(|id| !id.is_empty()).or_else(|| {
        latency
            .get("sampleTraceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    })?;
    let locations = latency
        .get("codeLocations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    (!findings.is_empty()).then_some((trace_id, findings, locations))
}

/// The performance fix of a latency regression that asks for attention now (`routeInsightFix`
/// for `TraceLatencyRegression`), linked to it: its run, or none - AI Insights' fixes off, the
/// Traces product fixing its own, no finding worth fixing, or a gate of the fix in the way.
pub async fn route_new_latency_fix(
    code: &CodeTaskApiState,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let failed = |error: sqlx::Error| DbError::Database(format!("{error}"));
    let Some(switches) = switches(code.pool(), project_id).await.map_err(failed)? else {
        return Ok(None);
    };
    if !switches.opens_fixes || switches.traces_fix_on {
        return Ok(None);
    }
    // Only a service's name finds its repository: a function or a host may be called like one.
    let insight = sqlx::query(
        r#"SELECT "traceId", "evidence",
                  CASE WHEN "telemetryServiceId" IS NOT NULL THEN "serviceName" END AS "serviceName"
             FROM "AIInsight"
            WHERE "_id" = $1 AND "projectId" = $2 AND "insightType" = $3
              AND "status" = 'ActionRequired' AND "fixAiRunId" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(TRACE_LATENCY_REGRESSION)
    .fetch_optional(code.pool())
    .await
    .map_err(failed)?;
    let Some(insight) = insight else {
        return Ok(None);
    };
    let evidence: Option<Value> = insight.try_get("evidence").map_err(failed)?;
    if is_duplicate_fix_suppressed(evidence.as_ref()) {
        return Ok(None);
    }
    let Some((trace_id, findings, locations)) = latency_fix_of(
        insight.try_get("traceId").map_err(failed)?,
        &evidence.unwrap_or(Value::Null),
    ) else {
        return Ok(None);
    };
    let service_name: Option<String> = insight.try_get("serviceName").map_err(failed)?;
    let created = create_from_findings(
        code.db(),
        code.pool(),
        project_id,
        &trace_id,
        service_name.as_deref().filter(|name| !name.is_empty()),
        &findings,
        locations,
        insight_id,
    )
    .await;
    let run_id = match created {
        Ok(run_id) => run_id,
        // A gate said not now (a fix of the trace on its way, nothing worth fixing, no
        // repository): the finding stays for a person to act on.
        Err(DbError::BadData(message) | DbError::NotAuthorized(message)) => {
            tracing::debug!(%project_id, %insight_id, "AI Insights: no fix for a latency regression: {message}");
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    link_fix(code.pool(), insight_id, run_id)
        .await
        .map_err(failed)?;
    Ok(Some(run_id))
}

/// Opens the exception fixes AI Insights' code faults wait for (`InsightTriageRunner`'s
/// routing of a code-fault verdict, and `resweepUnroutedCodeFaults`): each new or rising
/// exception the investigation found at fault in the last day, still waiting with no fix, gets
/// the exception's own fix as OneUptime's, linked to it - unless the Exceptions product opens
/// its own. How many were opened.
pub async fn start_waiting_code_fault_fixes(
    code: &CodeTaskApiState,
    project_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let Some(switches) = switches(code.pool(), project_id).await? else {
        return Ok(0);
    };
    if !switches.opens_fixes || switches.exceptions_fix_on {
        return Ok(0);
    }
    let Some(fixes) = code.exception_fixes() else {
        return Ok(0);
    };
    let now = Utc::now();
    // Only a service's name is matched with the project's services when these are ranked.
    let waiting = sqlx::query(
        r#"SELECT "_id", "telemetryExceptionId", "fingerprint", "title", "severity",
                  "occurrenceCount", "lastSeenAt", "firstSeenAt", "telemetryServiceId", "evidence",
                  CASE WHEN "telemetryServiceId" IS NOT NULL THEN "serviceName" END AS "serviceName"
             FROM "AIInsight"
            WHERE "projectId" = $1 AND "insightType" IN ('NewException', 'ExceptionSpike')
              AND "status" = 'ActionRequired' AND "fixAiRunId" IS NULL
              AND classification = 'code-fault' AND "telemetryExceptionId" IS NOT NULL
              AND "triageCompletedAt" >= $2 AND "deletedAt" IS NULL
            ORDER BY array_position(ARRAY['Critical', 'High', 'Medium', 'Low'], severity::text) NULLS LAST,
                     "occurrenceCount" DESC, "lastSeenAt" DESC, "_id""#,
    )
    .bind(project_id)
    .bind(now - Duration::hours(CODE_FAULT_LOOK_HOURS))
    .fetch_all(code.pool())
    .await?;
    let rankable: Vec<RankableInsight> = waiting
        .into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let detected_at: DateTime<Utc> = row
                .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<DateTime<Utc>>, _>("firstSeenAt")
                        .ok()
                        .flatten()
                })
                .unwrap_or(now);
            Some(RankableInsight {
                id,
                fingerprint: row
                    .try_get::<Option<String>, _>("fingerprint")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                severity: row
                    .try_get::<Option<String>, _>("severity")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "Medium".to_string()),
                occurrence_count: row
                    .try_get::<Option<i32>, _>("occurrenceCount")
                    .ok()
                    .flatten()
                    .unwrap_or(1),
                detected_at,
                service_name: row.try_get("serviceName").ok().flatten(),
                telemetry_service_id: row.try_get("telemetryServiceId").ok().flatten(),
                telemetry_exception_id: row.try_get("telemetryExceptionId").ok().flatten(),
                evidence: row.try_get("evidence").ok().flatten(),
            })
        })
        .collect();
    let ranked = rank_insights_for_routing(
        code.pool(),
        code.clickhouse(),
        project_id,
        rankable,
        now,
        None,
    )
    .await;
    let root = InteractionProps::root();
    let mut dispatched_episodes: HashSet<String> = HashSet::new();
    let mut opened = 0;
    for insight in ranked {
        let insight_id = insight.id;
        if is_duplicate_fix_suppressed(insight.evidence.as_ref()) {
            continue;
        }
        let episode_key = read_episode_key(insight.evidence.as_ref());
        if episode_key
            .as_deref()
            .is_some_and(|key| dispatched_episodes.contains(key))
        {
            continue;
        }
        let Some(exception_id) = insight.telemetry_exception_id else {
            continue;
        };
        let Some(exception) = read_exception(code, &root, project_id, exception_id).await else {
            continue;
        };
        // As OneUptime: every gate of the exception's own fixes is checked as it is made - AI
        // on, the exception open, its readiness, one fix of it and of exceptions like it.
        let started = fixes
            .start_asked(
                &root,
                &exception,
                CodeFixTaskType::FixException,
                ExceptionFixAsked {
                    ai_insight_id: Some(insight_id),
                    ..ExceptionFixAsked::default()
                },
            )
            .await;
        match started {
            Ok(run_id) => {
                if let Some(key) = episode_key {
                    dispatched_episodes.insert(key);
                }
                if link_fix(code.pool(), insight_id, run_id).await? {
                    opened += 1;
                }
            }
            Err(error) => {
                tracing::debug!(%project_id, %insight_id, "AI Insights: no fix for a code fault yet: {error}");
            }
        }
    }
    Ok(opened)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_latency_regression_is_fixed_by_its_findings_on_the_request_they_were_read_in() {
        let finding = json!({
            "findingType": "NPlusOneQuery", "headline": "N+1", "evidence": "40 queries",
            "spanCount": 40, "combinedDurationMs": 1600, "traceDurationMs": 2000,
            "percentOfTrace": 80, "normalizedSpanName": "SELECT orders", "implicatedSpans": [],
        });
        let evidence = json!({ "latency": {
            "sampleTraceId": "sampled", "performanceFindings": [finding],
            "codeLocations": [{ "filePath": "src/orders.ts" }],
        } });
        let found = latency_fix_of(None, &evidence);
        assert_eq!(
            found.as_ref().map(|(trace, findings, locations)| (
                trace.as_str(),
                findings.len(),
                locations.len()
            )),
            Some(("sampled", 1, 1))
        );
        // The finding's own trace wins over the sampled one.
        assert_eq!(
            latency_fix_of(Some("own".to_string()), &evidence).map(|(trace, _, _)| trace),
            Some("own".to_string())
        );
        // Nothing to fix by: no findings, or no trace.
        assert_eq!(
            latency_fix_of(Some("own".to_string()), &json!({ "latency": {} })),
            None
        );
        assert_eq!(
            latency_fix_of(
                None,
                &json!({ "latency": { "performanceFindings": [finding.clone()] } })
            ),
            None
        );
    }
}
