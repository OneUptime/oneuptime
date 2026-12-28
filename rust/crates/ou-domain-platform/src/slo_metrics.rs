//! What an SLO evaluation posts as `oneuptime.slo.*` metrics (Node's
//! `SloMetricUtil`, `SloMetricType` and `SloMetricTypeUtil`), so an SLO is
//! charted, filtered and dashboarded like any monitor series.
//!
//! The rows are append-only gauge rows of the `Metric` table (`MetricItemV3`)
//! about the SLO itself (`primaryEntityId` = the SLO, `primaryEntityType` =
//! `ServiceLevelObjective`), tagged `sloId`, `projectId`, `sloName` and the
//! SLO's labels (`oneuptime.label.*`), all stamped with one moment and kept for
//! the server's monitor metric retention. Each name written is listed in the
//! project's metric catalog with its description and unit, which is what puts
//! it in the dashboard's metric picker.
//!
//! This does not replace `SloHistory`, which keeps 400 days for the SLO's own
//! charts: these rows follow the monitor metric retention.
//!
//! The names are a public, append-only contract: renaming one orphans every
//! point written under it.

use crate::data_observability::metric_rows::{build_metric_row, MetricDefinition, MetricValue};
use chrono::{DateTime, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use ou_telemetry::resource_attributes::resource_attributes;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The current SLI over the compliance window, in percent.
pub const SLO_SLI_PERCENT_METRIC: &str = "oneuptime.slo.sli.percent";
/// The objective the SLI is measured against, in percent: the one series the
/// guard paths post too.
pub const SLO_TARGET_PERCENT_METRIC: &str = "oneuptime.slo.target.percent";
/// The share of the error budget still unspent; negative once overspent.
pub const SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC: &str =
    "oneuptime.slo.error.budget.remaining.percent";
/// The error budget still unspent, in seconds (a time-based SLI only).
pub const SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC: &str =
    "oneuptime.slo.error.budget.remaining.seconds";
/// How fast the error budget is being spent over the trailing hour.
pub const SLO_BURN_RATE_METRIC: &str = "oneuptime.slo.burn.rate";
/// The SLO's status: Healthy 0, At Risk 1, Budget Exhausted 2.
pub const SLO_STATUS_METRIC: &str = "oneuptime.slo.status";

/// The attribute every SLO metric row carries the SLO's id under.
pub const SLO_METRIC_SLO_ID_ATTRIBUTE: &str = "sloId";
/// The attribute every SLO metric row carries the SLO's name under.
pub const SLO_METRIC_SLO_NAME_ATTRIBUTE: &str = "sloName";
/// The attribute every SLO metric row carries the SLO's project under.
pub const SLO_METRIC_PROJECT_ID_ATTRIBUTE: &str = "projectId";

/// The `primaryEntityType` of an SLO's rows (`ServiceType.ServiceLevelObjective`).
pub const SLO_METRIC_ENTITY_TYPE: &str = "ServiceLevelObjective";

/// Every SLO metric, in the order the SLO Metrics page shows them and the
/// worker writes them (`SloMetricTypeUtil.getAll`), each with the description
/// and unit its catalog entry carries (`getDescription`, `getUnit`). The
/// descriptions are the Dashboard's translation keys: the metrics list words
/// them.
pub const SLO_METRICS: [MetricDefinition; 6] = [
    MetricDefinition {
        name: SLO_SLI_PERCENT_METRIC,
        description: "Service Level Indicator over the SLO's compliance window: the percentage of measured time that counted as good.",
        unit: "%",
    },
    MetricDefinition {
        name: SLO_TARGET_PERCENT_METRIC,
        description: "The objective the SLI is measured against. Charted with the SLI so a dip below the target reads at a glance.",
        unit: "%",
    },
    MetricDefinition {
        name: SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC,
        description: "Share of the error budget still unspent in the compliance window. Negative once the budget is overspent.",
        unit: "%",
    },
    MetricDefinition {
        name: SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC,
        description: "Downtime the SLO can still absorb in its compliance window before it breaches. Negative once the budget is overspent.",
        unit: "seconds",
    },
    MetricDefinition {
        name: SLO_BURN_RATE_METRIC,
        description: "How fast the error budget is being spent, measured over the trailing 60 minutes. 1x spends the budget exactly over the compliance window; anything higher exhausts it early.",
        unit: "x",
    },
    MetricDefinition {
        name: SLO_STATUS_METRIC,
        description: "The SLO's status at each evaluation: 0 = Healthy, 1 = At Risk, 2 = Budget Exhausted. Paused and misconfigured evaluations record no point.",
        unit: "",
    },
];

/// The value the Status series posts for `status`
/// (`SloMetricTypeUtil.getStatusMetricValue`), ordered by severity so a Max
/// over a chart bucket surfaces the worst state. `None` for Waiting,
/// Misconfigured and Paused, which measure nothing and post no point.
pub fn status_metric_value(status: &str) -> Option<f64> {
    match status {
        "Healthy" => Some(0.0),
        "At Risk" => Some(1.0),
        "Budget Exhausted" => Some(2.0),
        _ => None,
    }
}

/// What one evaluation posts, by series. A `None` or a value that is not a
/// finite number is skipped, never written as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SloMetricValues {
    /// [`SLO_SLI_PERCENT_METRIC`].
    pub sli_percent: Option<f64>,
    /// [`SLO_TARGET_PERCENT_METRIC`].
    pub target_percent: Option<f64>,
    /// [`SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC`].
    pub error_budget_remaining_percent: Option<f64>,
    /// [`SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC`]: `None` for a request SLI,
    /// whose budget is in requests.
    pub error_budget_remaining_seconds: Option<f64>,
    /// [`SLO_BURN_RATE_METRIC`].
    pub burn_rate: Option<f64>,
    /// [`SLO_STATUS_METRIC`], from [`status_metric_value`].
    pub status: Option<f64>,
}

