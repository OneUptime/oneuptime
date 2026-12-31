//! What an SLO measures as it is set up now, and what it lacks to be measured.

use super::{metric_problem, validate_target_percentage};
use crate::pg_store::{failed, id_of};
use crate::slo_evaluator::event_accumulation_fingerprint;
use crate::state::{SliType, SloRecord};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_model_hooks::service_hours::ServiceHours;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// From a time to just before another.
pub(super) type Span = (DateTime<Utc>, DateTime<Utc>);

/// Why an SLO cannot be measured (`SloMonthlyReportUnavailableReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Unmeasurable {
    NoMonitors,
    NoServices,
    NoServicesForMetric,
    /// With what the metric lacks for its events to be counted.
    NoMetric(String),
    NoLatencyThreshold,
    NotMeasured,
    TargetOutOfRange,
}

impl Unmeasurable {
    /// The reason as the API names it.
    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::NoMonitors => "NoMonitors",
            Self::NoServices => "NoServices",
            Self::NoServicesForMetric => "NoServicesForMetric",
            Self::NoMetric(_) => "NoMetric",
            Self::NoLatencyThreshold => "NoLatencyThreshold",
            Self::NotMeasured => "NotMeasured",
            Self::TargetOutOfRange => "TargetOutOfRange",
        }
    }

    /// What a monthly report says instead of its months: what is missing, and what to do about
    /// it.
    pub(super) const fn report_message(&self) -> &'static str {
        match self {
            Self::NoMonitors => "No monitors are attached to this SLO, so there is nothing to report. Attach monitors, or add a monitor rule, first.",
            Self::NoServices => "This SLO measures requests, but no services are chosen, so there is nothing to report. Choose the services whose requests it measures first.",
            Self::NoServicesForMetric => "This SLO measures a metric, but no services are chosen, so there is nothing to report. Choose the services whose metric it measures first.",
            Self::NoMetric(_) => "This Metric SLO has no metric it can count, so there is nothing to report. Choose its metric, and how its good events are told apart, first.",
            Self::NoLatencyThreshold => "This Request Latency SLO has no latency threshold, so no request can be counted as fast enough. Set its latency threshold first.",
            Self::NotMeasured => "OneUptime does not measure this SLO's SLI type, so there is nothing to report. Choose Monitor Uptime, Request Success, Request Latency or Metric.",
            Self::TargetOutOfRange => "This SLO's target is outside the valid range - it must be greater than 0 and below 100 - so no month can be judged against it. Set a target such as 99.9 first.",
        }
    }

    /// What a release check is refused with (`SLO_RELEASE_CHECK_MEASUREMENT_ERRORS`), so that a
    /// rollout tool stops on a clear error and not on a guess.
    pub(super) fn check_message(&self) -> &str {
        match self {
            Self::NoMonitors => "No monitors are attached to this SLO, so there is nothing to check. Attach monitors, or add a monitor rule, first.",
            Self::NoServices => "This SLO measures requests, but no services are chosen, so there are no requests to check. Choose the services whose requests it measures first.",
            Self::NoServicesForMetric => "This SLO measures a metric, but no services are chosen, so there are no events to check. Choose the services whose metric it measures first.",
            Self::NoMetric(problem) => problem,
            Self::NoLatencyThreshold => "This Request Latency SLO has no latency threshold, so no request can be checked as fast enough. Set its latency threshold first.",
            Self::NotMeasured => "This SLO's SLI type is not one OneUptime measures, so there is nothing to check. Choose Monitor Uptime, Request Success, Request Latency or Metric.",
            Self::TargetOutOfRange => "This SLO's target is outside the valid range - it must be greater than 0 and below 100 - so its burn rate cannot be measured. Set a target such as 99.9 first.",
        }
    }
}

/// Why `slo` cannot be measured, if it cannot: as its row and its services say, and without a
/// database as the record alone says.
pub(super) fn unmeasurable(setup: Option<&SloSetup>, slo: &SloRecord) -> Option<Unmeasurable> {
    if let Some(reason) = setup.and_then(SloSetup::lacks) {
        return Some(reason);
    }
    if slo.sli_type == SliType::Metric {
        if let Some(problem) = metric_problem(slo.metric_query_config.as_ref()) {
            return Some(Unmeasurable::NoMetric(problem));
        }
    }
    if !slo.sli_type.is_event_sli() && slo.monitor_ids.is_empty() {
        return Some(Unmeasurable::NoMonitors);
    }
    validate_target_percentage(slo.target_percentage)
        .is_err()
        .then_some(Unmeasurable::TargetOutOfRange)
}

