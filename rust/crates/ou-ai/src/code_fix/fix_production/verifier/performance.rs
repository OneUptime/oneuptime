//! The Performance check (Node's `PerformanceFixWatch`): a merged performance fix
//! (`FixPerformance`), watched in production.
//!
//! What it measures is decided once, on the fix's first check, and kept with its p99 in the week
//! before the merge (`productionBaseline.performance`):
//!
//! - a fix a trace-latency insight opened measures what the insight measured - its operation's
//!   p99 in its service, or every span of the service when it named no operation;
//! - a fix of a slow trace measures the operation its first finding slows
//!   ([`operation_of_finding`]) in the service the trace came from;
//! - a pull request registered from outside measures the service and operation it names.
//!
//! Then the deploy that ships it is found like any fix's, the operation's p99 in the deployed fix
//! is measured once it has run a day and about hourly after, and [`decide_performance_verdict`]
//! decides - a fix whose service got worse meanwhile is regressed
//! ([`super::super::side_effect_guard`]). A fix an insight opened resolves the insight when it
//! is verified and reopens it when it is regressed.

use chrono::Duration;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use super::{
    database_error, since_deploy_window_start, text_column, to_iso, uuid_of, ExternalWatch,
    FixInsight, FixProductionVerifier, FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::performance_verdict::{
    decide_performance_baseline, decide_performance_verdict, describe_operation,
    operation_of_finding, PerformanceMeasure, PERFORMANCE_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::FixTelemetryWindow;
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::AiError;

/// What a performance fix measured before its merge (`PerformanceFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceFixBaseline {
    pub service_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    pub span_count: u64,
    pub p99_ms: f64,
    pub from: String,
    pub to: String,
}

/// What a performance fix measures, before its baseline is read (`PerformanceTarget`).
#[derive(Debug, Clone, Default)]
struct PerformanceTarget {
    service_id: Uuid,
    service_name: Option<String>,
    span_name: Option<String>,
    insight_id: Option<Uuid>,
}

/// The insight types a performance fix measures what they found of.
const TRACE_LATENCY_REGRESSION: &str = "TraceLatencyRegression";
const TRACE_SLOW_OPERATION: &str = "TraceSlowOperation";

/// A text a JSON value holds, none when empty.
fn text_of(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

impl FixProductionVerifier {
    /// A performance fix's check (`PerformanceFixWatch.verify`): its baseline once, then its
    /// deploy, then its operation's p99 in the deployed fix.
    pub(super) async fn verify_performance_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = PERFORMANCE_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<PerformanceFixBaseline> = fix.baseline("performance");
        if baseline.is_none() {
            let target = match self.performance_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let from = merged_at - Duration::days(thresholds.baseline_days);
            let window = FixTelemetryWindow {
                project_id: fix.project_id,
                service_id: Some(target.service_id),
                from,
                to: merged_at,
                version: None,
            };
            let measured = self
                .telemetry
                .measure_latency(&window, target.span_name.as_deref())
                .await;
            // A deploy is waited for as long: the baseline as well.
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans in the week before the merge could not be read in the 14 days after the fix merged, so whether it made the operation faster cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = PerformanceFixBaseline {
                service_id: target.service_id.to_string(),
                span_name: target.span_name.clone(),
                insight_id: target.insight_id.map(|id| id.to_string()),
                span_count: measure.span_count,
                p99_ms: measure.p99_ms,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "performance", json!(measured_baseline))
                .await?;
            let label = describe_operation(
                measured_baseline.span_name.as_deref(),
                target.service_name.as_deref(),
            );
            if let Some(thin) = decide_performance_baseline(measure, &label) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(service_id) = uuid_of(Some(&baseline.service_id)) else {
            return Ok(());
        };
        let Some(shipped) = self
            .await_deploy(fix, run, Some(service_id), merged_at)
            .await?
        else {
            return Ok(());
        };
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
        // Past the first day, measured about hourly: in between there is nothing new.
        if has_run_a_day
            && !shipped.is_new
            && !is_measure_due(
                watched,
                thresholds.min_watch_hours,
                thresholds.max_watch_days,
            )
        {
            return Ok(());
        }
        let mut since_deploy = None;
        if has_run_a_day {
            let measured: Result<PerformanceMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, Some(service_id), &shipped, run.now)
                    .await?;
                let window = FixTelemetryWindow {
                    project_id: fix.project_id,
                    service_id: Some(service_id),
                    from: since_deploy_window_start(&shipped, version.as_deref()),
                    to: run.now,
                    version,
                };
                self.telemetry
                    .measure_latency(&window, baseline.span_name.as_deref())
                    .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans since the deploy could not be read before the watch ended, so whether the fix made it faster cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        // The service's name, only needed when the whole service is measured.
        let service_name = match baseline.span_name {
            Some(_) => None,
            None => self.service_name(fix.project_id, service_id).await?,
        };
        let target = decide_performance_verdict(
            shipped.deployed_at,
            run.now,
            PerformanceMeasure {
                span_count: baseline.span_count,
                p99_ms: baseline.p99_ms,
            },
            since_deploy,
            &shipped.label(),
            &describe_operation(baseline.span_name.as_deref(), service_name.as_deref()),
        );
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: Some(service_id),
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            if let Some(insight_id) = uuid_of(baseline.insight_id.as_deref()) {
                self.mark_insight(fix, insight_id, status).await;
            }
        }
        Ok(())
    }

    /// What a performance fix measures, or the verdict that it cannot be measured
    /// (`readTarget`).
    async fn performance_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<PerformanceTarget, FixProductionVerdict>, AiError> {
        let unverifiable = |summary: &str| {
            Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                summary,
            )))
        };
        let ai_run = self.read_run(fix).await?;
        let external: Option<ExternalWatch> = fix.baseline("externalWatch");
        if let (None, Some(external)) = (&ai_run, &external) {
            if let Some(service_id) = uuid_of(external.target_service_id.as_deref()) {
                return Ok(Ok(PerformanceTarget {
                    service_id,
                    service_name: self.service_name(fix.project_id, service_id).await?,
                    span_name: external
                        .target_span_name
                        .clone()
                        .filter(|name| !name.is_empty()),
                    insight_id: uuid_of(external.target_insight_id.as_deref()),
                }));
            }
            if let Some(insight_id) = uuid_of(external.target_insight_id.as_deref()) {
                if let Some(target) = self.insight_target(fix, insight_id).await? {
                    return Ok(Ok(target));
                }
            }
            return unverifiable(
                "This watched pull request names no service to measure for performance in production.",
            );
        }
        let Some(ai_run) = ai_run else {
            return unverifiable(
                "The task that opened this fix no longer exists, so the operation it fixed cannot be measured.",
            );
        };
        if let Some(insight_id) = ai_run.insight_id {
            if let Some(target) = self.insight_target(fix, insight_id).await? {
                return Ok(Ok(target));
            }
        }
        let task_context = ai_run.task_context.as_ref();
        let finding = task_context
            .and_then(|context| context.get("performanceFindings"))
            .and_then(Value::as_array)
            .and_then(|findings| findings.first());
        let Some(span_name) = operation_of_finding(finding) else {
            return unverifiable(
                "The trace this fix came from names no operation to measure, so whether the fix made it faster cannot be told.",
            );
        };
        let service_name = text_of(task_context.and_then(|context| context.get("serviceName")));
        let service = match service_name.as_deref() {
            Some(name) => self.service_named(fix.project_id, name).await?,
            None => None,
        };
        let Some((service_id, found_name)) = service else {
            return unverifiable(
                "The trace this fix came from names no service OneUptime knows, so the operation it fixed cannot be measured.",
            );
        };
        Ok(Ok(PerformanceTarget {
            service_id,
            service_name: found_name.or(service_name),
            span_name: Some(span_name),
            insight_id: None,
        }))
    }

    /// What a trace insight found slow, as a performance fix of it measures it: a latency
    /// regression's operation in its service, or a slow trace's operation - or the one its first
    /// finding slows - in the service the trace came from. None for any other insight.
    async fn insight_target(
        &self,
        fix: &FollowedFix,
        insight_id: Uuid,
    ) -> Result<Option<PerformanceTarget>, AiError> {
        let Some(FixInsight {
            id,
            insight_type,
            telemetry_service_id,
            service_name,
            evidence,
            ..
        }) = self.read_insight(fix, insight_id).await?
        else {
            return Ok(None);
        };
        let insight_id = id.unwrap_or(insight_id);
        let evidence = evidence.as_ref();
        match insight_type.as_deref() {
            Some(TRACE_LATENCY_REGRESSION) => {
                Ok(telemetry_service_id.map(|service_id| PerformanceTarget {
                    service_id,
                    service_name,
                    span_name: text_of(
                        evidence
                            .and_then(|evidence| evidence.get("latency"))
                            .and_then(|latency| latency.get("operationName")),
                    ),
                    insight_id: Some(insight_id),
                }))
            }
            Some(TRACE_SLOW_OPERATION) => {
                let trace = evidence.and_then(|evidence| evidence.get("trace"));
                let service_id = telemetry_service_id.or_else(|| {
                    uuid_of(
                        trace
                            .and_then(|trace| trace.get("serviceId"))
                            .and_then(Value::as_str),
                    )
                });
                Ok(service_id.map(|service_id| PerformanceTarget {
                    service_id,
                    service_name,
                    span_name: text_of(trace.and_then(|trace| trace.get("operationName"))).or_else(
                        || {
                            operation_of_finding(
                                trace
                                    .and_then(|trace| trace.get("performanceFindings"))
                                    .and_then(Value::as_array)
                                    .and_then(|findings| findings.first()),
                            )
                        },
                    ),
                    insight_id: Some(insight_id),
                }))
            }
            _ => Ok(None),
        }
    }

    /// The name of the project's service `service_id`, when it has one.
    async fn service_name(
        &self,
        project_id: Uuid,
        service_id: Uuid,
    ) -> Result<Option<String>, AiError> {
        let row = sqlx::query(
            r#"SELECT "name" FROM "Service"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.and_then(|row| text_column(&row, "name")))
    }

    /// The project's service named `name`: its id and name.
    async fn service_named(
        &self,
        project_id: Uuid,
        name: &str,
    ) -> Result<Option<(Uuid, Option<String>)>, AiError> {
        let row = sqlx::query(
            r#"SELECT "_id", "name" FROM "Service"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(database_error)?;
        Ok(Some((id, text_column(&row, "name"))))
    }
}

#[cfg(test)]
#[path = "performance_tests.rs"]
mod coverage_tests;
