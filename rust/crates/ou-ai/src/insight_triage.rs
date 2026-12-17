//! The triage of an AI insight (Node's `InsightTriage` and `InsightTriageRunner`, #14462): a
//! run nobody waits for reads what a detector found, says what it most likely comes from and
//! what to do first, and ends with a verdict - a fault in the code, a wrong input, a check
//! doing its job, the environment, or unknown.
//!
//! - It runs on the investigation queue, behind the investigations a paged person waits for
//!   ([`crate::run_queue`]), and only reads this project's telemetry and records.
//! - Its report and its verdict are kept on the insight, and the verdict on the exception the
//!   insight is about. An expected refusal's exception is archived when the project asked so.
//! - A triage that did not finish is tried again from the insight's page.
//!
//! What Node did with a code fault - a fix's pull request by itself - and with the AI rules of
//! the Exceptions, Logs, Metrics, Traces and Profiles products is not done here (#14466).

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::investigation_card::{database, AiRunRefusal, CardError, AI_OFF};
use crate::investigation_report::{did_not_finish, iso_date, TERMINAL_RUN_STATUSES};
use crate::investigation_start::InvestigationStarter;
use crate::pipelines::{accessible_insight, authenticate_user, AiState};
use crate::run_queue::{send_to_workers, INSUFFICIENT_AI_BALANCE, PROVIDER_MISSING};

/// What a triage is told it is (`PREVENTIVE_TRIAGE_FRAMING`).
const FRAMING: &str = "IMPORTANT — this is PREVENTIVE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic statistical sensor (no AI involved) watched this project's telemetry and filed the finding described below, with the evidence it computed. Your job:
- Establish the most likely root cause of the finding.
- Estimate the blast radius: which services/users/operations are affected, and how badly.
- Recommend exactly ONE next action (the single most useful thing an engineer should do first).
Cite the evidence for every factual claim. If the telemetry cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the monitored code that a code change should fix.
- user-error: an expected consequence of invalid end-user input (bad parameters, malformed values, garbage in a URL). The code rejected it correctly; the input was wrong.
- expected-denial: an intentional check doing its job — authentication/authorization failures, plan or paywall rejections, rate limits, or security scanners/fuzzers tripping validation on purpose-built probes.
- infrastructure: an environmental condition (network timeout, connection reset, resource exhaustion, dependency outage) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.";

/// How much of the stored evidence a triage reads (`MAX_RENDERED_EVIDENCE_CHARS`).
const MAX_RENDERED_EVIDENCE_CHARS: usize = 4_000;

/// The verdicts a triage may end with.
const VERDICTS: [&str; 5] = [
    "code-fault",
    "user-error",
    "expected-denial",
    "infrastructure",
    "unknown",
];

const INSIGHT_NOT_FOUND: AiRunRefusal = AiRunRefusal {
    code: "insight_not_found",
    message: "This AI insight no longer exists.",
};
const INSIGHT_TRIAGE_RUNNING: AiRunRefusal = AiRunRefusal {
    code: "insight_triage_running",
    message: "This insight is being triaged already.",
};
const TRIAGE_FINISHED: AiRunRefusal = AiRunRefusal {
    code: "triage_finished",
    message: "Only a triage that did not finish can be tried again.",
};
const INSIGHTS_OFF: AiRunRefusal = AiRunRefusal {
    code: "insights_off",
    message: "AI Insights is switched off for this project, so no insight is triaged. A Project Owner or Project Admin can turn on Watch telemetry for problems in AI → Insights → Settings.",
};
const NO_PROVIDER_TO_TRIAGE: AiRunRefusal = AiRunRefusal {
    code: "no_provider_to_triage",
    message: "This project has no LLM provider to triage with. Add one in Project Settings > AI > LLM Providers, then try again.",
};
const TRIAGE_NOT_QUEUED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_queued",
    message: "The triage could not start: the project may have reached its daily AI limit, which resets at midnight UTC. Try again later.",
};
const TRIAGE_NOT_STARTED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_started",
    message: "The triage could not start. Try again in a moment.",
};

