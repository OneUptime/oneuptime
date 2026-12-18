//! The LogPattern check (Node's `LogFixWatch`, #13177): a merged log fix - of a
//! `LogErrorPattern`, a `LogNoisyPattern`, a `LogMissingLogging` or an `ErrorLogSpike` insight,
//! or an outside pull request naming a log problem - watched in production.
//!
//! The insight is read once, on the fix's first check, and the week before the merge measured
//! and kept (`productionBaseline.logPattern`). Then the deploy that ships it is found like any
//! fix's, and once it has run a day - about hourly after - the deployed fix's logs are measured
//! the same way, in the deploy's version when the service reports it, else after the rollout
//! grace, for [`decide_log_verdict`] to decide. A verified fix resolves its insight; a regressed
//! one reopens it.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::{
    database_error, since_deploy_window_start, text_column, to_iso, uuid_of, FixProductionVerifier,
    FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::log_verdict::{
    decide_log_baseline, decide_log_verdict, describe_log_subject, LogMeasure, LogPatternFixKind,
    LogVerdictInput, LOG_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::FixTelemetryWindow;
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::AiError;

/// What a log fix measured before its merge (`LogPatternFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPatternFixBaseline {
    pub kind: LogPatternFixKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
    pub matched_count: f64,
    pub total_count: f64,
    pub from: String,
    pub to: String,
}

/// What a log fix measures (`LogTarget`).
#[derive(Debug, Clone)]
struct LogTarget {
    kind: LogPatternFixKind,
    service_id: Option<Uuid>,
    service_name: Option<String>,
    pattern: Option<String>,
    search_text: Option<String>,
    operation_name: Option<String>,
    insight_id: Option<Uuid>,
}

/// The insight's log evidence, as the check reads it (`LogInsightEvidence`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogInsightEvidence {
    #[serde(default)]
    service_id: Option<String>,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    search_text: Option<String>,
    #[serde(default)]
    operation_name: Option<String>,
    /// What logging a `LogMissingLogging` insight found missing (`LogLoggingGap`).
    #[serde(default)]
    gap: Option<String>,
}

/// A text, none when empty.
fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

fn unverifiable(summary: &str) -> FixProductionVerdict {
    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary)
}

/// The hours a baseline's window spans, when its ends read back (`baselineHours`).
fn baseline_hours(baseline: &LogPatternFixBaseline) -> Option<f64> {
    let from = DateTime::parse_from_rfc3339(&baseline.from).ok()?;
    let to = DateTime::parse_from_rfc3339(&baseline.to).ok()?;
    (to > from).then(|| (to - from).num_milliseconds() as f64 / HOUR_IN_MS as f64)
}