impl SloMetricValues {
    /// The value of the series named `metric_name`, when it is a finite number.
    pub fn get(&self, metric_name: &str) -> Option<f64> {
        let value = match metric_name {
            SLO_SLI_PERCENT_METRIC => self.sli_percent,
            SLO_TARGET_PERCENT_METRIC => self.target_percent,
            SLO_ERROR_BUDGET_REMAINING_PERCENT_METRIC => self.error_budget_remaining_percent,
            SLO_ERROR_BUDGET_REMAINING_SECONDS_METRIC => self.error_budget_remaining_seconds,
            SLO_BURN_RATE_METRIC => self.burn_rate,
            SLO_STATUS_METRIC => self.status,
            _ => None,
        };
        value.filter(|v| v.is_finite())
    }
}

/// The SLO an evaluation posts about.
#[derive(Debug, Clone, Copy)]
pub struct SloMetricSubject<'a> {
    /// The SLO's project.
    pub project_id: Uuid,
    /// The SLO.
    pub slo_id: Uuid,
    /// Its name; left off the rows when it is blank.
    pub slo_name: Option<&'a str>,
    /// The names of its labels.
    pub label_names: &'a [String],
}

/// The attributes every row of `subject` carries: `sloId`, `projectId`,
/// `sloName` when it has one, then its labels' (which cannot collide with
/// those three bare keys).
pub fn slo_metric_attributes(subject: &SloMetricSubject<'_>) -> BTreeMap<String, String> {
    let mut attributes = BTreeMap::new();
    attributes.insert(
        SLO_METRIC_SLO_ID_ATTRIBUTE.to_string(),
        subject.slo_id.to_string(),
    );
    attributes.insert(
        SLO_METRIC_PROJECT_ID_ATTRIBUTE.to_string(),
        subject.project_id.to_string(),
    );
    if let Some(name) = subject.slo_name.filter(|n| !n.trim().is_empty()) {
        attributes.insert(SLO_METRIC_SLO_NAME_ATTRIBUTE.to_string(), name.to_string());
    }
    attributes.extend(resource_attributes(subject.label_names, None));
    attributes
}

/// The rows one evaluation writes, in [`SLO_METRICS`] order, all as of `at`
/// and kept `retention_days`, and the catalog entries of the names written.
pub fn build_slo_metric_rows(
    subject: &SloMetricSubject<'_>,
    values: &SloMetricValues,
    at: DateTime<Utc>,
    retention_days: i64,
) -> (Vec<Value>, Vec<MetricDefinition>) {
    let attributes = slo_metric_attributes(subject);
    let mut rows = Vec::new();
    let mut written = Vec::new();
    for metric in SLO_METRICS {
        let Some(value) = values.get(metric.name) else {
            continue;
        };
        rows.push(build_metric_row(&MetricValue {
            project_id: subject.project_id,
            entity_id: subject.slo_id,
            entity_type: SLO_METRIC_ENTITY_TYPE,
            metric_name: metric.name,
            attributes: attributes.clone(),
            value,
            at,
            retention_days,
        }));
        written.push(metric);
    }
    (rows, written)
}

