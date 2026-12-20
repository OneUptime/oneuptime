//! Exception, external deploy guardrail, operation failure, and stack trace verification checks.

use super::super::check::FixProductionStatus;
use super::super::side_effect_guard::SideEffectGuardInput;
use super::super::telemetry::FixTelemetryWindow;
use super::super::verdict::{
    capitalize, decide_deploy_wait, decide_missing_stack_trace_baseline,
    decide_missing_stack_trace_verdict, decide_operation_failure_baseline,
    decide_operation_failure_verdict, decide_watch_verdict, describe_duration, is_measure_due,
    quote_name, watched_milliseconds, FixProductionVerdict, MissingStackTraceMeasure,
    OperationFailureMeasure, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
    MISSING_STACK_TRACE_FIX_THRESHOLDS, OPERATION_FAILURE_FIX_THRESHOLDS,
};
use super::*;
use crate::change_impact::MIN_AFTER_WINDOW_MINUTES;
use crate::insight_scan::exceptions::group_fingerprints;
use crate::AiError;
use chrono::Duration;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

impl FixProductionVerifier {
    /// The run that opened the fix, held to the fix's project (`readRun`): what started it. A
    /// reply turn without an insight takes its task's first turn's.
    pub(super) async fn read_run(&self, fix: &FollowedFix) -> Result<Option<FixRun>, AiError> {
        let Some(ai_run_id) = fix.ai_run_id else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "codeTaskId", "codeFixTaskType", "triggeredByAiInsightId",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "triggeredByAlertId", "taskContext"
               FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ai_run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(database_error)?;
        if project_id.is_some_and(|project_id| project_id != fix.project_id) {
            return Ok(None);
        }
        let mut run = FixRun {
            task_type: text_column(&row, "codeFixTaskType"),
            insight_id: row
                .try_get("triggeredByAiInsightId")
                .map_err(database_error)?,
            exception_id: row
                .try_get("triggeredByTelemetryExceptionId")
                .map_err(database_error)?,
            incident_id: row
                .try_get("triggeredByIncidentId")
                .map_err(database_error)?,
            alert_id: row.try_get("triggeredByAlertId").map_err(database_error)?,
            task_context: row.try_get("taskContext").map_err(database_error)?,
        };
        let code_task_id: Option<Uuid> = row.try_get("codeTaskId").map_err(database_error)?;
        if run.insight_id.is_none() {
            if let Some(first_turn_id) = code_task_id.filter(|id| *id != ai_run_id) {
                run.insight_id = sqlx::query_scalar::<_, Option<Uuid>>(
                    r#"SELECT "triggeredByAiInsightId" FROM "AIRun"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(first_turn_id)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?
                .flatten();
            }
        }
        Ok(Some(run))
    }

    /// The insight `insight_id` of the fix's project.
    pub(super) async fn read_insight(
        &self,
        fix: &FollowedFix,
        insight_id: Uuid,
    ) -> Result<Option<FixInsight>, AiError> {
        let row = sqlx::query(
            r#"SELECT "_id", "insightType", "telemetryServiceId", "telemetryExceptionId",
                      "serviceName", "metricName", "evidence"
               FROM "AIInsight" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(insight_id)
        .bind(fix.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.map(|row| FixInsight {
            id: row.try_get("_id").ok(),
            insight_type: text_column(&row, "insightType"),
            telemetry_service_id: row.try_get("telemetryServiceId").ok().flatten(),
            telemetry_exception_id: row.try_get("telemetryExceptionId").ok().flatten(),
            service_name: text_column(&row, "serviceName"),
            metric_name: text_column(&row, "metricName"),
            evidence: row.try_get("evidence").ok().flatten(),
        }))
    }

    /// The exception a fix watches: by its id, or by its fingerprint, in the fix's project.
    pub(super) async fn read_exception(
        &self,
        fix: &FollowedFix,
        exception_id: Option<Uuid>,
        fingerprint: Option<&str>,
    ) -> Result<Option<WatchedException>, AiError> {
        let row = match (exception_id, fingerprint) {
            (Some(id), _) => {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "fingerprint", "primaryEntityId", "isResolved"
                   FROM "TelemetryException"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
            }
            (None, Some(fingerprint)) => {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "fingerprint", "primaryEntityId", "isResolved"
                   FROM "TelemetryException"
                   WHERE "fingerprint" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
                )
                .bind(fingerprint)
                .bind(fix.project_id)
                .fetch_optional(&self.pool)
                .await
            }
            (None, None) => return Ok(None),
        }
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(WatchedException {
            id: row.try_get("_id").map_err(database_error)?,
            project_id: row.try_get("projectId").map_err(database_error)?,
            fingerprint: text_column(&row, "fingerprint"),
            primary_entity_id: row.try_get("primaryEntityId").ok().flatten(),
            is_resolved: row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false),
        }))
    }

    /// An exception fix's check: find its deploy, then watch its exception - or the failing
    /// operation or missing stack traces its insight found (`verifyExceptionFix`).
    pub(super) async fn verify_exception_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        if fix.production_baseline.contains_key("operationFailure") {
            return self.verify_operation_failure_fix(fix, run, None).await;
        }
        if fix.production_baseline.contains_key("missingStackTrace") {
            return self.verify_missing_stack_trace_fix(fix, run, None).await;
        }
        let ai_run = self.read_run(fix).await?;
        let external: ExternalWatch = fix.baseline("externalWatch").unwrap_or_default();
        let outside = ai_run.is_none();
        let insight_id = ai_run.as_ref().and_then(|run| run.insight_id).or_else(|| {
            outside
                .then(|| uuid_of(external.target_insight_id.as_deref()))
                .flatten()
        });
        let mut exception_id = ai_run
            .as_ref()
            .and_then(|run| run.exception_id)
            .or_else(|| {
                outside
                    .then(|| uuid_of(external.target_exception_id.as_deref()))
                    .flatten()
            });
        if exception_id.is_none() {
            if let Some(insight_id) = insight_id {
                if let Some(insight) = self.read_insight(fix, insight_id).await? {
                    let insight_type = insight.insight_type.clone();
                    match insight_type.as_deref() {
                        Some("TraceFailingOperation") => {
                            return self
                                .verify_operation_failure_fix(fix, run, Some(insight))
                                .await;
                        }
                        Some("ExceptionMissingStackTrace") => {
                            return self
                                .verify_missing_stack_trace_fix(fix, run, Some(insight))
                                .await;
                        }
                        _ => {}
                    }
                    if insight.telemetry_exception_id.is_some() {
                        exception_id = insight.telemetry_exception_id;
                    }
                }
            }
        }
        let fingerprint = if exception_id.is_none() && outside {
            external.target_exception_fingerprint.clone()
        } else {
            None
        };
        let exception = self
            .read_exception(fix, exception_id, fingerprint.as_deref())
            .await?;
        let Some((exception, own_fingerprint)) = exception.and_then(|exception| {
            let fingerprint = exception.fingerprint.clone()?;
            Some((exception, fingerprint))
        }) else {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "The exception this fix was opened for no longer exists, so it cannot be watched.",
                ),
                None,
            )
            .await?;
            return Ok(());
        };
        let watch_service_id = exception.primary_entity_id.or_else(|| {
            outside
                .then(|| uuid_of(external.target_service_id.as_deref()))
                .flatten()
        });
        let merged_at = fix.merged_at_of(run.now);
        let Some(shipped) = self
            .await_deploy(fix, run, watch_service_id, merged_at)
            .await?
        else {
            return Ok(());
        };
        // Its occurrences, and those of the exceptions merged into it, which count on it.
        let fingerprints = group_fingerprints(
            &self.pool,
            exception.project_id,
            &[(exception.id, own_fingerprint.clone())],
        )
        .await
        .remove(&exception.id)
        .unwrap_or_else(|| vec![own_fingerprint.clone()]);
        let since_service = if exception.primary_entity_id.is_none() {
            watch_service_id
        } else {
            None
        };
        let (since_deploy, baseline) = tokio::join!(
            self.count_occurrences_since_deploy(
                &exception,
                &fingerprints,
                &shipped,
                run.now,
                since_service
            ),
            self.count_occurrences(
                exception.project_id,
                &fingerprints,
                merged_at - Duration::days(FIX_PRODUCTION_THRESHOLDS.baseline_days),
                merged_at,
                None
            ),
        );
        let (since_deploy, baseline) = (since_deploy?, baseline?);
        let target = decide_watch_verdict(
            shipped.deployed_at,
            run.now,
            since_deploy,
            baseline,
            &shipped.label(),
        );
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: watch_service_id,
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &fingerprints,
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;
        match status {
            FixProductionStatus::Verified | FixProductionStatus::Regressed => {
                self.mark_exception(&exception, status == FixProductionStatus::Verified, run.now)
                    .await?;
                if let Some(insight_id) = insight_id {
                    self.mark_insight(fix, insight_id, status).await;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A pull request registered from outside, watched for the service's or its monitors'
    /// health after its deploy (`verifyExternalDeployGuardrail`): it waits for a deploy that
    /// contains its merge commit, then watches the service-wide error rate, p99 latency,
    /// exceptions and SLO burn until a regression is caught or the watch passes cleanly.
    pub(super) async fn verify_external_deploy_guardrail(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        external: ExternalWatch,
    ) -> Result<(), AiError> {
        let service_id = uuid_of(external.target_service_id.as_deref());
        let monitor_ids: Vec<Uuid> = external
            .target_monitor_ids
            .iter()
            .flatten()
            .filter_map(|id| uuid_of(id.as_str()))
            .collect();
        if service_id.is_none() && monitor_ids.is_empty() {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "This watched pull request names no service or monitor scope for deploy guardrail verification.",
                ),
                None,
            )
            .await?;
            return Ok(());
        }
        let merged_at = fix.merged_at_of(run.now);
        let Some(shipped) = self.await_deploy(fix, run, service_id, merged_at).await? else {
            return Ok(());
        };
        let label = shipped.label();
        let watch_hours = match external.guardrail_watch_hours {
            Some(hours) if hours.is_finite() => (hours + 0.5).floor().clamp(1.0, 168.0) as i64,
            _ => FIX_PRODUCTION_THRESHOLDS.min_watch_hours,
        };
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
        );
        let min_watch_ms = watch_hours * HOUR_IN_MS;
        let min_probe_ms = (MIN_AFTER_WINDOW_MINUTES * 60_000.0) as i64;
        let deploy = shipped.deploy();
        let (project_id, now) = (fix.project_id, run.now);
        let guard = |verdict: FixProductionVerdict| SideEffectGuardInput {
            verdict,
            project_id,
            service_id,
            monitor_ids: &monitor_ids,
            shipped: &deploy,
            now,
            exclude_exception_fingerprints: &[],
        };
        let verdict = if watched >= min_watch_ms {
            let candidate = FixProductionVerdict::new(
                FixProductionStatus::Verified,
                format!(
                    "No service-wide error, latency, exception, or SLO regression detected in the {} since {label} shipped this pull request.",
                    describe_duration(watched)
                ),
            );
            self.guard.guard_verdict(guard(candidate)).await.verdict
        } else {
            let mut early_regression = None;
            if watched >= min_probe_ms {
                let probe = self
                    .guard
                    .guard_verdict(guard(FixProductionVerdict::new(
                        FixProductionStatus::Verified,
                        "",
                    )))
                    .await
                    .verdict;
                if probe.status == FixProductionStatus::Regressed {
                    early_regression = Some(probe);
                }
            }
            early_regression.unwrap_or_else(|| {
                FixProductionVerdict::new(
                    FixProductionStatus::Watching,
                    format!(
                        "{} shipped this pull request; watching service-wide error rate, latency, exceptions, and SLO burn for {}.",
                        capitalize(&label),
                        describe_duration(min_watch_ms)
                    ),
                )
            })
        };
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await
    }

    /// A failing operation's fix, watched by its failure rate before the merge against after
    /// the deploy (`verifyOperationFailureFix`).
    pub(super) async fn verify_operation_failure_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        insight: Option<FixInsight>,
    ) -> Result<(), AiError> {
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<OperationFailureFixBaseline> = fix.baseline("operationFailure");
        if baseline.is_none() {
            let trace = insight
                .as_ref()
                .and_then(|insight| insight.evidence.as_ref())
                .and_then(|evidence| evidence.get("trace"));
            let service_id = insight
                .as_ref()
                .and_then(|insight| insight.telemetry_service_id)
                .or_else(|| {
                    uuid_of(
                        trace
                            .and_then(|trace| trace.get("serviceId"))
                            .and_then(Value::as_str),
                    )
                });
            let span_name = trace
                .and_then(|trace| trace.get("operationName"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string);
            let insight_id = insight.as_ref().and_then(|insight| insight.id);
            let (Some(insight_id), Some(service_id), Some(span_name)) =
                (insight_id, service_id, span_name)
            else {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The failing operation insight names no service or operation to watch in production.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            };
            let from = merged_at - Duration::days(OPERATION_FAILURE_FIX_THRESHOLDS.baseline_days);
            let window = FixTelemetryWindow {
                project_id: fix.project_id,
                service_id: Some(service_id),
                from,
                to: merged_at,
                version: None,
            };
            let measured = self
                .telemetry
                .measure_operation_failure(&window, &span_name)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans in the week before the merge could not be read in the 14 days after the fix merged, so whether failures fell cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = OperationFailureFixBaseline {
                service_id: service_id.to_string(),
                span_name: span_name.clone(),
                insight_id: Some(insight_id.to_string()),
                span_count: measure.span_count,
                failed_span_count: measure.failed_span_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "operationFailure", json!(measured_baseline))
                .await?;
            if let Some(thin) = decide_operation_failure_baseline(measure, &span_name) {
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
        let thresholds = OPERATION_FAILURE_FIX_THRESHOLDS;
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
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
            let measured: Result<OperationFailureMeasure, String> = async {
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
                    .measure_operation_failure(&window, &baseline.span_name)
                    .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The operation's spans since the deploy could not be read before the watch ended, so whether failures fell cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let target = decide_operation_failure_verdict(
            shipped.deployed_at,
            run.now,
            OperationFailureMeasure {
                span_count: baseline.span_count,
                failed_span_count: baseline.failed_span_count,
            },
            since_deploy,
            &shipped.label(),
            &baseline.span_name,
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

    /// A fix of missing stack traces, watched by whether the service's exceptions carry stack
    /// traces after the deploy (`verifyMissingStackTraceFix`).
    pub(super) async fn verify_missing_stack_trace_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        insight: Option<FixInsight>,
    ) -> Result<(), AiError> {
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<MissingStackTraceFixBaseline> = fix.baseline("missingStackTrace");
        if baseline.is_none() {
            let evidence = insight
                .as_ref()
                .and_then(|insight| insight.evidence.as_ref())
                .and_then(|evidence| evidence.get("exceptionStackTrace"));
            let service_id = insight
                .as_ref()
                .and_then(|insight| insight.telemetry_service_id)
                .or_else(|| {
                    uuid_of(
                        evidence
                            .and_then(|evidence| evidence.get("serviceId"))
                            .and_then(Value::as_str),
                    )
                });
            let insight_id = insight.as_ref().and_then(|insight| insight.id);
            let (Some(insight_id), Some(service_id)) = (insight_id, service_id) else {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The missing stack trace insight names no service to watch in production.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            };
            let from = merged_at - Duration::days(MISSING_STACK_TRACE_FIX_THRESHOLDS.baseline_days);
            let measured = self
                .telemetry
                .measure_service_stack_traces(fix.project_id, service_id, from, merged_at, None)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's exceptions in the week before the merge could not be read in the 14 days after the fix merged, so stack trace coverage cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = MissingStackTraceFixBaseline {
                service_id: service_id.to_string(),
                insight_id: Some(insight_id.to_string()),
                total_count: measure.total_count,
                with_stack_trace_count: measure.with_stack_trace_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "missingStackTrace", json!(measured_baseline))
                .await?;
            let service_label = insight
                .as_ref()
                .and_then(|insight| insight.service_name.as_deref())
                .map_or_else(|| "the service".to_string(), quote_name);
            if let Some(thin) = decide_missing_stack_trace_baseline(measure, &service_label) {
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
        let thresholds = MISSING_STACK_TRACE_FIX_THRESHOLDS;
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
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
            let measured: Result<MissingStackTraceMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, Some(service_id), &shipped, run.now)
                    .await?;
                self.telemetry
                    .measure_service_stack_traces(
                        fix.project_id,
                        service_id,
                        since_deploy_window_start(&shipped, version.as_deref()),
                        run.now,
                        version.as_deref(),
                    )
                    .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The service's exceptions since the deploy could not be read before the watch ended, so whether stack traces now arrive cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        let service_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(fix.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?
        .flatten();
        let target = decide_missing_stack_trace_verdict(
            shipped.deployed_at,
            run.now,
            MissingStackTraceMeasure {
                total_count: baseline.total_count,
                with_stack_trace_count: baseline.with_stack_trace_count,
            },
            since_deploy,
            &shipped.label(),
            &service_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map_or_else(|| "the service".to_string(), quote_name),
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
}