/// Which product's AI looks for an insight of this type (`TELEMETRY_AI_LANES`): the column of
/// its switch, and whether AI Insights works on the type while that is off.
fn product_switch(insight_type: &str) -> Option<(&'static str, bool)> {
    match insight_type {
        "ProfileHotspot" => Some(("enableProfileInsights", false)),
        "TraceSlowOperation" | "TraceFailingOperation" | "TraceMissingTracing" => {
            Some(("enableTraceInsights", false))
        }
        "NewException" | "ExceptionSpike" => Some(("enableExceptionInsights", true)),
        "ExceptionMissingStackTrace" => Some(("enableExceptionInsights", false)),
        "LogErrorPattern" | "LogMissingLogging" | "LogNoisyPattern" => {
            Some(("enableLogInsights", false))
        }
        "MetricHighCardinality"
        | "MetricHistogramBuckets"
        | "MetricMissingMetrics"
        | "MetricMissingRequestMetrics" => Some(("enableMetricInsights", false)),
        _ => None,
    }
}

/// Queues a triage of the insight (`enqueueInsightTriage`), one at a time, and links it to the
/// insight, whose page shows it. `Ok(Err)` is why none was queued.
async fn enqueue_insight_triage(
    starter: &InvestigationStarter<'_>,
    insight_id: Uuid,
    llm_provider_id: Option<Uuid>,
) -> Result<Result<Uuid, AiRunRefusal>, sqlx::Error> {
    let pool = starter.pool;
    let insight = sqlx::query(
        r#"SELECT i."projectId", i."insightType", COALESCE(p."enableAi", TRUE) AS "isAiOn",
                  p."enableAiInsights", p."enableProfileInsights", p."enableTraceInsights",
                  p."enableExceptionInsights", p."enableLogInsights", p."enableMetricInsights"
             FROM "AIInsight" i
             JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
            WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(Err(INSIGHT_NOT_FOUND));
    };
    if !insight.try_get::<bool, _>("isAiOn")? {
        return Ok(Err(AI_OFF));
    }
    let project_id: Uuid = insight.try_get("projectId")?;
    let insight_type: String = insight.try_get("insightType")?;
    let is_insights_on: bool = insight.try_get("enableAiInsights")?;
    let is_on = match product_switch(&insight_type) {
        Some((switch, is_shared)) => {
            insight.try_get::<bool, _>(switch)? || (is_shared && is_insights_on)
        }
        None => is_insights_on,
    };
    if !is_on {
        return Ok(Err(INSIGHTS_OFF));
    }
    if let Some(project_llm) = starter.project_llm {
        match project_llm
            .automatic_work_blocker(project_id, llm_provider_id)
            .await
        {
            Ok(Some(PROVIDER_MISSING)) => return Ok(Err(NO_PROVIDER_TO_TRIAGE)),
            // Credits are asked for by the call itself, which says so.
            Ok(None | Some(INSUFFICIENT_AI_BALANCE)) => {}
            Ok(Some(_)) => return Ok(Err(TRIAGE_NOT_QUEUED)),
            Err(error) => {
                tracing::error!(%insight_id, "AI insights: could not read what stops OneUptime AI: {error}");
                return Ok(Err(TRIAGE_NOT_STARTED));
            }
        }
        if project_llm
            .queueing_must_skip(project_id, None, None)
            .await
            .is_some()
        {
            return Ok(Err(TRIAGE_NOT_QUEUED));
        }
    }

    let mut tx = pool.begin().await?;
    // One at a time: whoever asks second finds the first one's run.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-insight-triage:{insight_id}"))
        .execute(&mut *tx)
        .await?;
    let is_running: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
                WHERE "triggeredByAiInsightId" = $1 AND "runType" = 'Investigation'
                  AND status <> ALL($2) AND "deletedAt" IS NULL)"#,
    )
    .bind(insight_id)
    .bind(&TERMINAL_RUN_STATUSES[..])
    .fetch_one(&mut *tx)
    .await?;
    if is_running {
        return Ok(Err(INSIGHT_TRIAGE_RUNNING));
    }
    let run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               "version", "projectId", "runType", "status", "attemptCount", "handedBackCount",
               "codeFixRecommendation", "triggeredByAiInsightId", "llmProviderId"
           )
           VALUES (1, $1, 'Investigation', 'Queued', 0, 0, 'NotRecommended', $2, $3)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(insight_id)
    .bind(llm_provider_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "triageAiRunId" = $2, "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1"#,
    )
    .bind(insight_id)
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Err(error) = send_to_workers(pool, run_id, project_id, "Investigation").await {
        tracing::error!(%run_id, "AI: could not send a run to the workers; the poller sends it again: {error}");
    }
    Ok(Ok(run_id))
}