/// Posts one evaluation of `subject` (`SloMetricUtil.saveSloMetrics`): one
/// insert of every series with a value, then each name written into the
/// project's metric catalog. Nothing is written without ClickHouse or without
/// a value; an insert that fails is the error.
pub async fn save_slo_metrics(
    deps: &ExecutorDeps,
    subject: &SloMetricSubject<'_>,
    values: &SloMetricValues,
) -> Result<(), String> {
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Ok(());
    };
    if SLO_METRICS.iter().all(|m| values.get(m.name).is_none()) {
        return Ok(());
    }
    let now = Utc::now();
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(&deps.pool, now)
        .await;
    let (rows, written) = build_slo_metric_rows(subject, values, now, retention_days);
    let mut ndjson = Vec::with_capacity(rows.len() * 512);
    for row in &rows {
        let line = serde_json::to_vec(row).map_err(|err| err.to_string())?;
        ndjson.extend_from_slice(&line);
        ndjson.push(b'\n');
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", &ndjson)
        .await
        .map_err(|err| format!("Failed to write the SLO's metrics: {err}"))?;

    // Registering the names is what puts the series in the dashboard's metric
    // picker. It logs what fails and never fails the evaluation.
    let entries: Vec<MetricTypeEntry> = written
        .iter()
        .map(|metric| MetricTypeEntry {
            name: metric.name.to_string(),
            description: Some(metric.description.to_string()),
            unit: Some(metric.unit.to_string()),
            ..MetricTypeEntry::default()
        })
        .collect();
    index_metric_name_service_name_map(
        &deps.pool,
        &deps.service,
        deps.valkey.as_deref(),
        &subject.project_id.to_string(),
        &entries,
    )
    .await;
    Ok(())
}

/// What a guard posts when it stops the worker measuring the SLO - Paused,
/// Misconfigured, Waiting (`SloMetricUtil.saveSloGuardMetrics`): its target
/// only, which is configuration and true whether or not anything was
/// measured, so the SLO stays in the SLO dashboard's picker. A budget, burn
/// rate or status would claim a measurement that did not happen. Never fails:
/// what cannot be written is logged.
pub async fn save_slo_guard_metrics(
    deps: &ExecutorDeps,
    subject: &SloMetricSubject<'_>,
    target_percentage: Option<f64>,
) {
    let values = SloMetricValues {
        target_percent: target_percentage,
        ..SloMetricValues::default()
    };
    if let Err(err) = save_slo_metrics(deps, subject, &values).await {
        tracing::error!(
            slo_id = %subject.slo_id,
            project_id = %subject.project_id,
            "SloMetricUtil - Error writing guard-path SLO metrics for SLO {}: {err}",
            subject.slo_id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject<'a>(labels: &'a [String], name: Option<&'a str>) -> SloMetricSubject<'a> {
        SloMetricSubject {
            project_id: Uuid::nil(),
            slo_id: Uuid::max(),
            slo_name: name,
            label_names: labels,
        }
    }

    #[test]
    fn the_status_series_posts_only_measured_statuses() {
        assert_eq!(status_metric_value("Healthy"), Some(0.0));
        assert_eq!(status_metric_value("At Risk"), Some(1.0));
        assert_eq!(status_metric_value("Budget Exhausted"), Some(2.0));
        for unmeasured in ["Waiting", "Misconfigured", "Paused", ""] {
            assert_eq!(status_metric_value(unmeasured), None);
        }
    }

    #[test]
    fn rows_come_in_catalog_order_and_skip_missing_and_non_finite_values() {
        let labels = vec!["team:payments".to_string()];
        let values = SloMetricValues {
            sli_percent: Some(99.5),
            target_percent: Some(99.0),
            error_budget_remaining_percent: Some(f64::NAN),
            error_budget_remaining_seconds: None,
            burn_rate: Some(f64::INFINITY),
            status: Some(1.0),
        };
        let at = DateTime::parse_from_rfc3339("2026-12-16T10:11:12Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let (rows, written) =
            build_slo_metric_rows(&subject(&labels, Some("Checkout")), &values, at, 30);
        let names: Vec<&str> = rows.iter().filter_map(|r| r["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                SLO_SLI_PERCENT_METRIC,
                SLO_TARGET_PERCENT_METRIC,
                SLO_STATUS_METRIC
            ]
        );
        assert_eq!(written.len(), 3);
        for row in &rows {
            assert_eq!(row["primaryEntityType"], SLO_METRIC_ENTITY_TYPE);
            assert_eq!(row["primaryEntityId"], Uuid::max().to_string());
            assert_eq!(row["metricPointType"], "Gauge");
            assert_eq!(row["attributes"]["sloId"], Uuid::max().to_string());
            assert_eq!(row["attributes"]["projectId"], Uuid::nil().to_string());
            assert_eq!(row["attributes"]["sloName"], "Checkout");
            assert_eq!(row["attributes"]["oneuptime.label.team"], "payments");
            assert_eq!(row["time"], "2026-12-16 10:11:12");
            assert_eq!(row["retentionDate"], "2027-01-15 10:11:12");
        }
    }

    #[test]
    fn a_blank_name_is_left_off_the_rows() {
        let attributes = slo_metric_attributes(&subject(&[], Some("  ")));
        assert!(!attributes.contains_key(SLO_METRIC_SLO_NAME_ATTRIBUTE));
        assert_eq!(attributes.len(), 2);
    }
}
