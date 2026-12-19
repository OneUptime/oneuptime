//! The MetricHealth check (Node's `MetricFixWatch`, #13177): a merged metric fix - of a
//! `MetricHighCardinality`, a `MetricHistogramBuckets`, a `MetricMissingMetrics`, a
//! `MetricMissingRequestMetrics` or a `MetricDrift` insight, or an outside pull request naming a
//! metric problem - watched in production.
//!
//! The insight is read once, on the fix's first check, and measured before the merge - over the
//! day before it for a cardinality fix, so its distinct counts compare with an equal day after
//! the deploy, else over the week - and kept (`productionBaseline.metricHealth`). Then the
//! deploy that ships it is found like any fix's, and once it has run a day - about hourly after
//! - the deployed fix's metrics are measured the same way, in the deploy's version when the
//! service reports it, for [`decide_metric_verdict`] to decide. A verified fix resolves its
//! insight; a regressed one reopens it.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    database_error, since_deploy_window_start, text_column, to_iso, uuid_of, FixProductionVerifier,
    FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::metric_verdict::{
    decide_metric_baseline, decide_metric_verdict, describe_metric_subject,
    measure_histogram_shape, MetricHealthFixKind, MetricMeasure, MetricVerdictInput,
    METRIC_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::FixTelemetryWindow;
use crate::code_fix::fix_production::telemetry_verdict::TelemetryFixSignal;
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::insight_scan::metric_insight::{
    pick_histogram_reading, request_metric_prefixes, MetricInsightWindow, MetricShapeReading,
};
use crate::insight_scan::metrics::{ClickHouseMetricReads, MetricReads, MetricSeriesKey};
use crate::AiError;

/// What a metric fix measured before its merge (`MetricHealthFixBaseline`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricHealthFixBaseline {
    pub kind: MetricHealthFixKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket_problem: Option<String>,
    pub baseline_value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_value: Option<f64>,
    pub sample_count: f64,
    /// Kept only when true, as Node keeps it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_no_buckets: bool,
    pub from: String,
    pub to: String,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

/// What a metric fix measures (`MetricTarget`).
#[derive(Debug, Clone)]
struct MetricTarget {
    kind: MetricHealthFixKind,
    service_id: Option<Uuid>,
    service_name: Option<String>,
    metric_name: Option<String>,
    attribute_key: Option<String>,
    name_pattern: Option<String>,
    bucket_problem: Option<String>,
    target_value: Option<f64>,
    insight_id: Option<Uuid>,
}

impl MetricTarget {
    /// A target of `kind`, nothing named yet.
    fn of(kind: MetricHealthFixKind) -> Self {
        Self {
            kind,
            service_id: None,
            service_name: None,
            metric_name: None,
            attribute_key: None,
            name_pattern: None,
            bucket_problem: None,
            target_value: None,
            insight_id: None,
        }
    }
}

/// What of a Metrics lane insight's evidence the check reads (`MetricInsightEvidence`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetricEvidence {
    #[serde(default)]
    service_id: Option<String>,
    #[serde(default)]
    shape: Option<String>,
    #[serde(default)]
    metric_name: Option<String>,
    #[serde(default)]
    attribute_key: Option<String>,
    #[serde(default)]
    name_pattern: Option<String>,
    #[serde(default)]
    bucket_problem: Option<String>,
}

/// What of a `MetricDrift` insight's evidence the check reads (`MetricDriftInsightEvidence`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetricDriftEvidence {
    #[serde(default)]
    metric_name: Option<String>,
    #[serde(default)]
    primary_entity_id: Option<String>,
    #[serde(default)]
    prior_week_mean: Option<f64>,
}

/// A text, none when empty.
fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

fn unverifiable(summary: &str) -> FixProductionVerdict {
    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary)
}