/// `POST /ai-insight/triage-try-again` (`InsightTriage.tryAgain`): the insight triaged again,
/// with the same LLM provider, after a triage that did not finish. Answers `{ runId }`.
pub(crate) async fn insight_triage_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
    }
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight = accessible_insight(&state, caller.as_ref(), &body).await?;
    let failed = |error: sqlx::Error| {
        tracing::error!("AI insights: could not start a triage: {error}");
        CardError::from(TRIAGE_NOT_STARTED)
    };
    let (pool, _) = database(&state)?;
    let insight_id = Uuid::parse_str(&insight.id).map_err(|_| INSIGHT_NOT_FOUND)?;
    let last = sqlx::query(
        r#"SELECT r.status, r."llmProviderId" FROM "AIInsight" i
             JOIN "AIRun" r ON r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
            WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(&pool)
    .await
    .map_err(failed)?;
    let Some(last) = last else {
        return Err(TRIAGE_FINISHED.into());
    };
    let status: String = last.try_get("status").map_err(failed)?;
    if !TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
        return Err(INSIGHT_TRIAGE_RUNNING.into());
    }
    if !did_not_finish(&status) {
        return Err(TRIAGE_FINISHED.into());
    }
    let llm_provider_id: Option<Uuid> = last.try_get("llmProviderId").map_err(failed)?;
    let starter = InvestigationStarter {
        pool: &pool,
        project_llm: state.project_llm.as_deref(),
        server_products: None,
    };
    let run_id = enqueue_insight_triage(&starter, insight_id, llm_provider_id)
        .await
        .map_err(failed)??;
    Ok(Json(json!({ "runId": run_id.to_string() })))
}