impl FixProductionVerifier {
    /// A log fix's check (`LogFixWatch.verify`): its baseline once, then its deploy, then the
    /// deployed fix's logs measured the same way.
    pub(super) async fn verify_log_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = LOG_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<LogPatternFixBaseline> = fix.baseline("logPattern");
        if baseline.is_none() {
            let target = match self.log_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let from = merged_at - Duration::days(thresholds.baseline_days);
            let measured = self
                .measure_logs(
                    fix.project_id,
                    target.kind,
                    target.service_id,
                    target.pattern.as_deref(),
                    target.search_text.as_deref(),
                    target.operation_name.as_deref(),
                    from,
                    merged_at,
                    None,
                )
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The logs of the week before the merge could not be read in the 14 days after the fix merged, so whether the log issue improved cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = LogPatternFixBaseline {
                kind: target.kind,
                service_id: target.service_id.map(|id| id.to_string()),
                insight_id: target.insight_id.map(|id| id.to_string()),
                pattern: target.pattern.clone(),
                search_text: target.search_text.clone(),
                operation_name: target.operation_name.clone(),
                matched_count: measure.matched_count,
                total_count: measure.total_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "logPattern", json!(measured_baseline))
                .await?;
            let subject = describe_log_subject(
                target.kind,
                target.pattern.as_deref(),
                target.operation_name.as_deref(),
                target.service_name.as_deref(),
            );
            if let Some(thin) = decide_log_baseline(target.kind, measure, &subject) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }
        let Some(baseline) = baseline else {
            return Ok(());
        };
        let service_id = uuid_of(baseline.service_id.as_deref());
        let Some(shipped) = self.await_deploy(fix, run, service_id, merged_at).await? else {
            return Ok(());
        };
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
            let measured: Result<LogMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, service_id, &shipped, run.now)
                    .await?;
                self.measure_logs(
                    fix.project_id,
                    baseline.kind,
                    service_id,
                    baseline.pattern.as_deref(),
                    baseline.search_text.as_deref(),
                    baseline.operation_name.as_deref(),
                    since_deploy_window_start(&shipped, version.as_deref()),
                    run.now,
                    version,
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
                    "The logs since the deploy could not be read before the watch ended, so whether the log issue improved cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        // The service's name, only needed where the subject is named by it (`serviceNameOf`).
        let service_name = match (service_id, &baseline.pattern, &baseline.operation_name) {
            (Some(service_id), None, None) => {
                self.log_service_name(fix.project_id, service_id).await?
            }
            _ => None,
        };
        let target = decide_log_verdict(&LogVerdictInput {
            kind: baseline.kind,
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: LogMeasure {
                matched_count: baseline.matched_count,
                total_count: baseline.total_count,
            },
            baseline_hours: baseline_hours(&baseline),
            since_deploy,
            deploy_label: &shipped.label(),
            subject_label: &describe_log_subject(
                baseline.kind,
                baseline.pattern.as_deref(),
                baseline.operation_name.as_deref(),
                service_name.as_deref(),
            ),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id,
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

    /// A window of the logs, measured as the fix's kind is (`measureWindow`).
    #[allow(clippy::too_many_arguments)]
    async fn measure_logs(
        &self,
        project_id: Uuid,
        kind: LogPatternFixKind,
        service_id: Option<Uuid>,
        pattern: Option<&str>,
        search_text: Option<&str>,
        operation_name: Option<&str>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<String>,
    ) -> Result<LogMeasure, String> {
        let nothing = LogMeasure::default();
        if to <= from {
            return Ok(nothing);
        }
        let window = FixTelemetryWindow {
            project_id,
            service_id,
            from,
            to,
            version,
        };
        match kind {
            LogPatternFixKind::ErrorPattern => {
                self.telemetry
                    .measure_error_logs(&window, search_text, pattern)
                    .await
            }
            LogPatternFixKind::ErrorLogSpike => {
                self.telemetry.measure_error_logs(&window, None, None).await
            }
            LogPatternFixKind::NoisyPattern => match service_id {
                Some(service_id) => {
                    self.telemetry
                        .measure_noisy_log(&window, service_id, search_text, pattern)
                        .await
                }
                None => Ok(nothing),
            },
            LogPatternFixKind::NoTraceContext => match service_id {
                Some(_) => self.telemetry.measure_log_trace_context(&window).await,
                None => Ok(nothing),
            },
            LogPatternFixKind::SilentFailures => match (service_id, operation_name) {
                (Some(service_id), Some(operation)) => {
                    self.telemetry
                        .measure_silent_failures(&window, service_id, operation)
                        .await
                }
                _ => Ok(nothing),
            },
        }
    }

    /// The service's name, in the fix's project.
    async fn log_service_name(
        &self,
        project_id: Uuid,
        service_id: Uuid,
    ) -> Result<Option<String>, AiError> {
        let row = sqlx::query(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.and_then(|row| text_column(&row, "name")))
    }

    /// What the log fix measures, or the verdict that it cannot be measured (`readTarget`).
    async fn log_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<LogTarget, FixProductionVerdict>, AiError> {
        let run = self.read_run(fix).await?;
        let external: Option<super::ExternalWatch> = fix.baseline("externalWatch");
        if let (None, Some(watch)) = (&run, &external) {
            if watch.target_insight_id.as_deref().is_none_or(str::is_empty) {
                return Ok(self.outside_log_target(fix.project_id, watch).await?);
            }
        }
        if run.is_none() && external.is_none() {
            return Ok(Err(unverifiable(
                "The task that opened this fix no longer exists, so the log issue it fixed cannot be measured.",
            )));
        }
        let insight_id = run.as_ref().and_then(|run| run.insight_id).or_else(|| {
            external
                .as_ref()
                .and_then(|watch| uuid_of(watch.target_insight_id.as_deref()))
        });
        let Some(insight_id) = insight_id else {
            return Ok(Err(unverifiable(
                "The task that opened this fix names no log insight, so it cannot be verified.",
            )));
        };
        let Some(insight) = self
            .read_insight(fix, insight_id)
            .await?
            .filter(|insight| insight.id.is_some())
        else {
            return Ok(Err(unverifiable(
                "The log insight this fix was opened for no longer exists, so it cannot be verified.",
            )));
        };
        let insight_type = insight.insight_type.as_deref().unwrap_or_default();
        if insight_type == "ErrorLogSpike" {
            return Ok(Ok(LogTarget {
                kind: LogPatternFixKind::ErrorLogSpike,
                service_id: insight.telemetry_service_id,
                service_name: insight.service_name.clone(),
                pattern: None,
                search_text: None,
                operation_name: None,
                insight_id: insight.id,
            }));
        }
        let evidence: Option<LogInsightEvidence> = insight
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.get("log"))
            .filter(|log| log.is_object())
            .and_then(|log| serde_json::from_value(log.clone()).ok());
        let service_id = insight.telemetry_service_id.or_else(|| {
            evidence
                .as_ref()
                .and_then(|evidence| uuid_of(evidence.service_id.as_deref()))
        });
        let (Some(service_id), Some(evidence)) = (service_id, evidence) else {
            return Ok(Err(unverifiable(
                "The log insight this fix was opened for names no service or evidence, so it cannot be verified.",
            )));
        };
        let pattern = non_empty(evidence.pattern.as_deref());
        let search_text = non_empty(evidence.search_text.as_deref());
        let target = |kind, operation_name: Option<String>| LogTarget {
            kind,
            service_id: Some(service_id),
            service_name: insight.service_name.clone(),
            pattern: pattern.clone(),
            search_text: search_text.clone(),
            operation_name,
            insight_id: insight.id,
        };
        Ok(match insight_type {
            "LogErrorPattern" | "LogNoisyPattern" => {
                let (kind, missing) = if insight_type == "LogErrorPattern" {
                    (
                        LogPatternFixKind::ErrorPattern,
                        "The error log insight names no log pattern to watch in production.",
                    )
                } else {
                    (
                        LogPatternFixKind::NoisyPattern,
                        "The noisy log insight names no log pattern to watch in production.",
                    )
                };
                if pattern.is_none() && search_text.is_none() {
                    Err(unverifiable(missing))
                } else {
                    Ok(target(kind, None))
                }
            }
            "LogMissingLogging" => {
                if evidence.gap.as_deref() == Some("SilentFailures") {
                    match non_empty(evidence.operation_name.as_deref()) {
                        Some(operation) => Ok(LogTarget {
                            pattern: None,
                            search_text: None,
                            ..target(LogPatternFixKind::SilentFailures, Some(operation))
                        }),
                        None => Err(unverifiable(
                            "The missing-logging insight names no failing operation to watch in production.",
                        )),
                    }
                } else {
                    Ok(LogTarget {
                        pattern: None,
                        search_text: None,
                        ..target(LogPatternFixKind::NoTraceContext, None)
                    })
                }
            }
            _ => Err(unverifiable(
                "The insight this fix was opened for is not a log problem that can be verified.",
            )),
        })
    }

    /// What an outside pull request names to watch in the logs (`readTarget`'s first branch).
    async fn outside_log_target(
        &self,
        project_id: Uuid,
        watch: &super::ExternalWatch,
    ) -> Result<Result<LogTarget, FixProductionVerdict>, AiError> {
        let pattern = non_empty(watch.target_log_pattern.as_deref());
        let search_text = non_empty(watch.target_log_search_text.as_deref());
        let operation_name = non_empty(watch.target_span_name.as_deref());
        let kind = watch
            .target_log_kind
            .as_deref()
            .and_then(LogPatternFixKind::parse)
            .unwrap_or(if pattern.is_some() || search_text.is_some() {
                LogPatternFixKind::ErrorPattern
            } else if operation_name.is_some() {
                LogPatternFixKind::SilentFailures
            } else {
                LogPatternFixKind::ErrorLogSpike
            });
        let service_id = uuid_of(watch.target_service_id.as_deref());
        let service_name = match service_id {
            Some(service_id) => self.log_service_name(project_id, service_id).await?,
            None => None,
        };
        let needs_service = matches!(
            kind,
            LogPatternFixKind::NoisyPattern
                | LogPatternFixKind::NoTraceContext
                | LogPatternFixKind::SilentFailures
        );
        if needs_service && service_id.is_none() {
            return Ok(Err(unverifiable(
                "This watched pull request names no service for the requested log check.",
            )));
        }
        if matches!(
            kind,
            LogPatternFixKind::ErrorPattern | LogPatternFixKind::NoisyPattern
        ) && pattern.is_none()
            && search_text.is_none()
        {
            return Ok(Err(unverifiable(
                "This watched pull request names no log pattern or search text to watch in production.",
            )));
        }
        if kind == LogPatternFixKind::SilentFailures && operation_name.is_none() {
            return Ok(Err(unverifiable(
                "This watched pull request names no operation for silent-failure log verification.",
            )));
        }
        Ok(Ok(LogTarget {
            kind,
            service_id,
            service_name,
            pattern,
            search_text,
            operation_name,
            insight_id: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_baseline_spans_the_hours_its_ends_say() {
        let baseline = LogPatternFixBaseline {
            kind: LogPatternFixKind::ErrorLogSpike,
            service_id: None,
            insight_id: None,
            pattern: None,
            search_text: None,
            operation_name: None,
            matched_count: 0.0,
            total_count: 0.0,
            from: "2026-11-01T00:00:00.000Z".to_string(),
            to: "2026-11-08T00:00:00.000Z".to_string(),
        };
        assert_eq!(baseline_hours(&baseline), Some(168.0));
        let backwards = LogPatternFixBaseline {
            from: baseline.to.clone(),
            to: baseline.from.clone(),
            ..baseline.clone()
        };
        assert_eq!(baseline_hours(&backwards), None);
        assert_eq!(
            serde_json::to_value(&baseline).ok(),
            Some(json!({
                "kind": "ErrorLogSpike", "matchedCount": 0.0, "totalCount": 0.0,
                "from": "2026-11-01T00:00:00.000Z", "to": "2026-11-08T00:00:00.000Z",
            }))
        );
    }
}