/// The object an insight's evidence keeps under `key`.
fn evidence_of<T: for<'de> Deserialize<'de>>(evidence: Option<&Value>, key: &str) -> Option<T> {
    evidence
        .and_then(|evidence| evidence.get(key))
        .filter(|value| value.is_object())
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

impl FixProductionVerifier {
    /// A metric fix's check (`MetricFixWatch.verify`): its baseline once, then its deploy, then
    /// the deployed fix's metrics measured the same way.
    pub(super) async fn verify_metric_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let thresholds = METRIC_FIX_THRESHOLDS;
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<MetricHealthFixBaseline> = fix.baseline("metricHealth");
        if baseline.is_none() {
            let target = match self.metric_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };
            let kind = target.kind;
            let from = if kind.is_cardinality() {
                merged_at - Duration::hours(thresholds.cardinality_window_hours)
            } else {
                merged_at - Duration::days(thresholds.baseline_days)
            };
            let measured = self
                .measure_metrics(
                    fix.project_id,
                    kind,
                    target.service_id,
                    target.metric_name.as_deref(),
                    target.attribute_key.as_deref(),
                    target.name_pattern.as_deref(),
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
                    "The metric baseline before the merge could not be read in the 14 days after the fix merged, so whether the metric issue improved cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            let measured_baseline = MetricHealthFixBaseline {
                kind,
                service_id: target.service_id.map(|id| id.to_string()),
                insight_id: target.insight_id.map(|id| id.to_string()),
                metric_name: target.metric_name.clone(),
                attribute_key: target.attribute_key.clone(),
                name_pattern: target.name_pattern.clone(),
                bucket_problem: target.bucket_problem.clone(),
                baseline_value: measure.value,
                target_value: target.target_value,
                sample_count: measure.sample_count,
                has_no_buckets: measure.has_no_buckets == Some(true),
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "metricHealth", json!(measured_baseline))
                .await?;
            let subject = describe_metric_subject(
                kind,
                target.metric_name.as_deref(),
                target.attribute_key.as_deref(),
                target.name_pattern.as_deref(),
                target.service_name.as_deref(),
            );
            if let Some(thin) = decide_metric_baseline(kind, measure, target.target_value, &subject)
            {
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
            let measured: Result<MetricMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, service_id, &shipped, run.now)
                    .await?;
                let since_start = since_deploy_window_start(&shipped, version.as_deref());
                // A cardinality fix reads its latest day only, as long as its baseline's.
                let from = if baseline.kind.is_cardinality() {
                    since_start.max(run.now - Duration::hours(thresholds.cardinality_window_hours))
                } else {
                    since_start
                };
                self.measure_metrics(
                    fix.project_id,
                    baseline.kind,
                    service_id,
                    baseline.metric_name.as_deref(),
                    baseline.attribute_key.as_deref(),
                    baseline.name_pattern.as_deref(),
                    from,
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
                    "The metric data since the deploy could not be read before the watch ended, so whether the fix improved it cannot be told.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }
        // The service's name, only needed where the subject is named by it (`serviceNameOf`).
        let service_name = match (service_id, &baseline.metric_name, &baseline.name_pattern) {
            (Some(service_id), None, None) => {
                self.metric_service_name(fix.project_id, service_id).await?
            }
            _ => None,
        };
        let target = decide_metric_verdict(&MetricVerdictInput {
            kind: baseline.kind,
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: MetricMeasure {
                value: baseline.baseline_value,
                sample_count: baseline.sample_count,
                has_no_buckets: baseline.has_no_buckets.then_some(true),
            },
            target_value: baseline.target_value,
            since_deploy,
            deploy_label: &shipped.label(),
            subject_label: &describe_metric_subject(
                baseline.kind,
                baseline.metric_name.as_deref(),
                baseline.attribute_key.as_deref(),
                baseline.name_pattern.as_deref(),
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

    /// A window of the metrics, measured as the fix's kind is (`measureWindow`).
    #[allow(clippy::too_many_arguments)]
    async fn measure_metrics(
        &self,
        project_id: Uuid,
        kind: MetricHealthFixKind,
        service_id: Option<Uuid>,
        metric_name: Option<&str>,
        attribute_key: Option<&str>,
        name_pattern: Option<&str>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<String>,
    ) -> Result<MetricMeasure, String> {
        let nothing = MetricMeasure::of(0.0, 0.0);
        if to <= from {
            return Ok(nothing);
        }
        let reads = ClickHouseMetricReads {
            pool: &self.pool,
            clickhouse: &self.clickhouse,
        };
        let range = MetricInsightWindow {
            start: from,
            end: to,
        };
        let window = FixTelemetryWindow {
            project_id,
            service_id,
            from,
            to,
            version,
        };
        match kind {
            MetricHealthFixKind::HighCardinalityAttribute => {
                let (Some(service_id), Some(metric_name), Some(attribute_key)) =
                    (service_id, metric_name, attribute_key)
                else {
                    return Ok(nothing);
                };
                let key = [MetricSeriesKey {
                    metric_name: metric_name.to_string(),
                    service_id: service_id.to_string(),
                }];
                let (shapes, attributes) = tokio::join!(
                    reads.metric_shapes(project_id, range, &key),
                    reads.metric_attribute_cardinality(project_id, range, &key, 1.0, 1),
                );
                let sample_count = shapes?.iter().map(|row| row.reading.data_point_count).sum();
                let value = attributes?
                    .iter()
                    .find(|row| row.reading.key == attribute_key)
                    .map_or(0.0, |row| row.reading.value_count);
                Ok(MetricMeasure::of(value, sample_count))
            }
            MetricHealthFixKind::HighCardinalityName => match (service_id, name_pattern) {
                (Some(_), Some(name_pattern)) => {
                    self.telemetry
                        .measure_exploded_metric_names(&window, name_pattern)
                        .await
                }
                _ => Ok(nothing),
            },
            MetricHealthFixKind::HistogramBuckets => {
                let (Some(service_id), Some(metric_name)) = (service_id, metric_name) else {
                    return Ok(nothing);
                };
                let shapes = reads
                    .metric_shapes(
                        project_id,
                        range,
                        &[MetricSeriesKey {
                            metric_name: metric_name.to_string(),
                            service_id: service_id.to_string(),
                        }],
                    )
                    .await?;
                let readings: Vec<MetricShapeReading> =
                    shapes.into_iter().map(|row| row.reading).collect();
                Ok(measure_histogram_shape(pick_histogram_reading(&readings)))
            }
            MetricHealthFixKind::MissingMetrics | MetricHealthFixKind::MissingRequestMetrics => {
                if service_id.is_none() {
                    return Ok(nothing);
                }
                let prefixes = if kind == MetricHealthFixKind::MissingRequestMetrics {
                    request_metric_prefixes()
                } else {
                    Vec::new()
                };
                let (metrics, signals) = tokio::join!(
                    self.telemetry.measure_service_metrics(&window, &prefixes),
                    self.telemetry
                        .count_signals(&window, &[TelemetryFixSignal::Spans]),
                );
                Ok(MetricMeasure::of(metrics?, signals?.spans as f64))
            }
            MetricHealthFixKind::MetricDrift => match metric_name {
                Some(metric_name) => {
                    self.telemetry
                        .measure_metric_mean(&window, metric_name)
                        .await
                }
                None => Ok(nothing),
            },
        }
    }

    /// The service's name, in the fix's project.
    async fn metric_service_name(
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

    /// What the metric fix measures, or the verdict that it cannot be measured (`readTarget`).
    async fn metric_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<MetricTarget, FixProductionVerdict>, AiError> {
        let run = self.read_run(fix).await?;
        let external: Option<super::ExternalWatch> = fix.baseline("externalWatch");
        if let (None, Some(watch)) = (&run, &external) {
            if watch.target_insight_id.as_deref().is_none_or(str::is_empty) {
                return self.outside_metric_target(fix.project_id, watch).await;
            }
        }
        if run.is_none() && external.is_none() {
            return Ok(Err(unverifiable(
                "The task that opened this fix no longer exists, so the metric issue it fixed cannot be measured.",
            )));
        }
        let insight_id = run.as_ref().and_then(|run| run.insight_id).or_else(|| {
            external
                .as_ref()
                .and_then(|watch| uuid_of(watch.target_insight_id.as_deref()))
        });
        let Some(insight_id) = insight_id else {
            return Ok(Err(unverifiable(
                "The task that opened this fix names no metric insight, so it cannot be verified.",
            )));
        };
        let Some(insight) = self
            .read_insight(fix, insight_id)
            .await?
            .filter(|insight| insight.id.is_some())
        else {
            return Ok(Err(unverifiable(
                "The metric insight this fix was opened for no longer exists, so it cannot be verified.",
            )));
        };
        let insight_type = insight.insight_type.as_deref().unwrap_or_default();
        let target = |kind| MetricTarget {
            service_name: insight.service_name.clone(),
            insight_id: insight.id,
            ..MetricTarget::of(kind)
        };
        if insight_type == "MetricDrift" {
            let drift: Option<MetricDriftEvidence> =
                evidence_of(insight.evidence.as_ref(), "metricDrift");
            let metric_name = drift
                .as_ref()
                .and_then(|drift| non_empty(drift.metric_name.as_deref()))
                .or_else(|| non_empty(insight.metric_name.as_deref()));
            let (Some(metric_name), Some(drift)) = (metric_name, drift) else {
                return Ok(Err(unverifiable(
                    "The metric drift insight carries no metric name or prior baseline, so recovery cannot be verified.",
                )));
            };
            return Ok(Ok(MetricTarget {
                service_id: insight
                    .telemetry_service_id
                    .or_else(|| uuid_of(drift.primary_entity_id.as_deref())),
                metric_name: Some(metric_name),
                target_value: drift.prior_week_mean,
                ..target(MetricHealthFixKind::MetricDrift)
            }));
        }
        let evidence: Option<MetricEvidence> = evidence_of(insight.evidence.as_ref(), "metric");
        let service_id = insight.telemetry_service_id.or_else(|| {
            evidence
                .as_ref()
                .and_then(|evidence| uuid_of(evidence.service_id.as_deref()))
        });
        let (Some(service_id), Some(evidence)) = (service_id, evidence) else {
            return Ok(Err(unverifiable(
                "The metric insight this fix was opened for names no service or evidence, so it cannot be verified.",
            )));
        };
        let metric_name = non_empty(evidence.metric_name.as_deref())
            .or_else(|| non_empty(insight.metric_name.as_deref()));
        let served = |kind| MetricTarget {
            service_id: Some(service_id),
            ..target(kind)
        };
        Ok(match insight_type {
            "MetricHighCardinality" => {
                if evidence.shape.as_deref() == Some("Name") {
                    match non_empty(evidence.name_pattern.as_deref()) {
                        Some(name_pattern) => Ok(MetricTarget {
                            name_pattern: Some(name_pattern),
                            ..served(MetricHealthFixKind::HighCardinalityName)
                        }),
                        None => Err(unverifiable(
                            "The high-cardinality insight names no metric name pattern to watch in production.",
                        )),
                    }
                } else {
                    match (metric_name, non_empty(evidence.attribute_key.as_deref())) {
                        (Some(metric_name), Some(attribute_key)) => Ok(MetricTarget {
                            metric_name: Some(metric_name),
                            attribute_key: Some(attribute_key),
                            ..served(MetricHealthFixKind::HighCardinalityAttribute)
                        }),
                        _ => Err(unverifiable(
                            "The high-cardinality insight names no metric or attribute key to watch in production.",
                        )),
                    }
                }
            }
            "MetricHistogramBuckets" => match metric_name {
                Some(metric_name) => Ok(MetricTarget {
                    metric_name: Some(metric_name),
                    bucket_problem: non_empty(evidence.bucket_problem.as_deref()),
                    ..served(MetricHealthFixKind::HistogramBuckets)
                }),
                None => Err(unverifiable(
                    "The histogram bucket insight names no metric to watch in production.",
                )),
            },
            "MetricMissingMetrics" => Ok(served(MetricHealthFixKind::MissingMetrics)),
            "MetricMissingRequestMetrics" => Ok(served(MetricHealthFixKind::MissingRequestMetrics)),
            _ => Err(unverifiable(
                "The insight this fix was opened for is not a metric problem that can be verified.",
            )),
        })
    }

    /// What an outside pull request names to watch in the metrics (`readTarget`'s first
    /// branch).
    async fn outside_metric_target(
        &self,
        project_id: Uuid,
        watch: &super::ExternalWatch,
    ) -> Result<Result<MetricTarget, FixProductionVerdict>, AiError> {
        let Some(kind) = watch
            .target_metric_kind
            .as_deref()
            .and_then(MetricHealthFixKind::parse)
        else {
            return Ok(Err(unverifiable(
                "This watched pull request names no metric health check kind to verify in production.",
            )));
        };
        let service_id = uuid_of(watch.target_service_id.as_deref());
        let service_name = match service_id {
            Some(service_id) => self.metric_service_name(project_id, service_id).await?,
            None => None,
        };
        let metric_name = non_empty(watch.target_metric_name.as_deref());
        let attribute_key = non_empty(watch.target_metric_attribute_key.as_deref());
        let name_pattern = non_empty(watch.target_metric_name_pattern.as_deref());
        if kind != MetricHealthFixKind::MetricDrift && service_id.is_none() {
            return Ok(Err(unverifiable(
                "This watched pull request names no service for the requested metric check.",
            )));
        }
        if kind == MetricHealthFixKind::HighCardinalityAttribute
            && (metric_name.is_none() || attribute_key.is_none())
        {
            return Ok(Err(unverifiable(
                "This watched pull request names no metric or attribute key for high-cardinality verification.",
            )));
        }
        if kind == MetricHealthFixKind::HighCardinalityName && name_pattern.is_none() {
            return Ok(Err(unverifiable(
                "This watched pull request names no metric name pattern for high-cardinality verification.",
            )));
        }
        if matches!(
            kind,
            MetricHealthFixKind::HistogramBuckets | MetricHealthFixKind::MetricDrift
        ) && metric_name.is_none()
        {
            return Ok(Err(unverifiable(
                "This watched pull request names no metric name for production verification.",
            )));
        }
        Ok(Ok(MetricTarget {
            kind,
            service_id,
            service_name,
            metric_name,
            attribute_key,
            name_pattern,
            bucket_problem: non_empty(watch.target_metric_bucket_problem.as_deref()),
            target_value: watch.target_metric_target_value,
            insight_id: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_baseline_is_kept_as_node_keeps_it() {
        let baseline = MetricHealthFixBaseline {
            kind: MetricHealthFixKind::HistogramBuckets,
            service_id: Some("7f0c8e0e-6f2c-4f6b-9d0a-6f9b8f6f2a11".to_string()),
            insight_id: None,
            metric_name: Some("db.query.duration".to_string()),
            attribute_key: None,
            name_pattern: None,
            bucket_problem: Some("NoBuckets".to_string()),
            baseline_value: 100.0,
            target_value: None,
            sample_count: 2000.0,
            has_no_buckets: true,
            from: "2026-11-01T00:00:00.000Z".to_string(),
            to: "2026-11-08T00:00:00.000Z".to_string(),
        };
        let kept = serde_json::to_value(&baseline).ok();
        assert_eq!(
            kept,
            Some(json!({
                "kind": "HistogramBuckets",
                "serviceId": "7f0c8e0e-6f2c-4f6b-9d0a-6f9b8f6f2a11",
                "metricName": "db.query.duration",
                "bucketProblem": "NoBuckets",
                "baselineValue": 100.0,
                "sampleCount": 2000.0,
                "hasNoBuckets": true,
                "from": "2026-11-01T00:00:00.000Z",
                "to": "2026-11-08T00:00:00.000Z",
            }))
        );
        let read: Option<MetricHealthFixBaseline> =
            kept.and_then(|kept| serde_json::from_value(kept).ok());
        assert_eq!(read, Some(baseline.clone()));
        let healthy = MetricHealthFixBaseline {
            has_no_buckets: false,
            ..baseline
        };
        assert_eq!(
            serde_json::to_value(&healthy)
                .ok()
                .and_then(|kept| kept.get("hasNoBuckets").cloned()),
            None
        );
    }

    #[test]
    fn an_insights_evidence_is_read_from_its_key() {
        let evidence = json!({
            "metric": { "serviceId": "a", "shape": "Name", "namePattern": "job.{id}.duration" },
            "metricDrift": { "metricName": "jvm.memory.used", "priorWeekMean": 20.5 },
        });
        let metric: Option<MetricEvidence> = evidence_of(Some(&evidence), "metric");
        assert_eq!(
            metric.and_then(|metric| metric.name_pattern),
            Some("job.{id}.duration".to_string())
        );
        let drift: Option<MetricDriftEvidence> = evidence_of(Some(&evidence), "metricDrift");
        assert_eq!(drift.and_then(|drift| drift.prior_week_mean), Some(20.5));
        let none: Option<MetricEvidence> = evidence_of(Some(&json!({ "metric": "x" })), "metric");
        assert!(none.is_none());
    }
}