/// The finding a triage reads (`buildInsightSummary`), or `None` when the insight is gone.
pub(crate) async fn insight_summary(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let Some(insight) = sqlx::query(
        r#"SELECT "insightType", "title", "severity", "serviceName", "metricName", "traceId",
                  "firstSeenAt", "lastSeenAt", "occurrenceCount", "detailMarkdown", "evidence"
             FROM "AIInsight" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let text = |name: &str| insight.try_get::<Option<String>, _>(name);
    let mut lines = vec![
        FRAMING.to_string(),
        String::new(),
        "# Insight finding".to_string(),
    ];
    for (label, name) in [
        ("Finding type", "insightType"),
        ("Title", "title"),
        ("Severity", "severity"),
    ] {
        let value = text(name)?.filter(|value| !value.is_empty());
        lines.push(format!("{label}: {}", value.as_deref().unwrap_or("N/A")));
    }
    for (label, name) in [
        ("Attributed service", "serviceName"),
        ("Metric", "metricName"),
        ("Representative trace id", "traceId"),
    ] {
        if let Some(value) = text(name)?.filter(|value| !value.is_empty()) {
            lines.push(format!("{label}: {value}"));
        }
    }
    for (label, name) in [("First seen", "firstSeenAt"), ("Last seen", "lastSeenAt")] {
        let at: DateTime<Utc> = insight.try_get(name)?;
        lines.push(format!("{label}: {}", iso_date(at)));
    }
    let count: i32 = insight.try_get("occurrenceCount")?;
    if count != 0 {
        lines.push(format!("Times detected: {count}"));
    }
    if let Some(detail) = text("detailMarkdown")?.filter(|detail| !detail.is_empty()) {
        lines.push(String::new());
        lines.push("## Detector's evidence (deterministic, computed at detect time)".to_string());
        lines.push(detail);
    }
    let evidence: Option<Value> = insight.try_get("evidence")?;
    if let Some(evidence) = evidence.filter(|evidence| evidence.is_object()) {
        let rendered: String = format!("{evidence:#}")
            .chars()
            .take(MAX_RENDERED_EVIDENCE_CHARS)
            .collect();
        lines.push(String::new());
        lines.push("## Structured evidence".to_string());
        lines.push(rendered);
    }
    Ok(Some(lines.join("\n")))
}

/// The verdict a triage's report ends with (`parseClassification`): the last line that says
/// one, whatever stars it is set in; `unknown` without one.
fn verdict_of(report: &str) -> &'static str {
    let unset = |text: &str| -> String {
        text.trim_start_matches(|c: char| c.is_whitespace() || c == '*')
            .to_string()
    };
    report
        .lines()
        .filter_map(|line| {
            let line = unset(line).to_lowercase();
            let value = unset(line.strip_prefix("classification")?);
            let value = unset(value.strip_prefix([':', '='])?);
            VERDICTS.into_iter().find(|verdict| {
                value.strip_prefix(verdict).is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        })
        .last()
        .unwrap_or("unknown")
}

/// Keeps a triage's report and verdict on its insight, and the verdict on the exception it is
/// about (`postAnalysis`, `actOnClassification`). A class someone gave the exception, or its
/// service declared, outranks the verdict.
pub(crate) async fn keep_triage(
    pool: &PgPool,
    insight_id: Uuid,
    report: &str,
) -> Result<(), sqlx::Error> {
    let verdict = verdict_of(report);
    let insight = sqlx::query(
        r#"UPDATE "AIInsight"
              SET "triageSummaryMarkdown" = $2, "triageCompletedAt" = now(),
                  classification = $3, "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL
        RETURNING "projectId", "telemetryExceptionId",
                  status NOT IN ('Resolved', 'Dismissed') AS "isOpen""#,
    )
    .bind(insight_id)
    .bind(report)
    .bind(verdict)
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(());
    };
    let exception_id: Option<Uuid> = insight.try_get("telemetryExceptionId")?;
    let Some(exception_id) = exception_id else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "TelemetryException"
              SET "aiClassification" = $2,
                  "errorClass" = CASE WHEN "errorClassSource" = 'default' THEN $2 ELSE "errorClass" END,
                  "errorClassSource" = CASE WHEN "errorClassSource" = 'default' THEN 'ai' ELSE "errorClassSource" END,
                  "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(exception_id)
    .bind(verdict)
    .execute(pool)
    .await?;
    if verdict == "expected-denial" && insight.try_get::<bool, _>("isOpen")? {
        sqlx::query(
            r#"UPDATE "TelemetryException" e
                  SET "isArchived" = TRUE, "markedAsArchivedAt" = now(), "updatedAt" = now(),
                      "version" = e."version" + 1
                 FROM "Project" p
                WHERE e."_id" = $1 AND p."_id" = $2
                  AND p."autoArchiveNonActionableExceptions" = TRUE AND e."isArchived" = FALSE"#,
        )
        .bind(exception_id)
        .bind(insight.try_get::<Uuid, _>("projectId")?)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_verdict_of_a_report_counts() {
        for (report, verdict) in [
            (
                "It timed out.\nClassification: infrastructure",
                "infrastructure",
            ),
            ("**Classification:** code-fault", "code-fault"),
            (
                "Classification: unknown at first.\n  * Classification = User-Error.",
                "user-error",
            ),
            ("The classification: code-fault", "unknown"),
            ("Classification: code-faulty", "unknown"),
            ("", "unknown"),
        ] {
            assert_eq!(verdict_of(report), verdict, "{report}");
        }
    }
}