/// What an SLO measures, and which time was counted for it, as its row and its services say.
#[derive(Debug)]
pub(crate) struct SloSetup {
    /// The SLI type as the SLO names it, which may be one this server does not measure.
    pub(super) sli_type: String,
    /// The IDs of the services whose requests or metric it counts.
    pub(crate) services: Vec<String>,
    /// How many milliseconds a request of a Request Latency SLO may take.
    pub(crate) latency_threshold_ms: Option<f64>,
    /// Which requests it counts, when it does not count them all.
    pub(crate) request_filter: Option<String>,
    metric: Option<Value>,
    /// The hours it is measured over; `None` around the clock.
    pub(super) service_hours: Option<ServiceHours>,
    first_counted: Option<DateTime<Utc>>,
    counted_until: Option<DateTime<Utc>>,
    counted_for: Option<String>,
}

impl SloSetup {
    /// `None` without a database, where the record is all there is.
    pub(super) async fn load(
        pool: Option<&PgPool>,
        slo: &SloRecord,
    ) -> Result<Option<Self>, PlatformError> {
        let Some(pool) = pool else {
            return Ok(None);
        };
        let not_found =
            || PlatformError::NotFound("Service Level Objective not found.".to_string());
        let (Some(project_id), Some(slo_id)) = (id_of(&slo.project_id), id_of(&slo.id)) else {
            return Err(not_found());
        };
        let row = sqlx::query(
            r#"SELECT "sliType", "requestFilter", "metricQueryConfig",
                      "latencyThresholdInMilliseconds"::float8 AS "latencyThreshold",
                      "firstAccumulatedBucketStartAt", "lastAccumulatedBucketEndAt",
                      "eventAccumulationFingerprint",
                      "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId",
                      ARRAY(SELECT "serviceId" FROM "ServiceLevelObjectiveService"
                            WHERE "serviceLevelObjectiveId" = $1) AS "serviceIds"
               FROM "ServiceLevelObjective"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
        .ok_or_else(not_found)?;
        Ok(Some(Self {
            sli_type: row.try_get("sliType").map_err(failed)?,
            services: row
                .try_get::<Vec<Uuid>, _>("serviceIds")
                .map_err(failed)?
                .iter()
                .map(Uuid::to_string)
                .collect(),
            latency_threshold_ms: row
                .try_get::<Option<f64>, _>("latencyThreshold")
                .map_err(failed)?
                .filter(|threshold| *threshold >= 1.0),
            request_filter: row.try_get("requestFilter").map_err(failed)?,
            metric: row.try_get("metricQueryConfig").map_err(failed)?,
            service_hours: ServiceHours::of_row(pool, &row).await.map_err(failed)?,
            first_counted: row
                .try_get("firstAccumulatedBucketStartAt")
                .map_err(failed)?,
            counted_until: row.try_get("lastAccumulatedBucketEndAt").map_err(failed)?,
            counted_for: row
                .try_get("eventAccumulationFingerprint")
                .map_err(failed)?,
        }))
    }

    /// What is missing that the record does not show: a type this server measures, the services
    /// whose requests or metric it counts, and the threshold of a latency SLO.
    fn lacks(&self) -> Option<Unmeasurable> {
        let named = Value::String(self.sli_type.clone());
        let Ok(sli_type) = serde_json::from_value::<SliType>(named) else {
            return Some(Unmeasurable::NotMeasured);
        };
        if sli_type.is_event_sli() && self.services.is_empty() {
            return Some(if sli_type == SliType::Metric {
                Unmeasurable::NoServicesForMetric
            } else {
                Unmeasurable::NoServices
            });
        }
        (sli_type == SliType::RequestLatency && self.latency_threshold_ms.is_none())
            .then_some(Unmeasurable::NoLatencyThreshold)
    }

    /// The time whose counts are kept, if they were counted for what the SLO measures now: the
    /// evaluation after a change starts to count again.
    pub(super) fn counted(&self) -> Option<Span> {
        let is_metric = self.sli_type == "Metric";
        let now_measured = event_accumulation_fingerprint(
            &self.sli_type,
            &self.services,
            self.latency_threshold_ms,
            self.request_filter.as_deref().filter(|_| !is_metric),
            self.metric.as_ref().filter(|_| is_metric),
        );
        if self.counted_for.as_deref() != Some(now_measured.as_str()) {
            return None;
        }
        self.first_counted.zip(self.counted_until)
    }
}
